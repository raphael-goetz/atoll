use std::{collections::BTreeMap, sync::OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Risk;

/// A single namespace for host names and operation descriptors.
pub type Catalogue = BTreeMap<String, HostItem>;

/// What a public name can be used for.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    /// A built-in definition.
    Type,
    /// An individually authorized request.
    Operation,
    /// A trusted event.
    Event,
    /// A callable step.
    Action,
    /// A port type.
    Value,
    /// A host-verified fact about an event.
    Evidence,
    /// A permitted proposal.
    Effect,
    /// A named match import.
    Capability,
}

/// Public contract of one name. A false schema means no such input or output.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostItem {
    /// Place in the contract.
    pub kind: HostKind,
    /// Exact data or interface version.
    pub version: u32,
    /// Right the caller and part both need, if any.
    pub right: Option<String>,
    /// Maximum effects for a callable operation.
    pub risk: Option<Risk>,
    /// JSON Schema for input or a reference to a WIT interface.
    pub input: Value,
    /// JSON Schema for output, including event bodies and type values.
    pub output: Value,
}

/// The exact public catalogue distributed with this build, available offline.
/// The CLI generates it from the registry, built-in types and SDK contracts.
pub fn catalogue() -> Result<&'static Catalogue, &'static str> {
    static DATA: OnceLock<Result<Catalogue, &'static str>> = OnceLock::new();
    DATA.get_or_init(|| {
        serde_json::from_str(include_str!("../catalogue.json"))
            .map_err(|_| "The installed parts catalogue is unreadable")
    })
    .as_ref()
    .map_err(|e| *e)
}
