//! The mock model. It keeps no conversation state: what it answers follows from the request
//! alone, so a run goes on the same way after any crash.
//!
//! The first user message may hold a script, and the answer to a request with `n` assistant
//! turns is step `n`:
//!
//! ```json
//! {"script": [
//!   {"text": "looking", "tools": [{"name": "web.search", "input": {"q": "x"}}]},
//!   {"text": "found {{last}}"}
//! ]}
//! ```
//!
//! `{{last}}` is the text of the latest tool result, `{{last.field}}` a field of it when it is
//! JSON, and `{{results}}` every tool result so far. A summary request (see `ao-llm`) gets a
//! summary. Without a script the model says "ok" and ends its turn.
//!
//! Requests the real API refuses are refused here too: sampling parameters, forced tool
//! choice, a tool call without its result, and a changed history (thinking blocks carry a
//! signature over everything before them).

use ao_core::Usage;
use rand::RngExt as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Step {
    pub text: String,
    pub tools: Vec<ToolStep>,
    /// Overrides the stop reason: `refusal`, `max_tokens`.
    pub stop: Option<String>,
    /// Overrides the number of output tokens.
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolStep {
    pub name: String,
    #[serde(default)]
    pub input: Value,
}

#[derive(Deserialize)]
struct Script {
    script: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub content: Vec<Value>,
    pub stop: String,
    pub usage: Usage,
}

/// Why the API would answer 400.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadRequest(pub String);

fn bad<T>(m: impl Into<String>) -> Result<T, BadRequest> {
    Err(BadRequest(m.into()))
}

/// About four characters a token, as in English text.
#[must_use]
pub fn tokens_of(v: &Value) -> u64 {
    (v.to_string().len() as u64).div_ceil(4)
}

fn hash(parts: &[&Value]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.to_string().as_bytes());
        h.update([0]);
    }
    h.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn blocks(message: &Value) -> Vec<Value> {
    match &message["content"] {
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        Value::Array(a) => a.clone(),
        _ => Vec::new(),
    }
}

