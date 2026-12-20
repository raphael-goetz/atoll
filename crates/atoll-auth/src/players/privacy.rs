//! Player data sources for the privacy job owner. These hooks run inside
//! the caller's authorized snapshot or audited transaction. Propagate any
//! error to abort the whole job step, including changes to derived indexes.

use std::collections::{BTreeMap, BTreeSet};

use atoll_store::{ReadTransaction, Snapshot, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, PlayerId, Timestamp};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    EXTERNAL, LINKS, LIVE, NAMES, PENDING, PLAYER_TABLES, PROFILES, REFERENCES, SESSIONS, Subject,
};
use crate::{conflict, invalid};

/// A primary table and any related tables whose records share its lifecycle.
/// A source owns its index keys and removes them before deleting the row.
pub struct PrivacySource {
    /// Stable primary table name, also the section name in an export.
    pub table: &'static str,
    /// Related data and secondary indexes covered by these same handlers.
    pub related: &'static [&'static str],
    /// Check for stored data, including expired records awaiting cleanup.
    pub discover: fn(&Snapshot, Subject) -> Result<bool, ApiError>,
    /// Select eligible records as of the given time, excluding credentials.
    pub export: fn(&Snapshot, Subject, Timestamp) -> Result<Option<Value>, ApiError>,
    /// Remove third-party data before releasing a section to the subject.
    pub redact: fn(Subject, Value) -> Result<Value, ApiError>,
    /// Delete the subject's rows and derived entries.
    pub erase: fn(&mut WriteTx, Subject) -> Result<(), ApiError>,
    /// Prune historical data before the cutoff and expire transient data as of now.
    pub retain: fn(&mut WriteTx, Subject, Timestamp, Timestamp) -> Result<(), ApiError>,
}

impl PrivacySource {
    fn tables(&self) -> impl Iterator<Item = &'static str> + '_ {
        std::iter::once(self.table).chain(self.related.iter().copied())
    }
}

/// Transaction-level privacy hooks. The default set covers the player registry.
pub struct PrivacyRegistry {
    sources: Vec<PrivacySource>,
}

impl Default for PrivacyRegistry {
    fn default() -> Self {
        Self {
            sources: vec![profiles(), sessions(), links(), pending()],
        }
    }
}

impl PrivacyRegistry {
    /// Add another subsystem without allowing two handlers to own one table.
    pub fn register(&mut self, source: PrivacySource) -> Result<(), ApiError> {
        let mut covered: BTreeSet<_> = self
            .sources
            .iter()
            .flat_map(PrivacySource::tables)
            .collect();
        if source
            .tables()
            .any(|name| name.is_empty() || !covered.insert(name))
        {
            return Err(conflict("Invalid or duplicate privacy source"));
        }
        self.sources.push(source);
        Ok(())
    }

    /// Check this crate's table declarations and any further player-data tables.
    pub fn check_coverage(&self, additional: &[&str]) -> Result<(), ApiError> {
        let mut covered = BTreeSet::new();
        for table in self.sources.iter().flat_map(PrivacySource::tables) {
            if !covered.insert(table) {
                return Err(conflict("Duplicate privacy source"));
            }
        }
        if PLAYER_TABLES
            .iter()
            .chain(additional)
            .any(|table| !covered.contains(table))
        {
            return Err(invalid("Missing privacy source"));
        }
        Ok(())
    }

    /// List primary sources with data for this network and player.
    pub fn discover(&self, tx: &Snapshot, subject: Subject) -> Result<Vec<&'static str>, ApiError> {
        let mut found = Vec::new();
        for source in &self.sources {
            if (source.discover)(tx, subject)? {
                found.push(source.table);
            }
        }
        Ok(found)
    }

    /// Assemble only eligible, redacted sections from one consistent snapshot.
    pub fn export(
        &self,
        tx: &Snapshot,
        subject: Subject,
        now: Timestamp,
    ) -> Result<BTreeMap<&'static str, Value>, ApiError> {
        let mut sections = BTreeMap::new();
        for source in &self.sources {
            if let Some(data) = (source.export)(tx, subject, now)? {
                sections.insert(source.table, (source.redact)(subject, data)?);
            }
        }
        Ok(sections)
    }

    /// Remove the subject and dependent indexes. Safe to repeat.
    pub fn erase(&self, tx: &mut WriteTx, subject: Subject) -> Result<(), ApiError> {
        for source in &self.sources {
            (source.erase)(tx, subject)?;
        }
        Ok(())
    }

    /// Keep active data, prune history before `cutoff` and expire challenges at `now`.
    pub fn retain(
        &self,
        tx: &mut WriteTx,
        subject: Subject,
        cutoff: Timestamp,
        now: Timestamp,
    ) -> Result<(), ApiError> {
        for source in &self.sources {
            (source.retain)(tx, subject, cutoff, now)?;
        }
        Ok(())
    }
}

