//! Messages between agents.

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::RunId;

/// Who a message is from or to. The kernel fills in the sender; an agent cannot choose it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AgentAddr {
    pub run: RunId,
    /// The name of the agent definition the run uses.
    pub agent: String,
}

/// A message carries no permissions: the receiver acts with its own capability only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Repeats when a send is retried, so the receiver sees it once.
    pub id: Uuid,
    pub from: AgentAddr,
    pub to: AgentAddr,
    pub body: String,
    #[serde(with = "time::serde::rfc3339")]
    pub sent_at: OffsetDateTime,
    /// How many messages led to this one; bounded, to stop endless ping-pong.
    pub hops: u32,
}
