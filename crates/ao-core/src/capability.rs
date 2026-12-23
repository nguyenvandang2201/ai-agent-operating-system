//! What a run may do. A run gets its capability when it is created; a run it starts gets a
//! subset, built by [`Capability::attenuate`]. Nothing said in a prompt, a tool result or a
//! message changes it.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::OffsetDateTime;

use crate::Budget;

/// A dotted name, or a prefix ending in `*`: `web.search`, `web.*`, `*`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pattern(pub String);

impl Pattern {
    #[must_use]
    pub fn matches(&self, name: &str) -> bool {
        match self.0.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == self.0,
        }
    }

    /// The pattern for the names both match, if there are any.
    #[must_use]
    pub fn intersect(&self, o: &Pattern) -> Option<Pattern> {
        match (self.0.strip_suffix('*'), o.0.strip_suffix('*')) {
            (Some(a), Some(b)) if a.starts_with(b) => Some(self.clone()),
            (Some(a), Some(b)) if b.starts_with(a) => Some(o.clone()),
            (Some(_), Some(_)) => None,
            (_, None) => self.matches(&o.0).then(|| o.clone()),
            (None, _) => o.matches(&self.0).then(|| self.clone()),
        }
    }
}

/// Agents a run may write to, by the name of their definition.
pub type AgentPattern = Pattern;

/// A condition on one parameter of a tool call. A call without the parameter fails it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamRule {
    OneOf(Vec<Value>),
    /// A string that starts with this. Paths with `..` never pass.
    Prefix(String),
    /// A URL whose host is one of these; `*.example.com` also covers `example.com`.
    Host(Vec<String>),
    /// A number no larger than this.
    Max(f64),
    MaxLen(usize),
}

impl ParamRule {
    #[must_use]
    pub fn accepts(&self, v: &Value) -> bool {
        match self {
            Self::OneOf(values) => values.contains(v),
            Self::Prefix(p) => v
                .as_str()
                .is_some_and(|s| s.starts_with(p.as_str()) && !s.split(['/', '\\']).any(|part| part == "..")),
            Self::Host(hosts) => v
                .as_str()
                .and_then(|s| url::Url::parse(s).ok())
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .and_then(|u| u.host_str().map(str::to_owned))
                .is_some_and(|h| hosts.iter().any(|p| host_matches(p, &h))),
            Self::Max(max) => v.as_f64().is_some_and(|n| n <= *max),
            Self::MaxLen(max) => v.as_str().is_some_and(|s| s.chars().count() <= *max),
        }
    }
}

