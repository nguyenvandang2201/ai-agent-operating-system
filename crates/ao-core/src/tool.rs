//! What the kernel knows about a tool.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Usd;

/// What may be done when a worker died and nobody knows whether the tool ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolClass {
    /// Changes nothing: run it again.
    ReadOnly,
    /// Honours an idempotency key: run it again with the same key.
    Idempotent,
    /// Acts on the outside world: never repeated without a check or a person.
    SideEffect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Dotted name: `<server>.<tool>`.
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub class: ToolClass,
    /// Whether results come from outside (web pages, mail, other people's files). They are
    /// marked as data for the model, and what is remembered from them is untrusted.
    #[serde(default)]
    pub untrusted_output: bool,
    /// What one call costs, if the tool is paid.
    #[serde(default)]
    pub cost: Usd,
    /// Names of the secrets its input may refer to.
    #[serde(default)]
    pub secrets: Vec<String>,
}

/// Tool names on the wire may only hold letters, digits, `_` and `-`: `web.search` is sent as
/// `web__search`.
#[must_use]
pub fn wire_name(name: &str) -> String {
    name.replace('.', "__")
}

#[must_use]
pub fn from_wire_name(name: &str) -> String {
    name.replace("__", ".")
}