fn result_text(block: &Value) -> String {
    match &block["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The signature of a thinking block whose message comes after `before`.
fn sign(req: &Value, before: &[Value]) -> String {
    let null = Value::Null;
    let history = Value::Array(before.iter().map(without_cache_marks).collect());
    let system = without_cache_marks(req.get("system").unwrap_or(&null));
    let tools = without_cache_marks(req.get("tools").unwrap_or(&null));
    hash(&[&system, &tools, &history])
}

/// Cache breakpoints move from request to request and are not part of the prompt.
fn without_cache_marks(v: &Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| *k != "cache_control")
                .map(|(k, v)| (k.clone(), without_cache_marks(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(without_cache_marks).collect()),
        v => v.clone(),
    }
}

/// Checks a request the way the API does.
pub fn validate(req: &Value) -> Result<(), BadRequest> {
    for p in ["temperature", "top_p", "top_k"] {
        if req.get(p).is_some() {
            return bad(format!("`{p}` is not supported for this model"));
        }
    }
    if matches!(req["tool_choice"]["type"].as_str(), Some("any" | "tool")) {
        return bad("tool_choice: type \"tool\" and \"any\" are not supported for this model.");
    }
    if req["max_tokens"].as_u64().unwrap_or(0) == 0 {
        return bad("max_tokens: field required");
    }
    for t in req["tools"].as_array().into_iter().flatten() {
        let name = t["name"].as_str().unwrap_or("");
        let ok = (1..=128).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !ok {
            return bad(format!("tools: invalid name `{name}`"));
        }
    }
    let empty = Vec::new();
    let messages = req["messages"].as_array().unwrap_or(&empty);
    if messages.first().is_none_or(|m| m["role"] != "user") {
        return bad("messages: first message must use the \"user\" role");
    }
    if messages.last().is_some_and(|m| m["role"] == "assistant") {
        return bad("messages: the conversation must end with a user message");
    }
    for (i, m) in messages.iter().enumerate() {
        let content = blocks(m);
        if content.is_empty() || content.iter().any(|b| b["type"] == "text" && b["text"] == "") {
            return bad(format!("messages.{i}: text content blocks must be non-empty"));
        }
        if m["role"] == "system"
            && (messages[i - 1]["role"] != "user"
                || messages.get(i + 1).is_some_and(|n| n["role"] != "assistant"))
        {
            return bad(format!(
                "messages.{i}: a system message must follow a user message and come before an assistant turn"
            ));
        }
        for b in content.iter().filter(|b| b["type"] == "thinking") {
            if b["signature"] != json!(sign(req, &messages[..i])) {
                return bad(format!(
                    "messages.{i}: thinking block does not match the conversation before it"
                ));
            }
        }
        if m["role"] != "assistant" {
            continue;
        }
        let calls: Vec<&str> = content
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .filter_map(|b| b["id"].as_str())
            .collect();
        let next = messages.get(i + 1).map(blocks).unwrap_or_default();
        let answered: Vec<&str> = next
            .iter()
            .filter(|b| b["type"] == "tool_result")
            .filter_map(|b| b["tool_use_id"].as_str())
            .collect();
        if let Some(id) = calls.iter().find(|id| !answered.contains(id)) {
            return bad(format!(
                "messages.{i}: `tool_use` id {id} without a `tool_result` block immediately after"
            ));
        }
        if let Some(id) = answered.iter().find(|id| !calls.contains(id)) {
            return bad(format!(
                "messages.{}: unexpected `tool_use_id` {id} in `tool_result`",
                i + 1
            ));
        }
    }
    Ok(())
}

fn fill(template: &str, results: &[String]) -> String {
    if !template.contains("{{") {
        return template.to_owned();
    }
    let last = results.last().cloned().unwrap_or_default();
    let mut out = template
        .replace("{{results}}", &results.join(" | "))
        .replace("{{last}}", &last);
    while let Some(start) = out.find("{{last.") {
        let Some(len) = out[start..].find("}}") else { break };
        let field = &out[start + 7..start + len];
        let value = serde_json::from_str::<Value>(&last)
            .ok()
            .and_then(|v| match &v[field] {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                v => Some(v.to_string()),
            });
        out.replace_range(start..start + len + 2, &value.unwrap_or_default());
    }
    out
}

fn fill_value(v: &Value, results: &[String]) -> Value {
    match v {
        Value::String(s) => Value::String(fill(s, results)),
        Value::Array(a) => Value::Array(a.iter().map(|v| fill_value(v, results)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), fill_value(v, results)))
                .collect(),
        ),
        v => v.clone(),
    }
}

/// The first JSON object in `text` that holds a script.
fn script_in(text: &str) -> Option<Vec<Step>> {
    let start = text.find("{\"script\"")?;
    let mut d = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Script>();
    d.next()?.ok().map(|s| s.script)
}

/// Answers a valid request.
pub fn reply(req: &Value) -> Result<Reply, BadRequest> {
    validate(req)?;
    let empty = Vec::new();
    let messages = req["messages"].as_array().unwrap_or(&empty);
    let turn = messages.iter().filter(|m| m["role"] == "assistant").count();
    let first: String = blocks(&messages[0])
        .iter()
        .filter_map(|b| b["text"].as_str())
        .collect();
    let results: Vec<String> = messages
        .iter()
        .flat_map(blocks)
        .filter(|b| b["type"] == "tool_result")
        .map(|b| result_text(&b))
        .collect();
    let system = req["system"].to_string();
    let step = if system.contains("You summarize conversations") {
        // Keep the script, so that the run goes on after its conversation was replaced.
        Step {
            text: format!("SUMMARY of {} characters", first.len()),
            ..Step::default()
        }
    } else {
        // A continued conversation says how many turns came before it.
        let skipped = first
            .split_once("[turns so far: ")
            .and_then(|(_, r)| r.split_once(']'))
            .and_then(|(n, _)| n.parse::<usize>().ok())
            .unwrap_or(0);
        match script_in(&first) {
            Some(steps) => steps.get(turn + skipped).cloned().unwrap_or_else(|| Step {
                text: "done".into(),
                ..Step::default()
            }),
            None => Step {
                text: "ok".into(),
                ..Step::default()
            },
        }
    };

    let mut content = vec![json!({ "type": "thinking", "thinking": "", "signature": sign(req, messages) })];
    if !step.text.is_empty() {
        content.push(json!({ "type": "text", "text": fill(&step.text, &results) }));
    }
    for (i, t) in step.tools.iter().enumerate() {
        let input = if t.input.is_null() {
            json!({})
        } else {
            fill_value(&t.input, &results)
        };
        // The same request gives the same ids, unlike the real API; tests rely on it.
        let id = format!("toolu_{}_{turn}_{i}", hash(&[&messages[0]]));
        content.push(json!({ "type": "tool_use", "id": id, "name": ao_core::tool::wire_name(&t.name), "input": input }));
    }
    let stop = step.stop.clone().unwrap_or_else(|| {
        if step.tools.is_empty() {
            "end_turn".into()
        } else {
            "tool_use".into()
        }
    });

    // Everything up to the previous request was cached by it.
    let head = tokens_of(&req["system"]) + tokens_of(&req["tools"]);
    let sizes: Vec<u64> = messages
        .iter()
        .map(|m| tokens_of(&without_cache_marks(m)))
        .collect();
    let cached_messages = messages
        .iter()
        .rposition(|m| m["role"] == "assistant")
        .unwrap_or(0);
    let caching = req.to_string().contains("cache_control");
    let all = head + sizes.iter().sum::<u64>();
    let read = if caching && turn > 0 {
        head + sizes[..cached_messages].iter().sum::<u64>()
    } else {
        0
    };
    let usage = Usage {
        input: if caching { 0 } else { all },
        cache_read: read,
        cache_write: if caching { all - read } else { 0 },
        output: step
            .output_tokens
            .unwrap_or_else(|| content.iter().map(tokens_of).sum()),
    };
    Ok(Reply { content, stop, usage })
}

