//! Agent definitions: versioned TOML files.

use std::collections::BTreeSet;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::capability::{Capability, ParamConstraint, ParamRule, Pattern, Scope, ToolGrant};
use crate::{Budget, Usd};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgentDefError {
    #[error("not a valid agent definition: {0}")]
    Syntax(String),
    #[error("{field}: {problem}")]
    Invalid { field: &'static str, problem: String },
}

/// An agent definition with its prompt filled in. Stored once per name and version and never
/// changed: a new prompt is a new version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDef {
    pub name: String,
    pub version: String,
    pub model: String,
    pub effort: Option<String>,
    pub max_tokens: u32,
    pub system: String,
    /// Summarize the conversation when a request would exceed this many input tokens.
    pub compact_at: u64,
    pub grants: Grants,
    pub budget: Budget,
}

/// The capability an agent asks for, without an end date.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Grants {
    pub tools: Vec<ToolGrant>,
    pub memory: Vec<Scope>,
    pub can_message: Vec<Pattern>,
    pub can_spawn: Vec<Pattern>,
    pub max_children: u32,
    pub max_depth: u32,
    pub secrets: BTreeSet<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    agent: AgentTable,
    #[serde(default)]
    capability: CapabilityTable,
    #[serde(default)]
    budget: BudgetTable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentTable {
    name: String,
    version: String,
    model: String,
    effort: Option<String>,
    #[serde(default = "default_max_tokens")]
    max_tokens: u32,
    system_prompt: String,
    #[serde(default = "default_compact_at")]
    compact_at: u64,
}

