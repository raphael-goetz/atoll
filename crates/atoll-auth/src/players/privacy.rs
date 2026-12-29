//! Player data sources for the privacy job owner. These hooks run inside
//! the caller's authorized snapshot or audited transaction. Propagate any
//! error to abort the whole job step, including changes to derived indexes.

use std::collections::{BTreeMap, BTreeSet};

use atoll_moderation::observe::{self, Observation};
use atoll_store::{ReadTransaction, Snapshot, Table, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, NetworkId, PlayerId, Timestamp,
    players::{IdentityHistory, PlayerRef, Session},
};
use serde::Serialize;
use serde_json::{Value, json};

use super::console::{STAFF_CODES, withdraw_offer};
pub(crate) use super::links::verify_request;
use super::{
    DISCORD_CODES, EXTERNAL, FORMER, LINKED_SESSIONS, LINKS, LIVE, NAMES, PENDING, PLAYER_TABLES,
    PROFILES, RECENT, REFERENCES, SESSIONS, STAFF_LINKS, Subject, VISITS,
};
use crate::{conflict, invalid};

pub(crate) fn resolve_target(
    tx: &impl ReadTransaction,
    network: NetworkId,
    reference: PlayerRef,
) -> Result<(Subject, Option<AccountId>), ApiError> {
    let subject = super::resolve(tx, network, reference)?;
    let mut account = None;
    if let Some(row) = tx.get(LINKS, &subject)? {
        for link in &row.value {
            if let Some(id) = super::links::verified_account(tx, subject, link)? {
                if account.replace(id).is_some() {
                    return Err(conflict("Ambiguous account link"));
                }
                crate::accounts::account(tx, id)?;
            }
        }
    }
    Ok((subject, account))
}

// Never infer consent to erase an account from a link in an old snapshot.
// The same verified game identity can have an earlier reference, for example
// after returning between two erasures.
pub(crate) fn restored_player(
    tx: &impl ReadTransaction,
    network: NetworkId,
    matches_player: impl Fn(PlayerId) -> bool,
    matches_reference: impl Fn(PlayerRef) -> bool,
) -> Result<Option<(Subject, PlayerRef)>, ApiError> {
    let mut matched = None;
    tx.visit_group(REFERENCES, &network, |reference, row| {
        let player = row.value;
        if matches_player(player) {
            let subject = Subject { network, player };
            if matched.replace((subject, reference)).is_some()
                || tx
                    .get(PROFILES, &subject)?
                    .is_none_or(|p| p.value.reference != reference)
            {
                return Err(conflict("Inconsistent restored player directory").into());
            }
        } else if matches_reference(reference) {
            return Err(conflict("Inconsistent restored player reference").into());
        }
        Ok(())
    })?;
    if matched.is_none() {
        // A missing index must not turn a subject with a live profile into
        // a successful no-op. An older copy can legitimately predate login.
        tx.visit(PROFILES, |subject, row| {
            if subject.network == network
                && (matches_player(subject.player) || matches_reference(row.value.reference))
            {
                return Err(conflict("Incomplete restored player directory").into());
            }
            Ok(())
        })?;
    }
    Ok(matched)
}

// Older owner APIs require two player selectors even for staff attribution.
// Supply fresh, unassigned selectors for the account-only pass. Never borrow
// another profile, including the account's previous linked character.
pub(crate) fn absent_player(
    tx: &impl ReadTransaction,
    network: NetworkId,
) -> Result<(Subject, PlayerRef), ApiError> {
    let subject = Subject {
        network,
        player: PlayerId(uuid::Uuid::from_bytes(super::random()?)),
    };
    let reference = PlayerRef::generate();
    if tx.get(PROFILES, &subject)?.is_some() || tx.get(REFERENCES, &(network, reference))?.is_some()
    {
        return Err(conflict("Restored player selector already in use"));
    }
    Ok((subject, reference))
}

