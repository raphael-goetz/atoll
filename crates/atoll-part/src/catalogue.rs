use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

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

fn operation() -> HostKind {
    HostKind::Operation
}

fn is_operation(kind: &HostKind) -> bool {
    *kind == HostKind::Operation
}

fn initial_version() -> u32 {
    1
}

fn is_initial(version: &u32) -> bool {
    *version == initial_version()
}

/// Offline checking contract of one name. A false schema means no such input
/// or output. Operation result schemas live in the registry and are omitted.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostItem {
    /// Place in the contract.
    #[serde(default = "operation", skip_serializing_if = "is_operation")]
    pub kind: HostKind,
    /// Exact data or interface version.
    #[serde(default = "initial_version", skip_serializing_if = "is_initial")]
    pub version: u32,
    /// Right the caller and part both need, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
    /// Maximum effects for a callable operation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<Risk>,
    /// Fields checked on calls and forms, or a reference to a WIT interface.
    pub input: Value,
    /// Event or action schema, content form fields, or null for operations.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub output: Value,
}

/// The public checking catalogue distributed with this build, available offline.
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

fn space(right: &str) -> &str {
    right.split_once('.').map_or(right, |(first, _)| first)
}

/// Whether names like this one are kept for the rights of Atoll, including
/// those that a later version adds. A part names its own rights differently,
/// so this also tells a right of Atoll from one that a part defines.
pub fn reserved(right: &str) -> bool {
    static SPACES: OnceLock<BTreeSet<&'static str>> = OnceLock::new();
    SPACES
        .get_or_init(|| {
            // The contract's own names, and the approval of production
            // changes, which no operation asks for by itself.
            let mut spaces = BTreeSet::from(["atoll", "ops"]);
            let host = catalogue().ok().into_iter().flat_map(BTreeMap::values);
            spaces.extend(host.filter_map(|item| item.right.as_deref()).map(space));
            spaces
        })
        .contains(space(right))
}
