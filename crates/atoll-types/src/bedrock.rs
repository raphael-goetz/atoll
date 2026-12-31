//! The Bedrock setting and what the local proxy has been able to verify.

use std::net::Ipv4Addr;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// Desired state of one network's Bedrock listener.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BedrockSettings {
    /// Accept new connections. Existing connections survive a change.
    pub enabled: bool,
    /// Shared TCP and UDP port.
    pub port: u16,
    /// Prefix separating a gamertag from a Java name.
    pub name_mark: String,
    /// IPv4 address advertised through a router, if configured.
    pub public_address: Option<Ipv4Addr>,
}

impl Default for BedrockSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 19132,
            name_mark: ".".into(),
            public_address: None,
        }
    }
}

/// A switch alone preserves the owner's advanced settings.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetBedrock {
    /// Turn new Bedrock admissions on or off.
    pub enabled: bool,
    /// Use the same nonzero port for TCP and UDP.
    pub port: Option<u16>,
    /// Choose one of . ! ~ + -
    pub name_mark: Option<String>,
    /// A public IPv4 address. An empty string restores automatic selection.
    pub public_address: Option<String>,
}

/// A failed attempt contains no player identity or network address.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JoinFailure {
    /// When the attempt ended.
    pub at: Timestamp,
    /// A single sentence selected by the listener.
    pub reason: String,
}

/// Current network setting, local observations and recent failures.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BedrockView {
    /// Stored setting, including edits that have not reached the listener yet.
    pub settings: BedrockSettings,
    /// Both local sockets are listening with the saved settings.
    pub listening: bool,
    /// Whether this host verifies Xbox accounts, if it runs the proxy.
    pub accounts_checked: Option<bool>,
    /// Addresses to share, without the port. Never a wildcard bind address.
    pub addresses: Vec<Ipv4Addr>,
    /// What has and has not been verified about reachability.
    pub status: String,
    /// Most recent failures first, for this run only.
    pub failures: Vec<JoinFailure>,
}
