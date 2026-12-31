use std::collections::{BTreeMap, BTreeSet};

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
    /// Lists that players open in the game.
    pub lists: BTreeMap<String, crate::list::List>,
    /// Titles of these lists in English, or in the only language of the part.
    pub titles: BTreeMap<String, String>,
    /// Rights that this part defines for its own operations, events, facts
    /// and functions. Those of Atoll and of a direct dependency are not
    /// among them.
    pub rights: BTreeSet<String>,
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
    /// Entries of a type can start over for every player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rhythm: Option<Rhythm>,
}

/// Which field of an entry says how often a player can take it up. The host
/// derives the day or the week from its own clock and the time zone of the
/// network. A service can neither choose nor change it.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rhythm {
    /// JSON Pointer to a text field that offers `once`, `day` and `week` or
    /// some of them.
    pub field: String,
    /// Fact of this part about one player and one entry of this type. While
    /// it holds, the entry stays with the player after its day or week, for
    /// example because a reward is still to be collected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_while: Option<String>,
    /// Message of this part for everybody who is online when a new day or
    /// week begins and a published entry of this type starts over with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// How often a player can take an entry up from the beginning.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pace {
    /// One time, for good.
    #[default]
    Once,
    /// Again with every new day of the network.
    Day,
    /// Again with every Monday of the network.
    Week,
}

impl Rhythm {
    /// What one version of an entry has chosen. Without the field it is once.
    pub fn pace(&self, entry: &Value) -> Option<Pace> {
        match entry.pointer(&self.field) {
            Some(value) => Pace::deserialize(value).ok(),
            None => Some(Pace::Once),
        }
    }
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
    /// The player and the entry that this operation is about, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<About>,
    /// Named service function. Its declared reads select the operation's
    /// exact records and bounded pages from the named input arguments.
    pub uses: String,
    /// Required capability.
    pub right: String,
    /// Maximum side effects.
    pub risk: Risk,
    /// Reserved for a condition on the caller. The checks refuse it for now.
    pub requires: Option<crate::FactUse>,
    /// Self-contained request schema.
    pub input: Value,
    /// Self-contained response schema.
    pub output: Value,
}

/// Names of the inputs that select one player and one entry. The host looks
/// for both in the network and chooses the version of the entry that counts
/// for this player. Records, messages and rewards then belong to them, as
/// they do after a click.
#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    /// Input of the type `atoll.player`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<String>,
    /// Input whose type is a content type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
}

pub(crate) fn pointer(s: &str) -> bool {
    s.starts_with('/') && s.split('~').skip(1).all(|s| s.starts_with(['0', '1']))
}

// A field can share a chain of local definitions. Bound the total number of
// jumps per lookup, including references inside repeated members and cycles.
const LOCAL_REF_LIMIT: usize = 32;

impl Definition {
    fn local<'a>(&'a self, mut node: &'a Value, remaining: &mut usize) -> Option<&'a Value> {
        while let Some(reference) = node.get("$ref") {
            *remaining = remaining.checked_sub(1)?;
            let path = reference.as_str()?.strip_prefix('#')?;
            node = self.json_schema.pointer(path)?;
        }
        Some(node)
    }

    /// Resolve a field through object properties and repeated members. A
    /// wildcard may only descend through a declared array, never an object.
    /// A choice (`oneOf` or `anyOf`) has the fields of all its branches, and
    /// the first branch that has the field counts. Follow at most 32 local
    /// JSON Pointer references and branches.
    pub fn field(&self, pattern: &str) -> Option<&Value> {
        if !pointer(pattern) {
            return None;
        }
        let parts: Vec<_> = pattern[1..].split('/').collect();
        let mut remaining = LOCAL_REF_LIMIT;
        self.descend(&self.json_schema, &parts, &mut remaining)
    }

    fn descend<'a>(
        &'a self,
        node: &'a Value,
        parts: &[&str],
        remaining: &mut usize,
    ) -> Option<&'a Value> {
        let node = self.local(node, remaining)?;
        let Some((part, rest)) = parts.split_first() else {
            return Some(node);
        };
        let child = if *part == "*" {
            node.get("items").filter(|_| node["type"] == "array")
        } else {
            let name = part.replace("~1", "/").replace("~0", "~");
            node.get("properties").and_then(|fields| fields.get(name))
        };
        if let Some(child) = child {
            return self.descend(child, rest, remaining);
        }
        for branch in ["oneOf", "anyOf"]
            .into_iter()
            .filter_map(|choice| node[choice].as_array())
            .flatten()
        {
            *remaining = remaining.checked_sub(1)?;
            if let Some(field) = self.descend(branch, parts, remaining) {
                return Some(field);
            }
        }
        None
    }

    #[cfg(unix)]
    fn reorder_key(&self, list: &Value, key: &str) -> bool {
        let mut remaining = LOCAL_REF_LIMIT;
        let Some(item) = self.local(&list["items"], &mut remaining) else {
            return false;
        };
        list["type"] == "array"
            && item["required"]
                .as_array()
                .is_some_and(|keys| keys.iter().any(|k| k == key))
            && self
                .local(&item["properties"][key], &mut remaining)
                .is_some_and(|field| field["type"] == "string")
    }
}

#[cfg(unix)]
mod strict;
#[cfg(unix)]
pub(crate) mod validate;
