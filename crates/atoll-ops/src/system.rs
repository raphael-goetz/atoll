use std::{path::Path, time::Instant};

use atoll_store::Storage;
use atoll_types::ApiError;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Context, Operation, ReadOperation, Risk, WriteServices};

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
    /// Number of operation definitions visible to this caller.
    pub operation_count: usize,
    /// Where this installation keeps its data. Needs network.write or
    /// backups.manage.
    pub data_folder: Option<DataFolder>,
}

/// The data folder this installation really uses.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct DataFolder {
    /// Full path on the host.
    pub path: String,
    /// Commands find this folder without `--data-dir`.
    pub default: bool,
    // Which right the caller has seen it with.
    #[serde(skip)]
    grant: &'static str,
}

/// Either right lets its holder start, restore or change the installation, and
/// those commands need the folder.
const FOLDER: [&str; 2] = ["network.write", "backups.manage"];

fn data_folder(ctx: &Context) -> Option<DataFolder> {
    let grant = FOLDER.into_iter().find(|g| ctx.principal.allows(g))?;
    let services = ctx.service::<WriteServices>().ok()?;
    let path = services.store.data_dir();
    let standard = std::env::home_dir().map(|home| home.join(".atoll/control"));
    // The store resolved its links when it opened.
    let same = |other: &Path| other == path || other.canonicalize().is_ok_and(|p| p == path);
    Some(DataFolder {
        path: path.to_string_lossy().into_owned(),
        default: standard.as_deref().is_some_and(same),
        grant,
    })
}

pub(crate) struct SystemInfo {
    pub(crate) started: Instant,
}

impl Operation for SystemInfo {
    type Input = SystemInfoInput;
    type Output = SystemInfoOutput;

    const NAME: &'static str = "system.info";
    const SUMMARY: &'static str = "Inspect the running Atoll installation";
    const DESCRIPTION: &'static str = "Return the version, build target, uptime and number of registered operations. With network.write or backups.manage it also names the data folder on the host.";
    const CAPABILITY: &'static str = "system.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for SystemInfo {
    fn read_grants(output: &SystemInfoOutput) -> &'static [&'static str] {
        match output.data_folder.as_ref().map(|folder| folder.grant) {
            None => &[],
            Some("network.write") => &["network.write"],
            Some(_) => &["backups.manage"],
        }
    }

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
            data_folder: data_folder(ctx),
        })
    }
}
