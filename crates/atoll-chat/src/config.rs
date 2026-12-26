//! Durable network policy. Publish through the registry and install committed
//! snapshots on each edge. No chat bodies or audience data enter these tables.

use std::collections::BTreeMap;

use atoll_store::{ReadTransaction, Table, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, NetworkId,
    chat::{
        AudienceRule, Change, Channel, Configuration, Configure, Retention, Window,
        filter::FilterSet,
    },
};

use crate::{filter::CompiledFilter, limits};

const CONFIG: Table<NetworkId, Configuration> = Table::new("chat.configuration", 1);
const VERSIONS: Table<(NetworkId, String, u64), FilterSet> = Table::new("chat.filters", 1);
const RETIRED: Table<(NetworkId, String), u64> = Table::new("chat.retired", 1);

fn invalid() -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, "Invalid chat configuration")
}

pub(crate) struct Policy {
    pub revision: u64,
    pub channels: BTreeMap<String, Channel>,
    pub filters: BTreeMap<String, (u64, CompiledFilter)>,
}

fn window(value: Window) -> Result<u64, ApiError> {
    if !(1..=86400).contains(&value.seconds) || value.bytes == 0 {
        return Err(invalid());
    }
    Ok(u64::from(value.bytes))
}

impl Policy {
    pub(crate) fn compile(config: &Configuration) -> Result<Self, ApiError> {
        if config.channels.len() > 256 || config.filters.len() > 32 {
            return Err(invalid());
        }
        let mut filters = BTreeMap::new();
        let mut remaining = 32_768usize;
        for set in &config.filters {
            remaining = remaining.checked_sub(set.rules.len()).ok_or_else(invalid)?;
            let prepared = CompiledFilter::compile(set).map_err(|_| invalid())?;
            if filters
                .insert(set.name.clone(), (set.revision, prepared))
                .is_some()
            {
                return Err(invalid());
            }
        }
        let mut channels = BTreeMap::new();
        let mut bytes = window(config.public_window)?;
        for channel in &config.channels {
            let rule = match channel.name.as_str() {
                "public" => AudienceRule::Public,
                "direct" => AudienceRule::Direct,
                "party" => AudienceRule::Party,
                "clan" => AudienceRule::Clan,
                name if name.len() <= 64
                    && name.starts_with(|c: char| c.is_ascii_lowercase())
                    && name.bytes().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.:/-".contains(&c)
                    }) =>
                {
                    AudienceRule::Members
                }
                _ => return Err(invalid()),
            };
            if rule != channel.audience
                || !filters.contains_key(&channel.filter)
                || channels
                    .insert(channel.name.clone(), channel.clone())
                    .is_some()
            {
                return Err(invalid());
            }
            limits::validate(&channel.limits)?;
            match (rule, channel.retention) {
                (AudienceRule::Public, Retention::Public) => {}
                (AudienceRule::Public, _) | (_, Retention::Public) => return Err(invalid()),
                (_, Retention::Private(Some(w))) => bytes += window(w)?,
                (_, Retention::Private(None)) => {}
            }
        }
        if bytes > 256 * 1024 * 1024
            || ["public", "direct", "party", "clan"]
                .iter()
                .any(|key| !channels.contains_key(*key))
        {
            return Err(invalid());
        }
        Ok(Self {
            revision: config.revision,
            channels,
            filters,
        })
    }
}

/// Read the latest committed version. A fresh network has all standard channels.
pub fn load(tx: &impl ReadTransaction, network: NetworkId) -> Result<Configuration, ApiError> {
    Ok(tx
        .get(CONFIG, &network)?
        .map(|row| row.value)
        .unwrap_or_default())
}