fn default_max_tokens() -> u32 {
    16_000
}
fn default_compact_at() -> u64 {
    150_000
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct CapabilityTable {
    tools: Vec<ToolEntry>,
    memory_read: Vec<String>,
    memory_write: Vec<String>,
    can_message: Vec<String>,
    can_spawn: Vec<String>,
    max_children: u32,
    max_depth: Option<u32>,
    secrets: BTreeSet<String>,
}

/// `"web.search"` or a table with conditions.
#[derive(Deserialize)]
#[serde(untagged)]
enum ToolEntry {
    Name(String),
    Full(ToolTable),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolTable {
    name: String,
    #[serde(default)]
    approval: bool,
    #[serde(default, rename = "where")]
    conditions: std::collections::BTreeMap<String, ParamRule>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct BudgetTable {
    usd: Option<f64>,
    tokens: Option<u64>,
    max_steps: Option<u32>,
    max_tool_calls: Option<u32>,
    wall_time: Option<String>,
}

fn invalid(field: &'static str, problem: impl Into<String>) -> AgentDefError {
    AgentDefError::Invalid {
        field,
        problem: problem.into(),
    }
}

/// `90s`, `20m`, `2h`, `3d`.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let n: u64 = s[..split].parse().ok()?;
    let unit = match &s[split..] {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return None,
    };
    n.checked_mul(unit).map(Duration::from_secs)
}

impl AgentDef {
    /// Reads a definition; `prompt` loads the file `system_prompt` names.
    pub fn parse(
        text: &str,
        prompt: impl FnOnce(&str) -> std::io::Result<String>,
    ) -> Result<Self, AgentDefError> {
        let f: File = toml::from_str(text).map_err(|e| AgentDefError::Syntax(e.to_string()))?;
        let a = f.agent;
        let name_ok = !a.name.is_empty()
            && a.name.len() <= 60
            && a.name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !name_ok {
            return Err(invalid("agent.name", "use lowercase letters, digits and `-`"));
        }
        let numbers: Vec<_> = a.version.split('.').collect();
        if numbers.len() != 3 || numbers.iter().any(|n| n.parse::<u32>().is_err()) {
            return Err(invalid(
                "agent.version",
                format!("`{}` is not like 1.2.0", a.version),
            ));
        }
        if let Some(e) = &a.effort
            && !["low", "medium", "high", "xhigh", "max"].contains(&e.as_str())
        {
            return Err(invalid("agent.effort", format!("unknown level `{e}`")));
        }
        if a.max_tokens == 0 {
            return Err(invalid("agent.max_tokens", "must be positive"));
        }
        let system = prompt(&a.system_prompt)
            .map_err(|e| invalid("agent.system_prompt", format!("{}: {e}", a.system_prompt)))?;

        let b = f.budget;
        let d = Budget::default();
        let usd = match b.usd {
            Some(u) if u.is_finite() && u >= 0.0 => Usd::from_dollars(u),
            Some(u) => return Err(invalid("budget.usd", format!("{u} is not an amount"))),
            None => d.usd,
        };
        let wall_time = match &b.wall_time {
            Some(s) => parse_duration(s)
                .ok_or_else(|| invalid("budget.wall_time", format!("`{s}` is not like 20m")))?,
            None => d.wall_time,
        };
        let c = f.capability;
        let tools = c
            .tools
            .into_iter()
            .map(|t| match t {
                ToolEntry::Name(n) => ToolGrant::new(&n),
                ToolEntry::Full(t) => ToolGrant {
                    tool: Pattern(t.name),
                    approval: t.approval,
                    constraints: t
                        .conditions
                        .into_iter()
                        .map(|(p, rule)| ParamConstraint {
                            param: format!("/{}", p.trim_start_matches('/')),
                            rule,
                        })
                        .collect(),
                },
            })
            .collect();
        let memory = c
            .memory_read
            .iter()
            .map(|p| Scope::read(p))
            .chain(c.memory_write.iter().map(|p| Scope::write(p)))
            .collect();
        Ok(Self {
            name: a.name,
            version: a.version,
            model: a.model,
            effort: a.effort,
            max_tokens: a.max_tokens,
            system,
            compact_at: a.compact_at,
            grants: Grants {
                tools,
                memory,
                can_message: c.can_message.into_iter().map(Pattern).collect(),
                can_spawn: c.can_spawn.into_iter().map(Pattern).collect(),
                max_children: c.max_children,
                max_depth: c.max_depth.unwrap_or(u32::from(c.max_children > 0)),
                secrets: c.secrets,
            },
            budget: Budget {
                usd,
                tokens: b.tokens.unwrap_or(d.tokens),
                max_steps: b.max_steps.unwrap_or(d.max_steps),
                max_tool_calls: b.max_tool_calls.unwrap_or(d.max_tool_calls),
                wall_time,
            },
        })
    }

    /// The full capability of a run of this agent created at `now`. It outlives the wall time
    /// by a day, for runs that wait for a person.
    #[must_use]
    pub fn capability(&self, now: OffsetDateTime) -> Capability {
        let g = self.grants.clone();
        Capability {
            tools: g.tools,
            memory_scopes: g.memory,
            can_message: g.can_message,
            can_spawn: g.can_spawn,
            max_children: g.max_children,
            max_depth: g.max_depth,
            secrets: g.secrets,
            budget: self.budget,
            expires_at: now + self.budget.wall_time + time::Duration::days(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Decision;

    const PLAN: &str = r#"
[agent]
name = "researcher"
version = "1.2.0"
model = "claude-opus-5-6"
effort = "medium"
system_prompt = "prompts/researcher.md"

[capability]
tools = ["web.search", { name = "web.fetch", where = { url = { host = ["*.example.com"] } } }, { name = "mail.send", approval = true }]
max_children = 4

[budget]
usd = 1.0
max_steps = 40
wall_time = "20m"
"#;

    #[test]
    fn reads_the_format_of_the_plan() {
        let d = AgentDef::parse(PLAN, |p| Ok(format!("from {p}"))).unwrap();
        assert_eq!(d.system, "from prompts/researcher.md");
        assert_eq!(d.budget.usd, Usd::from_dollars(1.0));
        assert_eq!(d.budget.wall_time, Duration::from_secs(1200));
        let now = OffsetDateTime::UNIX_EPOCH;
        let c = d.capability(now);
        assert_eq!(c.max_depth, 1);
        assert_eq!(c.check_tool("web.search", &json!({}), now), Decision::Allow);
        assert_eq!(
            c.check_tool("mail.send", &json!({}), now),
            Decision::NeedsApproval
        );
        let ok = json!({ "url": "https://www.example.com/a" });
        assert_eq!(c.check_tool("web.fetch", &ok, now), Decision::Allow);
        assert!(matches!(
            c.check_tool("web.fetch", &json!({ "url": "https://x.org" }), now),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn mistakes_are_reported() {
        let bad = |from: &str, to: &str| {
            AgentDef::parse(&PLAN.replace(from, to), |_| Ok(String::new()))
                .unwrap_err()
                .to_string()
        };
        assert!(bad("1.2.0", "latest").contains("agent.version"));
        assert!(bad("medium", "extreme").contains("agent.effort"));
        assert!(bad("20m", "soon").contains("wall_time"));
        assert!(bad("usd = 1.0", "usd = -1.0").contains("budget.usd"));
        assert!(bad("max_children", "max_childs").contains("max_childs"));
        assert!(bad("researcher\"", "Re searcher\"").contains("agent.name"));
    }
}
