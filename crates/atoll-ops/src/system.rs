use std::time::Instant;

use atoll_types::ApiError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Context, Operation, ReadOperation, Risk};

/// No parameters are required to inspect the running installation.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SystemInfoInput {}

/// Build and runtime information for this control process.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct SystemInfoOutput {
    /// Atoll workspace version.
    pub version: String,
    /// Build target and assertion profile, without host-specific identifiers.
    pub build: String,
    /// Whole seconds since the registry started.
    pub uptime_seconds: u64,
    /// Number of operation definitions registered on this server.
    pub operation_count: usize,
}

pub(crate) struct SystemInfo {
    pub(crate) started: Instant,
}

impl Operation for SystemInfo {
    type Input = SystemInfoInput;
    type Output = SystemInfoOutput;

    const NAME: &'static str = "system.info";
    const SUMMARY: &'static str = "Inspect the running Atoll installation";
    const DESCRIPTION: &'static str =
        "Return the version, build target, uptime and number of registered operations.";
    const CAPABILITY: &'static str = "system.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for SystemInfo {
    async fn execute(&self, ctx: &Context, _: Self::Input) -> Result<Self::Output, ApiError> {
        let profile = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        Ok(SystemInfoOutput {
            version: env!("CARGO_PKG_VERSION").into(),
            build: format!(
                "{}-{} {profile}",
                std::env::consts::ARCH,
                std::env::consts::OS
            ),
            uptime_seconds: self.started.elapsed().as_secs(),
            operation_count: ctx.operation_count,
        })
    }
}