fn host_matches(pattern: &str, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let pattern = pattern.trim().to_ascii_lowercase();
    match pattern.strip_prefix("*.") {
        Some(base) => host == base || host.ends_with(&format!(".{base}")),
        None => host == pattern,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamConstraint {
    /// JSON pointer into the input: `/url`, `/options/count`.
    pub param: String,
    pub rule: ParamRule,
}

/// Permission to call the tools a pattern names, when every constraint holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolGrant {
    pub tool: Pattern,
    #[serde(default)]
    pub constraints: Vec<ParamConstraint>,
    /// A person must approve each call.
    #[serde(default)]
    pub approval: bool,
}

impl ToolGrant {
    #[must_use]
    pub fn new(tool: &str) -> Self {
        Self {
            tool: Pattern(tool.to_owned()),
            constraints: Vec::new(),
            approval: false,
        }
    }

    #[must_use]
    pub fn with(mut self, param: &str, rule: ParamRule) -> Self {
        self.constraints.push(ParamConstraint {
            param: param.to_owned(),
            rule,
        });
        self
    }

    #[must_use]
    pub fn approved_by_human(mut self) -> Self {
        self.approval = true;
        self
    }

    fn check(&self, input: &Value) -> Result<(), String> {
        for c in &self.constraints {
            let ok = input.pointer(&c.param).is_some_and(|v| c.rule.accepts(v));
            if !ok {
                return Err(format!("parameter `{}` is outside what is allowed", c.param));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Write,
}

/// A part of the memory: `run`, `agent/researcher`, `project/x`, `tenant`, or a prefix such as
/// `project/*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    pub path: Pattern,
    pub access: Access,
}

impl Scope {
    #[must_use]
    pub fn read(path: &str) -> Self {
        Self {
            path: Pattern(path.to_owned()),
            access: Access::Read,
        }
    }
    #[must_use]
    pub fn write(path: &str) -> Self {
        Self {
            path: Pattern(path.to_owned()),
            access: Access::Write,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{0}")]
pub struct Denied(pub String);

/// The answer for one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    NeedsApproval,
    Deny(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capability {
    pub tools: Vec<ToolGrant>,
    #[serde(default)]
    pub memory_scopes: Vec<Scope>,
    #[serde(default)]
    pub can_message: Vec<AgentPattern>,
    /// Names of agent definitions it may start.
    #[serde(default)]
    pub can_spawn: Vec<AgentPattern>,
    pub max_children: u32,
    /// How many levels of runs may exist below this one.
    pub max_depth: u32,
    /// Names of the secrets tool inputs may refer to.
    #[serde(default)]
    pub secrets: BTreeSet<String>,
    pub budget: Budget,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

impl Capability {
    /// A capability that allows nothing but thinking.
    #[must_use]
    pub fn none(budget: Budget, expires_at: OffsetDateTime) -> Self {
        Self {
            tools: Vec::new(),
            memory_scopes: Vec::new(),
            can_message: Vec::new(),
            can_spawn: Vec::new(),
            max_children: 0,
            max_depth: 0,
            secrets: BTreeSet::new(),
            budget,
            expires_at,
        }
    }

    /// Whether this call is allowed now. The most permissive grant that matches decides.
    #[must_use]
    pub fn check_tool(&self, tool: &str, input: &Value, now: OffsetDateTime) -> Decision {
        if now >= self.expires_at {
            return Decision::Deny("the run's permissions have expired".into());
        }
        let mut reason = format!("the run has no permission for `{tool}`");
        let mut approval = false;
        for g in self.tools.iter().filter(|g| g.tool.matches(tool)) {
            match g.check(input) {
                Ok(()) if g.approval => approval = true,
                Ok(()) => return Decision::Allow,
                Err(e) => reason = format!("`{tool}`: {e}"),
            }
        }
        if approval {
            Decision::NeedsApproval
        } else {
            Decision::Deny(reason)
        }
    }

    /// Whether the tool should be offered to the model at all.
    #[must_use]
    pub fn may_use(&self, tool: &str) -> bool {
        self.tools.iter().any(|g| g.tool.matches(tool))
    }

    #[must_use]
    pub fn check_memory(&self, path: &str, access: Access) -> bool {
        // Permission to write includes reading back.
        self.memory_scopes
            .iter()
            .any(|s| s.path.matches(path) && (s.access == access || access == Access::Read))
    }

    #[must_use]
    pub fn check_message(&self, agent: &str) -> bool {
        self.can_message.iter().any(|p| p.matches(agent))
    }

    #[must_use]
    pub fn check_spawn(&self, agent: &str) -> bool {
        self.max_depth > 0 && self.max_children > 0 && self.can_spawn.iter().any(|p| p.matches(agent))
    }

    /// The capability of a run started by the holder of this one.
    ///
    /// The result allows only what both `self` and `req` allow: a grant of the child is always
    /// the intersection of a requested grant with one of the parent's, with the constraints of
    /// both. Asking for something the parent does not have at all is an error rather than a
    /// silent loss, so that a mistake in an agent definition is seen.
    pub fn attenuate(&self, req: &Capability) -> Result<Capability, Denied> {
        if self.max_depth == 0 {
            return Err(Denied("this run may not start other runs".into()));
        }
        let mut tools = Vec::new();
        for want in &req.tools {
            let before = tools.len();
            for have in &self.tools {
                let Some(tool) = have.tool.intersect(&want.tool) else {
                    continue;
                };
                let mut constraints = have.constraints.clone();
                for c in &want.constraints {
                    if !constraints.contains(c) {
                        constraints.push(c.clone());
                    }
                }
                tools.push(ToolGrant {
                    tool,
                    constraints,
                    approval: have.approval || want.approval,
                });
            }
            if tools.len() == before {
                return Err(Denied(format!(
                    "the parent run has no permission for `{}`",
                    want.tool.0
                )));
            }
        }
        let mut memory_scopes = Vec::new();
        for want in &req.memory_scopes {
            let before = memory_scopes.len();
            for have in &self.memory_scopes {
                if let Some(path) = have.path.intersect(&want.path) {
                    let access = have.access.min(want.access);
                    memory_scopes.push(Scope { path, access });
                }
            }
            if memory_scopes.len() == before {
                return Err(Denied(format!(
                    "the parent run has no access to memory `{}`",
                    want.path.0
                )));
            }
        }
        if let Some(s) = req.secrets.iter().find(|s| !self.secrets.contains(*s)) {
            return Err(Denied(format!("the parent run may not use the secret `{s}`")));
        }
        Ok(Capability {
            tools,
            memory_scopes,
            can_message: meet(&self.can_message, &req.can_message, "message")?,
            can_spawn: meet(&self.can_spawn, &req.can_spawn, "start")?,
            max_children: self.max_children.min(req.max_children),
            max_depth: (self.max_depth - 1).min(req.max_depth),
            secrets: req.secrets.clone(),
            budget: self.budget.tighten(&req.budget),
            expires_at: self.expires_at.min(req.expires_at),
        })
    }
}

fn meet(have: &[Pattern], want: &[Pattern], verb: &str) -> Result<Vec<Pattern>, Denied> {
    let mut out = Vec::new();
    for w in want {
        let before = out.len();
        out.extend(have.iter().filter_map(|h| h.intersect(w)));
        if out.len() == before {
            return Err(Denied(format!("the parent run may not {verb} `{}`", w.0)));
        }
    }
    Ok(out)
}
