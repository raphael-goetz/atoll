use std::collections::BTreeMap;

pub use atoll_types::Risk;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Validated public descriptions keyed by contribution ID, ready to stage
/// without reopening mutable paths.
#[derive(Clone, Debug, Default)]
pub struct Documents {
    /// Content, public events and host state, distinguished in the manifest.
    pub definitions: BTreeMap<String, Definition>,
    /// Host-evaluated, permissioned projections of records.
    pub facts: BTreeMap<String, crate::Fact>,
    /// Operation contracts.
    pub operations: BTreeMap<String, Operation>,
    /// Saved recipe graphs.
    pub recipes: BTreeMap<String, crate::recipe::Recipe>,
    /// Pages and forms.
    pub pages: BTreeMap<String, crate::page::Page>,
}

/// Redacted replay envelope for authorized subscribers, including external
/// clients. Only the host supplies the network-scoped cursor and ID.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PublicEvent {
    /// Existing outbox identity, operation and resume cursor. The topic is
    /// the qualified name of the public event.
    pub envelope: atoll_types::EventEnvelope,
    /// Positive public schema version.
    pub version: u32,
    /// Reviewed fields only. Subject, state and evidence stay private.
    pub body: Value,
}

/// One immutable schema version. Its identity comes from the manifest, not
/// from its file name. State, public events and content use the same shape.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    /// Positive data version, independent of the part release.
    pub version: u32,
    /// Self-contained JSON Schema.
    pub json_schema: Value,
    /// JSON Pointer patterns to target families. Each * crosses one array.
    #[serde(default)]
    pub references: BTreeMap<String, String>,
    /// JSON Pointer patterns containing opaque player IDs, including lists.
    #[serde(default)]
    pub players: Vec<String>,
    /// Earlier data version to named converter.
    #[serde(default)]
    pub migrations: BTreeMap<u32, String>,
}

/// Contract of a named operation. The host owns discovery, planning, access,
/// trusted confirmation and audit for every surface.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    /// Positive interface version.
    pub version: u32,
    /// Short explanation for discovery.
    pub summary: String,
    /// Named service function. Its declared reads select the operation's
    /// exact records and bounded pages from the named input arguments.
    pub uses: String,
    /// Required capability.
    pub right: String,
    /// Maximum side effects.
    pub risk: Risk,
    /// Boolean caller fact required at discovery, read, plan and application.
    pub requires: Option<crate::FactUse>,
    /// Self-contained request schema.
    pub input: Value,
    /// Self-contained response schema.
    pub output: Value,
}

pub(crate) fn pointer(s: &str) -> bool {
    s.starts_with('/') && s.split('~').skip(1).all(|s| s.starts_with(['0', '1']))
}

impl Definition {
    /// Resolve a field through object properties and repeated members. A
    /// wildcard may only descend through a declared array, never an object.
    pub fn field(&self, pattern: &str) -> Option<&Value> {
        if !pointer(pattern) {
            return None;
        }
        let mut node = &self.json_schema;
        for part in pattern[1..].split('/') {
            node = if part == "*" {
                if node["type"] != "array" {
                    return None;
                }
                node.get("items")?
            } else {
                node.get("properties")?
                    .get(part.replace("~1", "/").replace("~0", "~"))?
            };
        }
        Some(node)
    }
}

#[cfg(unix)]
mod strict;
#[cfg(unix)]
pub(crate) mod validate;
