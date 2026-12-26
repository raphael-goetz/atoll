use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use atoll_types::{ApiError, ErrorCode, NetworkId};
use serde::{Deserialize, Serialize};

use super::{
    Mapping, Result, invalid,
    source::{Record, Source, SourceError},
};

/// A server-side allowlist and network-bound source profiles. Keep this
/// configuration outside the operation registry and its plan/audit data.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    #[serde(default)]
    allowlist: Vec<String>,
    profiles: BTreeMap<String, Profile>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    network: NetworkId,
    source: Location,
    #[serde(default)]
    mappings: Vec<Mapping>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Location {
    Export(PathBuf),
    Dump {
        api_version: u32,
        namespace: String,
        file: PathBuf,
    },
    Network {
        api_version: u32,
        base_url: String,
        credential_env: String,
        namespaces: Vec<String>,
    },
}

/// Private worker input, never a transport parameter, audit field or log value.
/// Serialization lets the job pass a scan to its fenced commit in memory.
#[derive(Serialize, Deserialize)]
pub struct Scan {
    pub(super) network: NetworkId,
    pub(super) profile: String,
    pub(super) mappings: Vec<Mapping>,
    pub(super) records: Vec<Record>,
}

/// Aliases are safe for review surfaces and do not resolve as paths.
pub fn valid_profile(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let failed = || invalid("Octopus configuration or export unavailable or too large");
    let file = File::open(path).map_err(|_| failed())?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= limit)
    {
        return Err(failed());
    }
    let mut bytes = vec![];
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| failed())?;
    if bytes.len() as u64 > limit {
        return Err(failed());
    }
    Ok(bytes)
}

fn source_error(error: SourceError) -> ApiError {
    let code = match error {
        SourceError::Read => ErrorCode::Unavailable,
        SourceError::Changed => ErrorCode::Conflict,
        _ => ErrorCode::InvalidInput,
    };
    let mut result = ApiError::new(code, error.to_string());
    result.retryable = error == SourceError::Read;
    result
}

impl Profiles {
    /// Read the operator-owned JSON mapping file named by `ATOLL_OCTOPUS_CONFIG`.
    pub fn from_env() -> Result<Self> {
        let path = std::env::var_os("ATOLL_OCTOPUS_CONFIG")
            .ok_or_else(|| {
                invalid("Octopus import is not configured: ATOLL_OCTOPUS_CONFIG is not set")
                    .with_guidance(
                        "Set the environment variable ATOLL_OCTOPUS_CONFIG to a JSON file with import profiles before starting atoll up or atoll api serve, then restart it. A profile can also read an offline export or dump instead of a running Octopus. The format is in docs/development/octopus-import.md.",
                    )
            })?;
        let json =
            super::source::unique_json(&read(Path::new(&path), 1024 * 1024)?).map_err(|_| {
                invalid("Invalid Octopus profile configuration in ATOLL_OCTOPUS_CONFIG")
            })?;
        serde_json::from_value(json)
            .map_err(|_| invalid("Invalid Octopus profile configuration in ATOLL_OCTOPUS_CONFIG"))
    }

    /// Fetch one bounded source snapshot without opening a store transaction.
    pub async fn scan(&self, network: NetworkId, profile: &str) -> Result<Scan> {
        let config = self
            .profiles
            .get(profile)
            .filter(|p| valid_profile(profile) && p.network == network)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown Octopus profile"))?;
        let source = match &config.source {
            Location::Export(file) => Source::export(&read(file, 16 * 1024 * 1024)?),
            Location::Dump {
                api_version,
                namespace,
                file,
            } => Source::dump(*api_version, namespace, &read(file, 16 * 1024 * 1024)?),
            Location::Network {
                api_version,
                base_url,
                credential_env,
                namespaces,
            } => Source::network(
                base_url,
                &self.allowlist,
                credential_env,
                *api_version,
                namespaces.clone(),
            ),
        }
        .map_err(source_error)?;
        let mut records = source.scan().await.map_err(source_error)?;
        records.sort_by(|a, b| {
            (
                &a.key,
                a.version,
                a.revision,
                &a.digest,
                a.transient,
                &a.issue,
            )
                .cmp(&(
                    &b.key,
                    b.version,
                    b.revision,
                    &b.digest,
                    b.transient,
                    &b.issue,
                ))
        });
        Ok(Scan {
            network,
            profile: profile.to_owned(),
            mappings: config.mappings.clone(),
            records,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_missing_configuration_names_the_variable() {
        // Nothing in this process sets it; a developer's shell might.
        if std::env::var_os("ATOLL_OCTOPUS_CONFIG").is_some() {
            return;
        }
        let error = super::Profiles::from_env().err().unwrap();
        assert!(error.message.contains("ATOLL_OCTOPUS_CONFIG"));
        let guidance = error.details["guidance"].as_str().unwrap();
        assert!(guidance.contains("offline export"), "{guidance}");
    }
}