// An identifier can be reassigned. Never remove its new owner's entry.
fn erase_index<K: Serialize>(
    tx: &mut WriteTx,
    table: Table<K, PlayerId>,
    key: K,
    owner: PlayerId,
) -> Result<(), ApiError> {
    if let Some(row) = tx.get(table, &key)?
        && row.value == owner
    {
        tx.delete(table, &key, Some(row.version))?;
    }
    Ok(())
}

fn profiles() -> PrivacySource {
    PrivacySource {
        table: PROFILES.name,
        related: &[NAMES.name, REFERENCES.name],
        discover: |tx, subject| Ok(tx.get(PROFILES, &subject)?.is_some()),
        export: |tx, subject, _| Ok(tx.get(PROFILES, &subject)?.map(|row| json!(row.value))),
        // Exclude lookup references and never join later owners of reused names.
        redact: |subject, row| {
            Ok(json!({
                "player": subject.player,
                "profile": row["profile"],
                "history": row["history"],
            }))
        },
        erase: |tx, subject| {
            if let Some(row) = tx.get(PROFILES, &subject)? {
                let name = row.value.profile.name.to_ascii_lowercase();
                erase_index(tx, NAMES, (subject.network, name), subject.player)?;
                erase_index(
                    tx,
                    REFERENCES,
                    (subject.network, row.value.reference),
                    subject.player,
                )?;
                tx.delete(PROFILES, &subject, Some(row.version))?;
            }
            Ok(())
        },
        retain: |tx, subject, cutoff, _| {
            if let Some(mut row) = tx.get(PROFILES, &subject)? {
                let history = &mut row.value.history;
                let before = history.names.len() + history.skins.len();
                history
                    .names
                    .retain(|p| p.valid_until.is_none_or(|t| t >= cutoff));
                history
                    .skins
                    .retain(|p| p.valid_until.is_none_or(|t| t >= cutoff));
                if before != history.names.len() + history.skins.len() {
                    tx.put(PROFILES, &subject, &row.value, Some(row.version))?;
                }
            }
            Ok(())
        },
    }
}

fn sessions() -> PrivacySource {
    PrivacySource {
        table: SESSIONS.name,
        related: &[LIVE.name],
        discover: |tx, subject| {
            Ok(tx.get(LIVE, &subject)?.is_some() || tx.get(SESSIONS, &subject)?.is_some())
        },
        export: |tx, subject, _| {
            let sessions = super::sessions::history(tx, subject)?;
            Ok((!sessions.is_empty()).then(|| json!(sessions)))
        },
        redact: |_, sessions| {
            // Exclude internal routing and concurrency identifiers.
            Ok(Value::Array(
                sessions
                    .as_array()
                    .ok_or_else(|| invalid("Invalid sessions"))?
                    .iter()
                    .map(|session| {
                        json!({
                            "started_at": session["started_at"],
                            "ended_at": session["ended_at"],
                            "world": session["destination"]["world"],
                        })
                    })
                    .collect(),
            ))
        },
        erase: |tx, subject| {
            tx.delete(LIVE, &subject, None)?;
            tx.delete(SESSIONS, &subject, None)?;
            Ok(())
        },
        retain: |tx, subject, cutoff, _| {
            if let Some(mut row) = tx.get(SESSIONS, &subject)? {
                let before = row.value.len();
                row.value.retain(|s| s.ended_at.is_none_or(|t| t >= cutoff));
                if row.value.is_empty() {
                    tx.delete(SESSIONS, &subject, Some(row.version))?;
                } else if before != row.value.len() {
                    tx.put(SESSIONS, &subject, &row.value, Some(row.version))?;
                }
            }
            Ok(())
        },
    }
}