/// Turn off every private capture in the same transaction as the installation
/// policy. Only change revisions where a listener needs to discard a buffer.
/// Restoring a positive ceiling requires a separate channel opt-in.
pub fn disable_private_capture(tx: &mut impl WriteTransaction) -> Result<(), ApiError> {
    for (network, mut row) in tx.scan(CONFIG)? {
        let mut changed = false;
        for channel in &mut row.value.channels {
            if matches!(channel.retention, Retention::Private(Some(_))) {
                channel.retention = Retention::Private(None);
                changed = true;
            }
        }
        if changed {
            row.value.revision = row.value.revision.checked_add(1).ok_or_else(invalid)?;
            tx.put(CONFIG, &network, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

/// Resolve the exact immutable rules referenced by a delivery record, including
/// after a profile has been retired and its name subsequently reused.
pub fn version(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: String,
    revision: u64,
) -> Result<FilterSet, ApiError> {
    if name == "default" && revision == 1 {
        return Ok(FilterSet {
            name,
            revision,
            rules: vec![],
        });
    }
    tx.get(VERSIONS, &(network, name, revision))?
        .map(|r| r.value)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Chat filter revision unavailable"))
}

/// Check the expected revision and compile the entire proposed snapshot without publishing it.
pub fn propose(
    tx: &impl ReadTransaction,
    network: NetworkId,
    input: &Configure,
) -> Result<Configuration, ApiError> {
    let mut config = load(tx, network)?;
    if config.revision != input.expected_revision {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "Chat configuration changed",
        ));
    }
    config.revision = config.revision.checked_add(1).ok_or_else(invalid)?;
    match &input.change {
        Change::Channel(channel) => {
            config.channels.retain(|c| c.name != channel.name);
            config.channels.push(channel.clone());
        }
        Change::RemoveChannel(name) => {
            let count = config.channels.len();
            config.channels.retain(|c| &c.name != name);
            if count == config.channels.len() {
                return Err(invalid());
            }
        }
        Change::Filter { name, rules } => {
            let previous = match config.filters.iter().find(|f| f.name == *name) {
                Some(old) => old.revision,
                None => tx
                    .get(RETIRED, &(network, name.clone()))?
                    .map_or(0, |row| row.value),
            };
            let revision = previous.checked_add(1).ok_or_else(invalid)?;
            config.filters.retain(|f| f.name != *name);
            config.filters.push(FilterSet {
                name: name.clone(),
                revision,
                rules: rules.clone(),
            });
        }
        Change::RemoveFilter(name) => {
            let count = config.filters.len();
            config.filters.retain(|f| &f.name != name);
            if count == config.filters.len() {
                return Err(invalid());
            }
        }
        Change::PublicWindow(w) => config.public_window = *w,
    }
    Policy::compile(&config)?;
    Ok(config)
}

/// Stage a validated revision in the registry's audit, receipt and outbox transaction.
pub fn commit(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    input: &Configure,
) -> Result<u64, ApiError> {
    let proposed = propose(tx, network, input)?;
    match &input.change {
        Change::Filter { name, .. } => {
            let set = proposed
                .filters
                .iter()
                .find(|f| &f.name == name)
                .ok_or_else(invalid)?;
            tx.put(
                VERSIONS,
                &(network, name.clone(), set.revision),
                set,
                Some(0),
            )?;
        }
        Change::RemoveFilter(name) => {
            let previous = load(tx, network)?;
            let set = previous
                .filters
                .iter()
                .find(|f| &f.name == name)
                .ok_or_else(invalid)?;
            tx.put(RETIRED, &(network, name.clone()), &set.revision, None)?;
        }
        _ => {}
    }
    // The same exclusive transaction checked the logical revision in propose.
    tx.put(CONFIG, &network, &proposed, None)?;
    Ok(proposed.revision)
}

#[cfg(test)]
mod tests {
    use atoll_store::{Storage, Store};
    use atoll_types::chat::filter::{Action, Matcher, Rule};

    use super::*;

    #[test]
    fn retired_filter_names_cannot_rewrite_history() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let store = Store::open(dir.path())?;
        let publish = |expected_revision, change| {
            store.write(|tx| {
                Ok(commit(
                    tx,
                    network,
                    &Configure {
                        expected_revision,
                        change,
                    },
                )?)
            })
        };
        let rule = Rule {
            matcher: Matcher::Exact("sample".into()),
            action: Action::Hold,
        };
        let profile = |rules| Change::Filter {
            name: "seasonal".into(),
            rules,
        };
        publish(0, profile(vec![rule.clone()]))?;
        publish(1, Change::RemoveFilter("seasonal".into()))?;
        publish(2, profile(vec![]))?;
        assert!(publish(3, Change::RemoveFilter("default".into())).is_err());
        drop(store);
        let store = Store::open(dir.path())?;
        store.read(|tx| {
            assert_eq!(version(tx, network, "seasonal".into(), 1)?.rules, [rule]);
            assert!(version(tx, network, "seasonal".into(), 2)?.rules.is_empty());
            assert!(version(tx, NetworkId::generate(), "seasonal".into(), 1).is_err());
            assert_eq!(load(tx, network)?.revision, 3);
            Ok(())
        })?;
        Ok(())
    }

    #[test]
    fn invalid_or_misclassified_channels_never_publish() {
        let mut config = Configuration::default();
        for name in ["direct", "party", "clan"] {
            let channel = config.channels.iter_mut().find(|c| c.name == name).unwrap();
            channel.retention = Retention::Public;
            assert!(Policy::compile(&config).is_err());
            config = Configuration::default();
        }
        let mut extra = config.channels[0].clone();
        extra.name = "game:local".into();
        extra.retention = Retention::Private(None);
        config.channels.push(extra);
        assert!(Policy::compile(&config).is_err());
        config.channels[4].audience = AudienceRule::Members;
        assert!(Policy::compile(&config).is_ok());
        config.channels[4].filter = "missing".into();
        assert!(Policy::compile(&config).is_err());
        config.channels[4].filter = "default".into();
        config.channels[4].retention = Retention::Private(Some(Window {
            bytes: u32::MAX,
            seconds: 60,
        }));
        assert!(Policy::compile(&config).is_err());
    }
}