/// How the mock misbehaves. Probabilities are per request.
#[derive(Debug, Clone, Copy, Default)]
pub struct Faults {
    pub rate_limited: f64,
    pub overloaded: f64,
    /// Cut the connection in the middle of the answer.
    pub cut: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    RateLimited,
    Overloaded,
    Cut,
}

impl Faults {
    #[must_use]
    pub fn draw(&self) -> Option<Fault> {
        let x: f64 = rand::rng().random();
        let [a, b, c] = [self.rate_limited, self.overloaded, self.cut];
        if x < a {
            Some(Fault::RateLimited)
        } else if x < a + b {
            Some(Fault::Overloaded)
        } else if x < a + b + c {
            Some(Fault::Cut)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(messages: Value) -> Value {
        json!({ "model": "m", "max_tokens": 100, "system": "s", "messages": messages })
    }

    #[test]
    fn follows_the_script_and_checks_the_history() {
        let script = json!({ "script": [
            { "tools": [{ "name": "web.search", "input": { "q": "x" } }] },
            { "text": "found {{last.n}} in {{last}}" },
        ] })
        .to_string();
        let first = json!({ "role": "user", "content": script });
        let a = reply(&request(json!([first]))).unwrap();
        assert_eq!(a.stop, "tool_use");
        let call = a.content.last().unwrap();
        assert_eq!(call["name"], "web__search");
        let assistant = json!({ "role": "assistant", "content": a.content });
        let result = json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": call["id"], "content": "{\"n\":3}" }] });
        let b = reply(&request(json!([first, assistant, result]))).unwrap();
        assert_eq!(b.stop, "end_turn");
        assert_eq!(b.content[1]["text"], "found 3 in {\"n\":3}");

        // No result for the call.
        let e = reply(&request(
            json!([first, assistant, { "role": "user", "content": "hi" }]),
        ))
        .unwrap_err();
        assert!(e.0.contains("without a `tool_result`"), "{e:?}");
        // The first message was edited after the model had thought about it.
        let edited = json!({ "role": "user", "content": format!("{script} ") });
        let e = reply(&request(json!([edited, assistant, result]))).unwrap_err();
        assert!(e.0.contains("thinking block"), "{e:?}");
    }

    #[test]
    fn refuses_what_the_api_refuses() {
        let ok = request(json!([{ "role": "user", "content": "hi" }]));
        assert!(reply(&ok).is_ok());
        for (k, v) in [
            ("temperature", json!(0.5)),
            ("tool_choice", json!({ "type": "any" })),
            ("max_tokens", json!(0)),
        ] {
            let mut r = ok.clone();
            r[k] = v;
            assert!(reply(&r).is_err(), "{k}");
        }
    }
}