/// Select eligible data with an optional history cutoff and the current time.
pub type Export =
    fn(&Snapshot, Subject, Option<Timestamp>, Timestamp) -> Result<Option<Value>, ApiError>;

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
    pub export: Export,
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
            // Observations are keyed by the player reference, which the
            // profile source removes, and an invitation can still be keyed by
            // the name in it. They have to go first.
            sources: vec![
                observations(),
                super::door::privacy(),
                profiles(),
                sessions(),
                links(),
                pending(),
                discord_codes(),
            ],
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
        self.sections(tx, subject, None, now)
    }

    /// Omit history whose retention has expired, even before a scheduled sweep.
    pub fn export_since(
        &self,
        tx: &Snapshot,
        subject: Subject,
        cutoff: Timestamp,
        now: Timestamp,
    ) -> Result<BTreeMap<&'static str, Value>, ApiError> {
        self.sections(tx, subject, Some(cutoff), now)
    }

    fn sections(
        &self,
        tx: &Snapshot,
        subject: Subject,
        cutoff: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<BTreeMap<&'static str, Value>, ApiError> {
        let mut sections = BTreeMap::new();
        for source in &self.sources {
            if let Some(data) = (source.export)(tx, subject, cutoff, now)? {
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

fn prune_history(history: &mut IdentityHistory, cutoff: Timestamp) -> usize {
    let before = history.names.len() + history.skins.len();
    history
        .names
        .retain(|p| p.valid_until.is_none_or(|t| t > cutoff));
    history
        .skins
        .retain(|p| p.valid_until.is_none_or(|t| t > cutoff));
    before - history.names.len() - history.skins.len()
}

pub(super) fn prune_sessions(sessions: &mut Vec<Session>, cutoff: Timestamp) -> usize {
    let before = sessions.len();
    sessions.retain(|s| s.ended_at.is_none_or(|t| t > cutoff));
    before - sessions.len()
}

// Count individual history periods, sessions and challenges. Retain only the
// affected keys in memory and use the exact same predicates for writeback.
fn expired(
    tx: &impl ReadTransaction,
    cutoff: Timestamp,
    now: Timestamp,
) -> Result<(usize, BTreeSet<Subject>), ApiError> {
    let mut count = 0;
    let mut subjects = BTreeSet::new();
    let mut record = |subject, removed| {
        if removed > 0 {
            count += removed;
            subjects.insert(subject);
        }
        Ok(())
    };
    tx.visit(PROFILES, |subject, mut row| {
        record(subject, prune_history(&mut row.value.history, cutoff))
    })?;
    tx.visit(SESSIONS, |subject, mut row| {
        record(subject, prune_sessions(&mut row.value, cutoff))
    })?;
    tx.visit(PENDING, |subject, row| {
        record(subject, usize::from(row.value.expires_at <= now))
    })?;
    tx.visit(DISCORD_CODES, |subject, row| {
        record(subject, usize::from(row.value.expires_at <= now))
    })?;
    tx.visit(LINKED_SESSIONS, |subject, row| {
        record(
            subject,
            row.value
                .iter()
                .filter(|grant| grant.expires_at <= now)
                .count(),
        )
    })?;
    for (network, staff, observation) in observe::all(tx)? {
        if forgettable(&observation, cutoff)
            && let Some(row) = tx.get(REFERENCES, &(network, staff))?
        {
            count += 1;
            subjects.insert(Subject {
                network,
                player: row.value,
            });
        }
    }
    Ok((count, subjects))
}

fn forgettable(observation: &Observation, cutoff: Timestamp) -> bool {
    observation.closed() && observation.since <= cutoff
}

// Staff codes can expire before a player has made an offer. Their only
// lookup key is the account, so a walk of player subjects cannot reach them.
fn expired_codes(tx: &impl ReadTransaction, now: Timestamp) -> Result<Vec<AccountId>, ApiError> {
    let mut keys = Vec::new();
    tx.visit(STAFF_CODES, |account, row| {
        if row.value.expires_at <= now {
            keys.push(account);
        }
        Ok(())
    })?;
    Ok(keys)
}

pub(crate) fn preview(
    tx: &impl ReadTransaction,
    cutoff: Timestamp,
    now: Timestamp,
) -> Result<usize, ApiError> {
    Ok(expired(tx, cutoff, now)?.0 + expired_codes(tx, now)?.len())
}

pub(crate) fn retain(
    tx: &mut WriteTx,
    cutoff: Timestamp,
    now: Timestamp,
) -> Result<usize, ApiError> {
    let (count, subjects) = expired(tx, cutoff, now)?;
    let registry = PrivacyRegistry::default();
    for subject in subjects {
        registry.retain(tx, subject, cutoff, now)?;
    }
    let codes = expired_codes(tx, now)?;
    for account in &codes {
        tx.delete(STAFF_CODES, account, None)?;
    }
    Ok(count + codes.len())
}

pub(crate) fn erase_account_challenges(tx: &mut WriteTx, id: AccountId) -> Result<(), ApiError> {
    tx.delete(STAFF_CODES, &id, None)?;
    // The restored account might still be bound to a different character.
    // Unlink that one credential without deleting the character or its data.
    if let Some(link) = tx.get(STAFF_LINKS, &id)? {
        let (subject, generation) = link.value;
        let links = super::links::accounts(tx, subject)?;
        let verified = links.iter().find(|l| l.generation == generation);
        if verified
            .map(|l| super::links::verified_account(tx, subject, l))
            .transpose()?
            .flatten()
            != Some(id)
        {
            return Err(conflict("Inconsistent restored account link"));
        }
        super::links::unlink(tx, subject, super::links::LOCAL_PROVIDER)?;
    }
    let mut matches = Vec::new();
    tx.visit(PENDING, |subject, row| {
        if super::links::refers_to(&row.value, id) {
            matches.push((subject, row.version));
        }
        Ok(())
    })?;
    for (subject, version) in matches {
        tx.delete(PENDING, &subject, Some(version))?;
    }
    Ok(())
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

// The staff character's own state before its last observation. The row also
// names the observed player, which never leaves in an export.
fn observations() -> PrivacySource {
    fn own(
        tx: &impl ReadTransaction,
        subject: Subject,
    ) -> Result<Option<(PlayerRef, Observation)>, ApiError> {
        let Some(row) = tx.get(PROFILES, &subject)? else {
            return Ok(None);
        };
        let staff = row.value.reference;
        Ok(observe::load(tx, subject.network, staff)?.map(|found| (staff, found)))
    }
    PrivacySource {
        table: observe::TABLE,
        related: &[],
        discover: |tx, subject| {
            let Some(row) = tx.get(PROFILES, &subject)? else {
                return Ok(false);
            };
            let player = row.value.reference;
            Ok(observe::all(tx)?.iter().any(|(network, staff, found)| {
                *network == subject.network && (*staff == player || found.player == player)
            }))
        },
        export: |tx, subject, cutoff, _| {
            Ok(own(tx, subject)?
                .filter(|(_, found)| cutoff.is_none_or(|at| !forgettable(found, at)))
                .map(|(_, found)| json!(found)))
        },
        redact: |_, row| {
            Ok(json!({
                "mode": row["mode"],
                "started_at": row["started"],
                "world": row["snapshot"]["world"],
                "position": row["snapshot"]["position"],
                "game_mode": row["snapshot"]["game_mode"],
            }))
        },
        erase: |tx, subject| {
            if let Some(row) = tx.get(PROFILES, &subject)? {
                let player = row.value.reference;
                observe::erase(tx, subject.network, player)?;
                super::console::forget_target(tx, subject.network, player)?;
            }
            Ok(())
        },
        retain: |tx, subject, cutoff, _| {
            if let Some((staff, found)) = own(tx, subject)?
                && forgettable(&found, cutoff)
            {
                observe::erase(tx, subject.network, staff)?;
            }
            Ok(())
        },
    }
}

fn profiles() -> PrivacySource {
    PrivacySource {
        table: PROFILES.name,
        related: &[NAMES.name, FORMER.name, REFERENCES.name],
        discover: |tx, subject| Ok(tx.get(PROFILES, &subject)?.is_some()),
        export: |tx, subject, cutoff, _| {
            Ok(tx.get(PROFILES, &subject)?.map(|mut row| {
                if let Some(cutoff) = cutoff {
                    prune_history(&mut row.value.history, cutoff);
                }
                json!(row.value)
            }))
        },
        // Exclude lookup references and never join later owners of reused names.
        redact: |subject, row| {
            let mut export = json!({
                "player": subject.player,
                "profile": row["profile"],
                "history": row["history"],
            });
            for field in ["arrival_scenes", "former_name"] {
                if let Some(value) = row.get(field) {
                    export[field] = value.clone();
                }
            }
            Ok(export)
        },
        erase: |tx, subject| {
            if let Some(row) = tx.get(PROFILES, &subject)? {
                let name = row.value.profile.name.to_ascii_lowercase();
                let former = super::former_key(subject, &name);
                erase_index(tx, FORMER, former, subject.player)?;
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
            if let Some(mut row) = tx.get(PROFILES, &subject)?
                && prune_history(&mut row.value.history, cutoff) != 0
            {
                tx.put(PROFILES, &subject, &row.value, Some(row.version))?;
            }
            Ok(())
        },
    }
}

fn sessions() -> PrivacySource {
    PrivacySource {
        table: SESSIONS.name,
        related: &[LIVE.name, RECENT.name, VISITS.name],
        discover: |tx, subject| {
            Ok(tx.get(LIVE, &subject)?.is_some() || tx.get(SESSIONS, &subject)?.is_some())
        },
        export: |tx, subject, cutoff, _| {
            let mut sessions = super::sessions::history(tx, subject)?;
            if let Some(cutoff) = cutoff {
                prune_sessions(&mut sessions, cutoff);
            }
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
            if let Some(live) = tx.get(LIVE, &subject)? {
                super::insights::transition(
                    tx,
                    subject,
                    Some(&live.value.session),
                    None,
                    Timestamp::now(),
                )?;
            }
            tx.delete(LIVE, &subject, None)?;
            tx.delete(SESSIONS, &subject, None)?;
            super::visits::forget(tx, subject)
        },
        retain: |tx, subject, cutoff, _| {
            if let Some(mut row) = tx.get(SESSIONS, &subject)? {
                let removed = prune_sessions(&mut row.value, cutoff);
                if row.value.is_empty() {
                    tx.delete(SESSIONS, &subject, Some(row.version))?;
                } else if removed > 0 {
                    tx.put(SESSIONS, &subject, &row.value, Some(row.version))?;
                }
                if removed > 0 {
                    super::visits::refresh(tx, subject)?;
                }
            }
            Ok(())
        },
    }
}

fn links() -> PrivacySource {
    PrivacySource {
        table: LINKS.name,
        related: &[
            EXTERNAL.name,
            STAFF_LINKS.name,
            LINKED_SESSIONS.name,
            STAFF_CODES.name,
        ],
        discover: |tx, subject| {
            if tx.get(LINKS, &subject)?.is_some() || tx.get(LINKED_SESSIONS, &subject)?.is_some() {
                return Ok(true);
            }
            let mut offered = false;
            tx.visit(STAFF_CODES, |_, row| {
                offered |= row.value.offer == Some(subject);
                Ok(())
            })?;
            Ok(offered)
        },
        export: |tx, subject, _, now| {
            let grants = tx
                .get(LINKED_SESSIONS, &subject)?
                .map(|r| r.value)
                .unwrap_or_default();
            Ok(tx.get(LINKS, &subject)?.map(|row| {
                Value::Array(row.value.into_iter().map(|link| {
                    let deadlines: Vec<_> = grants.iter()
                        .filter(|g| g.generation == link.generation && g.expires_at > now)
                        .map(|g| g.expires_at)
                        .collect();
                    json!({"account": link.account, "linked_at": link.linked_at, "session_expiries": deadlines})
                }).collect())
            }))
        },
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
                            "session_expiries": link["session_expiries"],
                        })
                    })
                    .collect(),
            ))
        },
        erase: |tx, subject| {
            // An offer lives for five minutes at most and holds only the ID.
            withdraw_offer(tx, subject)?;
            tx.delete(LINKED_SESSIONS, &subject, None)?;
            if let Some(row) = tx.get(LINKS, &subject)? {
                for link in row.value {
                    super::links::remove_staff_link(tx, subject, &link)?;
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
        retain: |tx, subject, _, now| {
            if let Some(mut row) = tx.get(LINKED_SESSIONS, &subject)? {
                let before = row.value.len();
                row.value.retain(|grant| grant.expires_at > now);
                if row.value.is_empty() {
                    tx.delete(LINKED_SESSIONS, &subject, Some(row.version))?;
                } else if before != row.value.len() {
                    tx.put(LINKED_SESSIONS, &subject, &row.value, Some(row.version))?;
                }
            }
            Ok(())
        },
    }
}

// Open codes for a Discord link. The code itself is not stored.
fn discord_codes() -> PrivacySource {
    PrivacySource {
        table: DISCORD_CODES.name,
        related: &[],
        discover: |tx, subject| Ok(tx.get(DISCORD_CODES, &subject)?.is_some()),
        export: |tx, subject, _, now| {
            Ok(tx
                .get(DISCORD_CODES, &subject)?
                .filter(|row| row.value.expires_at > now)
                .map(|row| json!({ "expires_at": row.value.expires_at })))
        },
        redact: |_, data| Ok(data),
        erase: |tx, subject| {
            tx.delete(DISCORD_CODES, &subject, None)?;
            Ok(())
        },
        retain: |tx, subject, _, now| {
            if tx
                .get(DISCORD_CODES, &subject)?
                .is_some_and(|row| row.value.expires_at <= now)
            {
                tx.delete(DISCORD_CODES, &subject, None)?;
            }
            Ok(())
        },
    }
}

fn pending() -> PrivacySource {
    PrivacySource {
        table: PENDING.name,
        related: &[],
        discover: |tx, subject| Ok(tx.get(PENDING, &subject)?.is_some()),
        export: |tx, subject, _, now| {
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
        InstanceId, NetworkId, OperationId,
        players::{AccountLink, Destination, ExternalAccount, LinkId, Profile},
    };

    use super::*;
    use crate::{
        Authenticator,
        players::{GUESTS, Pending, upsert},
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
        let profiles = registry
            .sources
            .iter_mut()
            .find(|source| source.table == PROFILES.name)
            .unwrap();
        profiles.related = &[REFERENCES.name];
        assert!(registry.check_coverage(&[]).is_err());
        let mut registry = PrivacyRegistry::default();
        registry.sources.retain(|s| s.table != observe::TABLE);
        assert!(registry.check_coverage(&[]).is_err());
    }

    fn profile(name: &str) -> Profile {
        Profile {
            name: name.into(),
            skin: Some(format!("synthetic-{name}")),
        }
    }

    #[test]
    fn export_marks_a_former_name_after_history_expires() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let person = |n: u8| Subject {
            network,
            player: format!("00000000-0000-4000-8000-{n:012}").parse().unwrap(),
        };
        let now = Timestamp::now();
        let cutoff = now.checked_sub(Duration::from_secs(86_400)).unwrap();
        store.write(|tx| {
            upsert(tx, person(1), profile("Reef"), cutoff)?;
            upsert(tx, person(2), profile("reef"), cutoff)?;
            Ok(())
        })?;
        store.read(|tx| {
            let registry = PrivacyRegistry::default();
            let old = registry.export_since(tx, person(1), cutoff, now)?;
            let new = registry.export_since(tx, person(2), cutoff, now)?;
            assert_eq!(old[PROFILES.name]["history"]["names"], json!([]));
            assert_eq!(old[PROFILES.name]["former_name"], true);
            assert!(new[PROFILES.name].get("former_name").is_none());
            Ok(())
        })
    }

    #[test]
    fn first_visit_scenes_are_exported_and_erased_with_the_network_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let registry = PrivacyRegistry::default();
        let subject = Subject {
            network: NetworkId::generate(),
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let elsewhere = Subject {
            network: NetworkId::generate(),
            ..subject
        };
        let scene = atoll_types::ContentId::generate();
        let other = atoll_types::ContentId::generate();
        let now = Timestamp::now();
        store
            .write(|tx| {
                for (owner, id) in [(subject, scene), (elsewhere, other)] {
                    upsert(tx, owner, profile("First"), now)?;
                    let mut row = tx.get(PROFILES, &owner)?.unwrap();
                    row.value.arrival_scenes.insert(id);
                    tx.put(PROFILES, &owner, &row.value, Some(row.version))?;
                }
                // A rename and a history sweep must not restore a first visit.
                upsert(tx, subject, profile("Next"), now)?;
                registry.retain(tx, subject, now, now)?;
                Ok(())
            })
            .unwrap();
        store
            .read(|tx| {
                let data = registry.export_since(tx, subject, now, now)?;
                assert_eq!(data[PROFILES.name]["arrival_scenes"], json!([scene]));
                Ok(())
            })
            .unwrap();
        store
            .write(|tx| {
                registry.erase(tx, subject)?;
                assert!(tx.get(PROFILES, &subject)?.is_none());
                upsert(tx, subject, profile("Next"), now)?;
                Ok(())
            })
            .unwrap();
        store
            .read(|tx| {
                let fresh = registry.export(tx, subject, now)?;
                assert!(fresh[PROFILES.name].get("arrival_scenes").is_none());
                let kept = registry.export(tx, elsewhere, now)?;
                assert_eq!(kept[PROFILES.name]["arrival_scenes"], json!([other]));
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn erasing_an_observed_player_preserves_the_observers_restore_without_the_target() {
        use atoll_types::players::SessionEpoch;

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let subject = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let observer = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
        };
        let now = Timestamp::now();
        let epoch = SessionEpoch::generate();
        let origin = InstanceId::generate();
        let snapshot = observe::Snapshot {
            server: origin,
            world: "synthetic".into(),
            position: [1.0, 2.0, 3.0],
            rotation: [0.0, 0.0],
            game_mode: observe::GameMode::Creative,
            own_camera: true,
            visible: true,
        };
        let (staff, target) = store
            .write(|tx| {
                upsert(tx, subject, profile("First"), now)?;
                upsert(tx, observer, profile("Second"), now)?;
                let staff = tx.get(PROFILES, &observer)?.unwrap().value.reference;
                let target = tx.get(PROFILES, &subject)?.unwrap().value.reference;
                let (mut current, _) =
                    Observation::start(observe::Mode::Spectate, target, origin, epoch, origin, now);
                current.step(observe::Signal::Snapshot(snapshot.clone()), now);
                current.step(
                    observe::Signal::Ready {
                        server: origin,
                        target: epoch,
                    },
                    now,
                );
                assert!(current.applied());
                observe::save(tx, network, staff, &current)?;
                Ok((staff, target))
            })
            .unwrap();
        let registry = PrivacyRegistry::default();
        store
            .read(|tx| {
                assert!(registry.discover(tx, subject)?.contains(&observe::TABLE));
                assert!(
                    !registry
                        .export(tx, subject, now)?
                        .contains_key(observe::TABLE)
                );
                Ok(())
            })
            .unwrap();
        store
            .write(|tx| {
                registry.erase(tx, subject)?;
                registry.erase(tx, subject)?;
                Ok(())
            })
            .unwrap();
        drop(store);
        Store::open(dir.path())
            .unwrap()
            .read(|tx| {
                let current = observe::load(tx, network, staff)?.unwrap();
                assert_ne!(current.player, target);
                assert_ne!(current.target, epoch);
                assert_eq!(current.pending(), Some(observe::Effect::Restore(snapshot)));
                Ok(())
            })
            .unwrap();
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
            acts: false,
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
            staff: None,
        };
        let code = super::super::discord::Code {
            digest: [43; 32],
            expires_at: pending.expires_at,
        };
        // Finished at once: it has no snapshot to go back to.
        let (mut observation, _) = Observation::start(
            observe::Mode::Spectate,
            PlayerRef::generate(),
            InstanceId::generate(),
            live.session().epoch,
            InstanceId::generate(),
            now,
        );
        observation.step(observe::Signal::Stop, now);
        assert!(observation.closed());
        let invited = |name: &str| {
            let row = json!({"id": OperationId::generate(), "name": name, "invited_at": now});
            serde_json::from_value::<super::super::door::Invitation>(row).unwrap()
        };
        let reference = store
            .write(|tx| {
                for (person, name) in [(subject, "Next"), (other, "First")] {
                    let key = (person.network, person.player);
                    tx.put(GUESTS, &key, &invited(name), Some(0))?;
                }
                upsert(tx, other, profile("First"), now)?;
                upsert(tx, elsewhere, profile("Next"), now)?;
                tx.put(LINKS, &subject, &vec![link.clone()], Some(0))?;
                tx.put(EXTERNAL, &external_key, &subject.player, Some(0))?;
                tx.put(PENDING, &subject, &pending, Some(0))?;
                tx.put(DISCORD_CODES, &subject, &code, Some(0))?;
                let reference = tx.get(PROFILES, &subject)?.unwrap().value.reference;
                observe::save(tx, subject.network, reference, &observation)?;
                Ok(reference)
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
                let filtered = registry.export_since(tx, subject, cutoff, pending.expires_at)?;
                assert_eq!(filtered[SESSIONS.name].as_array().unwrap().len(), 1);
                assert!(!json!(filtered).to_string().contains("First"));
                assert!(!filtered.contains_key(PENDING.name));
                assert_eq!(preview(tx, cutoff, pending.expires_at)?, 6);
                assert_eq!(data[observe::TABLE]["mode"], "spectate");
                assert_eq!(data[LINKS.name][0]["account"]["subject"], "verified");
                assert_eq!(
                    data[PENDING.name],
                    json!({
                        "provider": "second", "expires_at": pending.expires_at,
                    })
                );
                assert_eq!(
                    data[DISCORD_CODES.name],
                    json!({ "expires_at": code.expires_at })
                );
                let encoded = json!(data).to_string();
                for hidden in [
                    other.player.to_string(),
                    reference.to_string(),
                    link.generation.to_string(),
                    live.session().epoch.to_string(),
                    pending.account.subject.clone(),
                    observation.player.to_string(),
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
                assert_eq!(retain(tx, cutoff, pending.expires_at)?, 6);
                assert!(observe::load(tx, subject.network, reference)?.is_none());
                assert_eq!(preview(tx, cutoff, pending.expires_at)?, 0);
                let profile = tx.get(PROFILES, &subject)?.unwrap().value;
                assert_eq!(profile.history.names.len(), 1);
                assert_eq!(profile.history.names[0].value, "Next");
                assert_eq!(profile.history.skins.len(), 1);
                assert!(profile.history.skins[0].valid_until.is_none());
                assert!(tx.get(SESSIONS, &subject)?.is_none());
                assert!(tx.get(LIVE, &subject)?.unwrap().value.session == *live.session());
                assert!(tx.get(LINKS, &subject)?.unwrap().value == [link]);
                assert_eq!(
                    tx.get(EXTERNAL, &external_key)?.unwrap().value,
                    subject.player
                );
                assert!(tx.get(PENDING, &subject)?.is_none());
                assert!(tx.get(DISCORD_CODES, &subject)?.is_none());
                // Exercise erasure with a pending confirmation and a code.
                tx.put(PENDING, &subject, &pending, Some(0))?;
                tx.put(DISCORD_CODES, &subject, &code, Some(0))?;
                observe::save(tx, subject.network, reference, &observation)?;
                registry.erase(tx, subject)?;
                registry.erase(tx, subject)?;
                Ok(())
            })
            .unwrap();

        store
            .read(|tx| {
                assert!(registry.discover(tx, subject)?.is_empty());
                assert!(registry.export(tx, subject, now)?.is_empty());
                assert!(observe::load(tx, subject.network, reference)?.is_none());
                assert!(tx.get(REFERENCES, &(subject.network, reference))?.is_none());
                assert!(tx.get(NAMES, &(subject.network, "next".into()))?.is_none());
                assert!(tx.get(EXTERNAL, &external_key)?.is_none());
                assert!(tx.get(GUESTS, &(other.network, other.player))?.is_some());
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
