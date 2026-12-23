//! Identifiers.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// A new id; ids made later sort later (UUID v7).
            #[must_use]
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }

            /// An id that is always the same for the same parent and name, so that repeating
            /// an operation after a crash finds what the first attempt made.
            #[must_use]
            pub fn derived(parent: Uuid, name: &str) -> Self {
                Self(Uuid::new_v5(&parent, name.as_bytes()))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }
    };
}

uuid_id!(
    /// One execution of an agent: the "process id".
    RunId
);
uuid_id!(
    /// A question waiting for a person.
    ApprovalId
);

/// A customer or team whose data is kept apart from the others'.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TenantId(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid tenant `{0}`: use 1-40 lowercase letters, digits or `-`")]
pub struct BadTenant(String);

impl TenantId {
    /// Tenants appear in NATS subjects and object keys, so the alphabet is narrow.
    pub fn new(s: impl Into<String>) -> Result<Self, BadTenant> {
        let s = s.into();
        let ok = (1..=40).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if ok { Ok(Self(s)) } else { Err(BadTenant(s)) }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TenantId {
    type Error = BadTenant;
    fn try_from(s: String) -> Result<Self, BadTenant> {
        Self::new(s)
    }
}

impl From<TenantId> for String {
    fn from(t: TenantId) -> Self {
        t.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The model's id for one tool call, unique within a run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CallId(pub String);

impl fmt::Display for CallId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenants_are_safe_in_subjects_and_keys() {
        assert!(TenantId::new("acme-1").is_ok());
        for bad in ["", "Acme", "a.b", "a/b", "a*", "../x", &"x".repeat(41)] {
            assert!(TenantId::new(bad).is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<TenantId>("\"a.>\"").is_err());
    }

    #[test]
    fn derived_ids_repeat() {
        let p = RunId::generate();
        assert_eq!(RunId::derived(p.0, "call-1"), RunId::derived(p.0, "call-1"));
        assert_ne!(RunId::derived(p.0, "call-1"), RunId::derived(p.0, "call-2"));
    }
}
