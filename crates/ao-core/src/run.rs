//! A run: one execution of an agent, the "process" of this system.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::{Capability, RunId, TenantId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    WaitingHuman,
    /// Waiting for a message or for runs it started.
    WaitingMessage,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
}

impl RunStatus {
    pub const ALL: [RunStatus; 8] = [
        Self::Queued,
        Self::Running,
        Self::WaitingHuman,
        Self::WaitingMessage,
        Self::Paused,
        Self::Succeeded,
        Self::Failed,
        Self::Cancelled,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::WaitingHuman => "waiting_human",
            Self::WaitingMessage => "waiting_message",
            Self::Paused => "paused",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    #[must_use]
    pub fn is_final(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// The diagram in PLAN.md 3.1, plus: any live run can be cancelled or fail (a person can
    /// stop a queued run, and a waiting run can hit its time limit), and a waiting run can be
    /// paused.
    #[must_use]
    pub fn can_become(self, next: RunStatus) -> bool {
        use RunStatus::{
            Cancelled, Failed, Paused, Queued, Running, Succeeded, WaitingHuman, WaitingMessage,
        };
        match (self, next) {
            (a, Cancelled | Failed) => !a.is_final(),
            (Queued, Running | Paused)
            | (Running, WaitingHuman | WaitingMessage | Paused | Succeeded)
            | (WaitingHuman | WaitingMessage, Running | Paused)
            | (Paused, Queued) => true,
            _ => false,
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown {what} `{value}`")]
pub struct Unknown {
    what: &'static str,
    value: String,
}

impl FromStr for RunStatus {
    type Err = Unknown;
    fn from_str(s: &str) -> Result<Self, Unknown> {
        Self::ALL
            .into_iter()
            .find(|v| v.as_str() == s)
            .ok_or_else(|| Unknown {
                what: "run status",
                value: s.to_owned(),
            })
    }
}

/// Higher runs first; within a tenant, equal priorities run in order of arrival.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

impl Priority {
    #[must_use]
    pub fn level(self) -> i16 {
        match self {
            Self::Low => 0,
            Self::Normal => 1,
            Self::High => 2,
        }
    }

    #[must_use]
    pub fn from_level(l: i16) -> Self {
        match l {
            i16::MIN..=0 => Self::Low,
            1 => Self::Normal,
            _ => Self::High,
        }
    }
}

impl FromStr for Priority {
    type Err = Unknown;
    fn from_str(s: &str) -> Result<Self, Unknown> {
        match s {
            "low" => Ok(Self::Low),
            "normal" => Ok(Self::Normal),
            "high" => Ok(Self::High),
            _ => Err(Unknown {
                what: "priority",
                value: s.to_owned(),
            }),
        }
    }
}

/// Everything fixed when a run is created.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    pub id: RunId,
    pub tenant: TenantId,
    pub project: String,
    pub agent: String,
    /// The version the run keeps until it ends, whatever is rolled out meanwhile.
    pub agent_version: String,
    pub input: String,
    pub capability: Capability,
    pub priority: Priority,
    pub parent: Option<RunId>,
    /// 0 for a run a person started.
    pub depth: u32,
}

/// A run as the store lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub spec: RunSpec,
    pub status: RunStatus,
    /// Why it is in this status: the error, or what it waits for.
    pub detail: Option<String>,
    pub output: Option<String>,
    pub steps: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_states_stay_final_and_every_live_state_can_end() {
        for a in RunStatus::ALL {
            for b in RunStatus::ALL {
                if a.is_final() {
                    assert!(!a.can_become(b), "{a} -> {b}");
                }
            }
            if !a.is_final() {
                assert!(a.can_become(RunStatus::Cancelled) && a.can_become(RunStatus::Failed));
            }
            assert_eq!(a.as_str().parse::<RunStatus>().unwrap(), a);
        }
        // Only a running agent can succeed, and a paused one queues again for a slot.
        assert!(!RunStatus::Paused.can_become(RunStatus::Running));
        assert!(!RunStatus::Queued.can_become(RunStatus::Succeeded));
    }
}
