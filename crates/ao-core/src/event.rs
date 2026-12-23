//! What happened in a run, for the audit log and the live view. Events hold no secrets and no
//! full prompts: those stay in the transcript.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::{RunId, RunStatus, TenantId, Usage, Usd};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    Status {
        status: RunStatus,
        detail: Option<String>,
    },
    Llm {
        step: u32,
        model: String,
        usage: Usage,
        cost: Usd,
        stop: String,
        ms: u64,
        /// The start of what the model said.
        text: String,
        tools: Vec<String>,
    },
    Tool {
        step: u32,
        call: String,
        tool: String,
        outcome: String,
        ms: u64,
        preview: String,
    },
    Denied {
        step: u32,
        what: String,
        reason: String,
    },
    Approval {
        id: String,
        question: String,
        decision: Option<String>,
        by: Option<String>,
    },
    Spawned {
        child: RunId,
        agent: String,
    },
    Message {
        from: RunId,
        to: RunId,
        preview: String,
    },
    Memory {
        action: String,
        key: String,
    },
    Compacted {
        epoch: u32,
        messages: u32,
    },
    Note {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Position in the tenant's log; assigned by the store.
    #[serde(default)]
    pub seq: i64,
    pub tenant: TenantId,
    pub run: RunId,
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    #[serde(flatten)]
    pub kind: EventKind,
}

/// The first `max` characters, on one line.
#[must_use]
pub fn preview(text: &str, max: usize) -> String {
    let mut out: String = text
        .chars()
        .take(max)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().nth(max).is_some() {
        out.push('…');
    }
    out
}

/// Short text of a JSON value for logs.
#[must_use]
pub fn preview_json(v: &Value, max: usize) -> String {
    match v {
        Value::String(s) => preview(s, max),
        v => preview(&v.to_string(), max),
    }
}