fn links() -> PrivacySource {
    PrivacySource {
        table: LINKS.name,
        related: &[EXTERNAL.name],
        discover: |tx, subject| Ok(tx.get(LINKS, &subject)?.is_some()),
        export: |tx, subject, _| Ok(tx.get(LINKS, &subject)?.map(|row| json!(row.value))),
        redact: |_, links| {
            // Only confirmed accounts belong to the subject. Omit session bindings.
            Ok(Value::Array(
                links
                    .as_array()
                    .ok_or_else(|| invalid("Invalid links"))?
                    .iter()
                    .map(|link| {
                        json!({
                            "account": link["account"],
                            "linked_at": link["linked_at"],
                        })
                    })
                    .collect(),
            ))
        },
        erase: |tx, subject| {
            if let Some(row) = tx.get(LINKS, &subject)? {
                for link in row.value {
                    erase_index(
                        tx,
                        EXTERNAL,
                        (subject.network, link.account),
                        subject.player,
                    )?;
                }
                tx.delete(LINKS, &subject, Some(row.version))?;
            }
            Ok(())
        },
        // Active links have no independent expiry.
        retain: |_, _, _, _| Ok(()),
    }
}

fn pending() -> PrivacySource {
    PrivacySource {
        table: PENDING.name,
        related: &[],
        discover: |tx, subject| Ok(tx.get(PENDING, &subject)?.is_some()),
        export: |tx, subject, now| {
            Ok(tx
                .get(PENDING, &subject)?
                .filter(|row| row.value.expires_at > now)
                .map(|row| {
                    json!({
                        "account": row.value.account,
                        "expires_at": row.value.expires_at,
                    })
                }))
        },
        // A pending provider subject may belong to somebody else.
        redact: |_, data| {
            Ok(json!({
                "provider": data["account"]["provider"],
                "expires_at": data["expires_at"],
            }))
        },
        erase: |tx, subject| {
            tx.delete(PENDING, &subject, None)?;
            Ok(())
        },
        retain: |tx, subject, _, now| {
            if let Some(row) = tx.get(PENDING, &subject)?
                && row.value.expires_at <= now
            {
                tx.delete(PENDING, &subject, Some(row.version))?;
            }
            Ok(())
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use atoll_store::{Storage, Store};
    use atoll_types::{
        InstanceId, NetworkId,
        players::{AccountLink, Destination, ExternalAccount, LinkId, Profile},
    };

    use super::*;
    use crate::{
        Authenticator,
        players::{Pending, upsert},
    };

    #[test]
    fn coverage_requires_handlers_for_all_declared_tables_and_indexes() {
        let mut registry = PrivacyRegistry::default();
        registry.check_coverage(&[]).unwrap();
        assert!(
            registry
                .check_coverage(&["synthetic.unregistered"])
                .is_err()
        );
        assert!(registry.register(profiles()).is_err());
        registry.sources[0].related = &[REFERENCES.name];
        assert!(registry.check_coverage(&[]).is_err());
    }

    fn profile(name: &str) -> Profile {
        Profile {
            name: name.into(),
            skin: Some(format!("synthetic-{name}")),
        }
    }

    #[test]
    fn every_source_exports_redacts_prunes_and_erases_only_the_requested_subject() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let registry = PrivacyRegistry::default();
        let subject = Subject {
            network: NetworkId::generate(),
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let other = Subject {
            network: subject.network,
            player: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
        };
        let elsewhere = Subject {
            network: NetworkId::generate(),
            ..subject
        };
        let destination = Destination {
            proxy: InstanceId::generate(),
            backend: InstanceId::generate(),
            world: "synthetic".into(),
        };
        auth.player_login(subject, profile("First"), destination.clone())
            .unwrap();
        let live = auth
            .player_login(subject, profile("Next"), destination)
            .unwrap();
        let now = Timestamp::now();
        let cutoff = now.checked_add(Duration::from_secs(1)).unwrap();
        let link = AccountLink {
            account: ExternalAccount {
                provider: "test".into(),
                subject: "verified".into(),
            },
            generation: LinkId::generate(),
            linked_at: now,
        };
        let external_key = (subject.network, link.account.clone());
        let pending = Pending {
            account: ExternalAccount {
                provider: "second".into(),
                subject: "unverified-third-party".into(),
            },
            epoch: live.session().epoch,
            expires_at: now.checked_add(Duration::from_secs(30)).unwrap(),
            verifier: [42; 32],
        };
        let reference = store
            .write(|tx| {
                upsert(tx, other, profile("First"), now)?;
                upsert(tx, elsewhere, profile("Next"), now)?;
                tx.put(LINKS, &subject, &vec![link.clone()], Some(0))?;
                tx.put(EXTERNAL, &external_key, &subject.player, Some(0))?;
                tx.put(PENDING, &subject, &pending, Some(0))?;
                Ok(tx.get(PROFILES, &subject)?.unwrap().value.reference)
            })
            .unwrap();

        store
            .read(|tx| {
                assert_eq!(
                    registry.discover(tx, subject)?.len(),
                    registry.sources.len()
                );
                let data = registry.export(tx, subject, now)?;
                assert_eq!(data.len(), registry.sources.len());
                assert_eq!(
                    data[PROFILES.name]["history"]["names"]
                        .as_array()
                        .unwrap()
                        .len(),
                    2
                );
                assert_eq!(data[SESSIONS.name].as_array().unwrap().len(), 2);
                assert_eq!(data[LINKS.name][0]["account"]["subject"], "verified");
                assert_eq!(
                    data[PENDING.name],
                    json!({
                        "provider": "second", "expires_at": pending.expires_at,
                    })
                );
                let encoded = json!(data).to_string();
                for hidden in [
                    other.player.to_string(),
                    reference.to_string(),
                    link.generation.to_string(),
                    live.session().epoch.to_string(),
                    pending.account.subject.clone(),
                ] {
                    assert!(!encoded.contains(&hidden));
                }
                assert!(
                    !registry
                        .export(tx, subject, pending.expires_at)?
                        .contains_key(PENDING.name)
                );
                Ok(())
            })
            .unwrap();

        store
            .write(|tx| {
                registry.retain(tx, subject, cutoff, pending.expires_at)?;
                let profile = tx.get(PROFILES, &subject)?.unwrap().value;
                assert_eq!(profile.history.names.len(), 1);
                assert_eq!(profile.history.names[0].value, "Next");
                assert_eq!(profile.history.skins.len(), 1);
                assert!(profile.history.skins[0].valid_until.is_none());
                assert!(tx.get(SESSIONS, &subject)?.is_none());
                assert!(tx.get(LIVE, &subject)?.unwrap().value == *live.session());
                assert!(tx.get(LINKS, &subject)?.unwrap().value == [link]);
                assert_eq!(
                    tx.get(EXTERNAL, &external_key)?.unwrap().value,
                    subject.player
                );
                assert!(tx.get(PENDING, &subject)?.is_none());
                // Exercise erasure with a pending confirmation still present.
                tx.put(PENDING, &subject, &pending, Some(0))?;
                registry.erase(tx, subject)?;
                registry.erase(tx, subject)?;
                Ok(())
            })
            .unwrap();

        store
            .read(|tx| {
                assert!(registry.discover(tx, subject)?.is_empty());
                assert!(registry.export(tx, subject, now)?.is_empty());
                assert!(tx.get(REFERENCES, &(subject.network, reference))?.is_none());
                assert!(tx.get(NAMES, &(subject.network, "next".into()))?.is_none());
                assert!(tx.get(EXTERNAL, &external_key)?.is_none());
                assert_eq!(
                    tx.get(NAMES, &(subject.network, "first".into()))?
                        .unwrap()
                        .value,
                    other.player
                );
                assert!(tx.get(PROFILES, &elsewhere)?.is_some());
                Ok(())
            })
            .unwrap();
        assert!(auth.player_context(&live).is_err());
    }
}
