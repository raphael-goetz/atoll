//! Function contracts are declared once, beside their component.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::recipe::Ports;

/// A key is ordered. The network is implicit. An empty key selects its one
/// network record. Each entry and its dependencies are pinned on creation.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    /// Permanent field name.
    pub name: String,
    /// Host-validated value class.
    pub kind: KeyKind,
    /// Required for an entry and forbidden for the other kinds.
    pub definition: Option<String>,
}

/// Player handles in keys and marked player fields in values are indexed
/// for the host's export, erasure and retention policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyKind {
    /// Opaque player handle.
    Player,
    /// Content ID in a named family.
    Entry,
    /// Short UTF-8 string, at most 96 bytes.
    Text,
    /// Unsigned 64-bit integer.
    Number,
}

/// Select a record or a bounded page by an ordered prefix of its key.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// State of this part.
    pub state: String,
    /// Key field to typed function input or host context path.
    pub key: BTreeMap<String, String>,
    /// Required for a prefix. A page is read-only and has at most 256 records.
    pub limit: Option<u16>,
    /// Enforce a trusted event deadline from a pinned entry.
    pub cutoff: Option<Cutoff>,
}

/// Reject events occurring at or after the named entry's deadline.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cutoff {
    /// Name of the selected entry key.
    pub entry: String,
    /// JSON Pointer to UTC milliseconds on the pinned definition.
    pub field: String,
}

/// A named, private projection. Only the host reads the underlying record.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    /// Version of this projection.
    pub version: u32,
    /// Locally owned state.
    pub state: String,
    /// JSON Pointer to a scalar field of the record.
    pub field: String,
    /// If supplied, project equality instead of the field itself.
    pub equals: Option<Value>,
    /// Authorization checked before evaluation and again at commit.
    pub right: String,
}

/// One permitted fact about an exact record, or the number of entries for
/// which it holds.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FactUse {
    /// Public name of the private projection.
    pub fact: String,
    /// Complete key. A player used for authorization must be the caller. An
    /// entry can also come from a reference of the addressed entry, such as
    /// `event.entry/after`. Without that reference the fact is null. Leave the
    /// entry out to count the entries of the player for which a fact with
    /// `equals` holds.
    pub key: BTreeMap<String, String>,
}

/// The addressed entry and the reference that a key source follows from it.
pub fn followed(source: &str) -> Option<(&str, &str)> {
    let (root, path) = source.split_at(source.find('/')?);
    matches!(root, "event.entry" | "list.entry").then_some((root, path))
}

/// Named function in the service or match component. The component ID and
/// function name joined by a dot form the callable name visible to recipes.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    /// Typed named inputs.
    #[serde(default)]
    pub inputs: Ports,
    /// Typed named outputs.
    #[serde(default)]
    pub outputs: Ports,
    /// Named host-selected records, evaluated before the first step runs.
    #[serde(default)]
    pub reads: BTreeMap<String, Read>,
    /// Read-only, authorized values from this part or its dependencies.
    #[serde(default)]
    pub facts: BTreeMap<String, FactUse>,
    /// Host effects this function may propose.
    #[serde(default)]
    pub effects: BTreeSet<String>,
    /// Account alias to a player input or an exact record read. Only
    /// accounts granted by the host for this delivery can be supplied.
    #[serde(default)]
    pub accounts: BTreeMap<String, String>,
    /// Right that another part needs to use this function. Without one, a
    /// function that works with records, events or payments of its own part
    /// stays closed to the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
}

impl Function {
    /// Whether it works with something that belongs to its own part, such
    /// as records, events, alarms or payments. Another part then needs the
    /// right that the owner has put on it. A function that only decides,
    /// calculates or sends a message is open to every part.
    pub fn private(&self) -> bool {
        !self.reads.is_empty() || self.effects.iter().any(|name| name != "atoll.notify")
    }
}
