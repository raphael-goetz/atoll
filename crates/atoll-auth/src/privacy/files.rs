//! Private content-addressed staging. Publication pins bytes before taking the
//! store writer. Collection uses its own barrier and a read snapshot.

use std::{
    collections::{BTreeMap, HashSet},
    io::{Cursor, Write},
    time::Duration,
};

use atoll_control::server_privacy::{Binding, Survey};
use atoll_ops::{
    Context, PrincipalKind,
    jobs::{self, JobId, Step},
    privacy::{Download, Locale, Reason, Request},
};
use atoll_store::{
    BlobId, BlobStore, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx,
    backup::{Erasure, REPLAY},
};
use atoll_types::{ApiError, Timestamp, TokenId, players::PlayerRef};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zip::{ZipWriter, write::SimpleFileOptions};

use super::{Retention, Source, Target, retention, target, unavailable, world};
use crate::{conflict, forbidden};

const FILES: Table<JobId, Files> = Table::new("privacy.files", 1);
pub(super) const BACKUPS: Table<JobId, Erasure> = Table::new("privacy.backup_expiry", 1);
pub(super) const TABLES: &[&str] = &[
    FILES.name,
    BACKUPS.name,
    REPLAY.name,
    super::replay::CLEANUP.name,
];

#[derive(Serialize, Deserialize)]
struct Files {
    reference: PlayerRef,
    binding: BlobId,
    requester: String,
    scope: String,
    kind: PrincipalKind,
    reason: Option<Reason>,
    link: Option<TokenId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installation: Option<Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    survey: Option<Survey>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pages: Vec<BlobId>,
    sections: BTreeMap<String, Option<BlobId>>,
    archive: Option<BlobId>,
    published: Option<Timestamp>,
    expires: Option<Timestamp>,
}

impl Files {
    fn owner(&self, ctx: &Context) -> bool {
        let p = &ctx.principal;
        self.requester == p.id
            && self.scope == p.scope
            && self.kind == p.kind()
            && (self.kind == PrincipalKind::Staff || self.link == p.credential())
    }

    fn deadline(&self, hours: u32) -> Option<Timestamp> {
        let latest = self
            .published?
            .checked_add(Duration::from_secs(u64::from(hours) * 3600))?;
        Some(latest.min(self.expires?))
    }

    fn matches(&self, who: Target) -> Result<bool, ApiError> {
        if self.reference == who.reference {
            return Ok(true);
        }
        let Some(account) = who.account else {
            return Ok(false);
        };
        // A staff request can contain data from a former account link. Test
        // the original reference even if the account now has a different one.
        Ok(account.to_string() == self.requester
            || self.binding == binding(self.reference, Some(account))?)
    }
}

fn binding(
    reference: PlayerRef,
    account: Option<atoll_types::AccountId>,
) -> Result<BlobId, ApiError> {
    Ok(BlobId::digest(
        &serde_json::to_vec(&(reference, account)).map_err(|_| unavailable())?,
    ))
}

fn blobs(store: &Store) -> Result<BlobStore, ApiError> {
    store.blobs().private_exports().map_err(|_| unavailable())
}

/// A lost worker can have committed a section, including an empty one,
/// without advancing the job cursor. Recheck its owner before resuming.
pub(super) fn staged(
    tx: &impl ReadTransaction,
    ctx: &Context,
    who: Target,
    job: JobId,
    name: &str,
) -> Result<bool, ApiError> {
    let Some(row) = tx.get(FILES, &job)? else {
        return Ok(false);
    };
    let files = row.value;
    if !files.owner(ctx)
        || files.binding != binding(who.reference, who.account)?
        || files.published.is_some()
    {
        return Err(forbidden());
    }
    Ok(files.sections.contains_key(name))
}

pub(super) struct Section {
    pub name: &'static str,
    pub section: Option<Value>,
    pub installation: Option<Binding>,
    pub before: Option<Survey>,
    pub after: Option<Survey>,
}

pub(super) fn resume(tx: &impl ReadTransaction, job: JobId) -> Result<Option<Survey>, ApiError> {
    Ok(tx.get(FILES, &job)?.and_then(|row| row.value.survey))
}

pub(super) fn stage(
    store: &Store,
    ctx: &Context,
    input: &Request,
    who: Target,
    job: JobId,
    projection: Section,
) -> Result<(), ApiError> {
    let Section {
        name,
        section,
        installation,
        before,
        after,
    } = projection;
    let bytes = section
        .as_ref()
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|_| unavailable())?;
    let owner = &ctx.principal;
    let binding = binding(who.reference, who.account)?;
    let mounts = installation
        .map(|_| world::prepare(store, who.subject.network))
        .transpose()?;
    let commit = |hash| {
        store.write(|tx| {
            let current = target(tx, ctx, input, false)?;
            if current.reference != who.reference
                || current.account != who.account
                || !jobs::active(tx, job, Timestamp::now())?
            {
                return Err(forbidden().into());
            }
            if let Some(expected) = installation
                && mounts
                    .as_ref()
                    .ok_or_else(unavailable)?
                    .checked(tx, who.subject.network)?
                    != expected
            {
                return Err(conflict("Mounted nodes changed during export").into());
            }
            let mut files = tx
                .get(FILES, &job)?
                .map(|r| r.value)
                .unwrap_or_else(|| Files {
                    reference: who.reference,
                    binding,
                    requester: owner.id.clone(),
                    scope: owner.scope.clone(),
                    kind: owner.kind(),
                    reason: input.reason,
                    link: if owner.kind() == PrincipalKind::Local {
                        owner.credential()
                    } else {
                        None
                    },
                    installation: None,
                    survey: None,
                    pages: Vec::new(),
                    sections: BTreeMap::new(),
                    archive: None,
                    published: None,
                    expires: None,
                });
            if !files.owner(ctx) || files.binding != binding || files.published.is_some() {
                return Err(forbidden().into());
            }
            // A crash between staging and the fenced cursor update can replay
            // this call. Never replace a section that already committed.
            if !files.sections.contains_key(name) {
                if installation.is_some() {
                    if files.survey != before
                        || (files.installation.is_some() && files.installation != installation)
                    {
                        return Err(conflict("World export progress changed").into());
                    }
                    files.installation = installation;
                    files.survey = after;
                }
                if after.is_some() {
                    files.pages.extend(hash);
                } else {
                    files.sections.insert(name.to_owned(), hash);
                }
                tx.put(FILES, &job, &files, None)?;
            }
            Ok(())
        })
    };
    match bytes {
        Some(data) => blobs(store)?
            .put_and_pin(&data, |id| commit(Some(id)))
            .map_err(|_| unavailable())?,
        None => commit(None),
    }
    .map_err(Into::into)
}

fn archive(files: &Files, blobs: BlobStore, locale: Locale) -> Result<Vec<u8>, ApiError> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::DEFAULT;
    let (language, guide) = match locale {
        Locale::En => (
            "en",
            "Your data is in data.json, grouped by source. Times are UTC. Expired records, credentials and other people's private details are omitted. Keep this archive private.",
        ),
        Locale::De => (
            "de",
            "Deine Daten stehen nach Quelle sortiert in data.json. Alle Zeiten sind in UTC. Abgelaufene Einträge, Zugangsdaten und private Angaben anderer Personen fehlen. Bewahre dieses Archiv sicher auf.",
        ),
    };
    zip.start_file("README.txt", options)
        .map_err(|_| unavailable())?;
    zip.write_all(guide.as_bytes()).map_err(|_| unavailable())?;
    zip.start_file("data.json", options)
        .map_err(|_| unavailable())?;
    write!(zip, r#"{{"locale":"{language}","sections":{{"#).map_err(|_| unavailable())?;
    let mut separator = "";
    for (name, id) in &files.sections {
        if name == world::NAME && !files.pages.is_empty() {
            write!(zip, r#"{separator}"world":["#).map_err(|_| unavailable())?;
            let mut comma = "";
            for page in files.pages.iter().chain(id) {
                let bytes = blobs.get(*page).map_err(|_| unavailable())?;
                let rows = bytes
                    .strip_prefix(b"[")
                    .and_then(|s| s.strip_suffix(b"]"))
                    .ok_or_else(unavailable)?;
                if !rows.is_empty() {
                    zip.write_all(comma.as_bytes()).map_err(|_| unavailable())?;
                    zip.write_all(rows).map_err(|_| unavailable())?;
                    comma = ",";
                }
            }
            zip.write_all(b"]").map_err(|_| unavailable())?;
            separator = ",";
            continue;
        }
        if let Some(id) = id {
            // Section names are restricted to ASCII letters and underscores.
            write!(zip, r#"{separator}"{name}":"#).map_err(|_| unavailable())?;
            let data = blobs.get(*id).map_err(|_| unavailable())?;
            zip.write_all(&data).map_err(|_| unavailable())?;
            separator = ",";
        }
    }
    zip.write_all(b"}}").map_err(|_| unavailable())?;
    Ok(zip.finish().map_err(|_| unavailable())?.into_inner())
}

pub(super) fn assemble(
    store: &Store,
    job: JobId,
    locale: Locale,
    sources: &[Source],
) -> Result<Step, ApiError> {
    let row = store
        .read(|tx| tx.get(FILES, &job))?
        .ok_or_else(unavailable)?;
    if row.value.survey.is_some()
        || row.value.sections.len() != sources.len()
        || sources
            .iter()
            .any(|source| !row.value.sections.contains_key(source.name))
    {
        return Err(conflict("Export inventory changed"));
    }
    if let Some(id) = row.value.archive {
        return Ok(Step::Ready(json!(id)));
    }
    let bytes = archive(&row.value, blobs(store)?, locale)?;
    let hash = blobs(store)?
        .put_and_pin(&bytes, |hash| {
            store.write(|tx| {
                let mut files = row.value;
                files.archive = Some(hash);
                tx.put(FILES, &job, &files, Some(row.version))?;
                Ok(hash)
            })
        })
        .map_err(|_| unavailable())??;
    Ok(Step::Ready(json!(hash)))
}

pub(super) fn publish(
    store: &Store,
    ctx: &Context,
    tx: &mut WriteTx,
    who: Target,
    job: JobId,
    ready: Value,
    limits: &Retention,
) -> Result<(), ApiError> {
    let mut row = tx.get(FILES, &job)?.ok_or_else(unavailable)?;
    if !row.value.owner(ctx) || row.value.binding != binding(who.reference, who.account)? {
        return Err(forbidden());
    }
    if row.value.sections.contains_key(world::NAME)
        && row.value.installation.take()
            != Some(
                limits
                    .mounts
                    .as_ref()
                    .ok_or_else(unavailable)?
                    .checked(tx, who.subject.network)
                    .map_err(|_| unavailable())?,
            )
    {
        return Err(conflict("Mounted nodes changed during export"));
    }
    let id = row.value.archive.ok_or_else(unavailable)?;
    if ready != json!(id) || row.value.published.is_some() {
        return Err(unavailable());
    }
    // FILES already roots this archive. Never reacquire a publication pin
    // while holding the writer that another pinned publisher may need.
    blobs(store)?
        .verify_referenced(id)
        .map_err(|_| unavailable())?;
    row.value.sections.clear();
    row.value.pages.clear();
    row.value.published = Some(limits.now);
    let lifetime = Duration::from_secs(u64::from(limits.policy.export_hours) * 3600);
    row.value.expires = Some(limits.now.checked_add(lifetime).ok_or_else(unavailable)?);
    tx.put(FILES, &job, &row.value, Some(row.version))?;
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Delivery {
    archive: BlobId,
    binding: BlobId,
    deadline: Timestamp,
}

fn delivery(
    tx: &impl ReadTransaction,
    ctx: &Context,
    job: JobId,
    now: Timestamp,
) -> Result<Delivery, ApiError> {
    let file = tx
        .get(FILES, &job)?
        .filter(|r| r.value.owner(ctx))
        .ok_or_else(forbidden)?
        .value;
    let deadline = file
        .deadline(retention::policy(tx)?.1.export_hours)
        .filter(|end| now < *end)
        .ok_or_else(forbidden)?;
    let request = Request {
        reference: Some(file.reference),
        locale: Locale::En,
        reason: file.reason,
    };
    let current = target(tx, ctx, &request, false).map_err(|_| forbidden())?;
    if binding(current.reference, current.account)? != file.binding {
        return Err(forbidden());
    }
    Ok(Delivery {
        archive: file.archive.ok_or_else(forbidden)?,
        binding: file.binding,
        deadline,
    })
}

pub(super) fn download(
    store: &Store,
    ctx: &Context,
    job: JobId,
    now: Timestamp,
) -> Result<Download, ApiError> {
    let selected = store.read(|tx| Ok(delivery(tx, ctx, job, now)?))?;
    let data = blobs(store)?
        .get(selected.archive)
        .map_err(|_| unavailable())?;
    Ok(Download {
        archive_base64: STANDARD.encode(data),
        expires_at: selected.deadline,
        // The slow file read is outside the writer. Compare the exact archive,
        // live account link and access window again just before release.
        recheck: std::sync::Arc::new(move |ctx, tx| {
            if delivery(tx, ctx, job, Timestamp::now())? != selected {
                return Err(forbidden());
            }
            Ok(())
        }),
    })
}

pub(super) fn collect(store: &Store) -> Result<(), ApiError> {
    blobs(store)?.collect_snapshot(|| {
        store.read(|tx| {
            let mut live = HashSet::new();
            tx.visit(FILES, |_, row| {
                live.extend(row.value.archive);
                live.extend(row.value.pages);
                live.extend(row.value.sections.into_values().flatten());
                Ok(())
            })?;
            Ok(live)
        })
    })?;
    Ok(())
}

// Persist reductions as upper bounds. Raising the policy later must never
// revive an expired link in the interval before the next physical sweep.
pub(super) fn restrict_lifetime(tx: &mut WriteTx, hours: u32) -> Result<(), ApiError> {
    for (job, mut row) in tx.scan(FILES)? {
        if let Some(deadline) = row.value.deadline(hours)
            && row.value.expires != Some(deadline)
        {
            row.value.expires = Some(deadline);
            tx.put(FILES, &job, &row.value, Some(row.version))?;
        }
    }
    Ok(())
}

pub(super) fn backup_subject(reference: PlayerRef) -> BlobId {
    BlobId::digest(reference.to_string().as_bytes())
}

pub(super) fn schedule_backup_expiry(
    tx: &mut WriteTx,
    job: JobId,
    entry: &Erasure,
) -> Result<(), ApiError> {
    tx.put(BACKUPS, &job, entry, Some(0))?;
    tx.append(
        "privacy.backup.expire",
        (job, entry.erased_at, entry.expire_at),
    )?;
    Ok(())
}

fn expired(
    tx: &impl ReadTransaction,
    limits: &Retention,
) -> Result<(Vec<JobId>, Vec<JobId>), ApiError> {
    let mut files = Vec::new();
    for (job, row) in tx.scan(FILES)? {
        let expired = match row.value.deadline(limits.policy.export_hours) {
            Some(end) => limits.now >= end,
            None => !jobs::active(tx, job, limits.now)?,
        };
        if expired {
            files.push(job);
        }
    }
    let mut due = Vec::new();
    tx.visit(BACKUPS, |job, row| {
        if row.value.expire_at <= limits.now {
            due.push((job, row.value.erased_at));
        }
        Ok(())
    })?;
    let mut backups = Vec::new();
    for (job, erased_at) in due {
        // Never forget a deadline while older generations are still there,
        // such as in a repository that cannot be reached.
        if tx.get(atoll_ops::privacy::WORLD_ERASURES, &job)?.is_none()
            && atoll_ops::backups::erasure_settled(tx, &job.to_string(), erased_at)?
        {
            backups.push(job);
        }
    }
    Ok((files, backups))
}

pub(super) fn source() -> Source {
    Source {
        name: "exports",
        tables: TABLES,
        discover: |tx, who| {
            for (_, row) in tx.scan(FILES)? {
                if row.value.matches(who)? {
                    return Ok(true);
                }
            }
            let subject = backup_subject(who.reference);
            Ok(tx
                .scan(BACKUPS)?
                .iter()
                .any(|(_, row)| row.value.subject == Some(subject)))
        },
        export: |tx, who, limits| {
            let mut rows = Vec::new();
            for (_, row) in tx.scan(FILES)? {
                let file = row.value;
                if file.reference == who.reference
                    && let Some(end) = file.deadline(limits.policy.export_hours)
                    && end > limits.now
                {
                    rows.push(json!({"created_at":file.published,"expires_at":end}));
                }
            }
            let subject = backup_subject(who.reference);
            tx.visit(BACKUPS, |_, row| {
                let entry = row.value;
                if entry.subject == Some(subject) && entry.expire_at > limits.now {
                    rows.push(
                        json!({"erased_at":entry.erased_at,"backup_expires_at":entry.expire_at}),
                    );
                }
                Ok(())
            })?;
            Ok((!rows.is_empty()).then_some(Value::Array(rows)))
        },
        redact: |_, rows| {
            super::handlers::project_rows(
                rows,
                &["created_at", "expires_at", "erased_at", "backup_expires_at"],
            )
        },
        erase: |tx, who, _, _| {
            for (id, row) in tx.scan(FILES)? {
                if row.value.matches(who)? {
                    tx.delete(FILES, &id, Some(row.version))?;
                }
            }
            Ok(())
        },
        preview: |tx, limits| {
            let (files, backups) = expired(tx, limits)?;
            Ok(files.len() + backups.len())
        },
        retain: |tx, limits| {
            let (files, backups) = expired(tx, limits)?;
            for id in &files {
                tx.delete(FILES, id, None)?;
            }
            for id in &backups {
                tx.delete(BACKUPS, id, None)?;
            }
            Ok(files.len() + backups.len())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Authenticator, Scope, players::Subject};
    use atoll_types::{
        InstanceId, NetworkId, OperationId,
        players::{Destination, Profile},
    };

    #[test]
    fn a_returning_player_can_check_only_their_own_unexpired_backup_deadline()
    -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let who = Target {
            subject: Subject {
                network: NetworkId::generate(),
                player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            },
            reference: PlayerRef::generate(),
            account: None,
        };
        let now = Timestamp::now();
        let end = store.write(|tx| {
            let job = JobId::generate();
            let limits = Retention::load(tx, now)?;
            let entry = Erasure {
                erased_at: now,
                expire_at: now
                    .checked_add(retention::days(limits.policy.backups))
                    .unwrap(),
                subject: Some(backup_subject(who.reference)),
                repository: None,
                generations: None,
                replay: None,
            };
            schedule_backup_expiry(tx, job, &entry)?;
            // A second erasure must leave the first deadline in force.
            (source().erase)(tx, who, &limits, JobId::generate())?;
            Ok(tx.get(BACKUPS, &job)?.unwrap().value.expire_at)
        })?;
        store.read(|tx| {
            let other = Target {
                reference: PlayerRef::generate(),
                ..who
            };
            assert!((source().discover)(tx, who)?);
            assert!(!(source().discover)(tx, other)?);
            let limits = Retention::load(tx, now)?;
            assert!((source().export)(tx, other, &limits)?.is_none());
            let rows = (source().export)(tx, who, &limits)?.unwrap();
            assert_eq!(
                (source().redact)(who, rows)?,
                json!([{"erased_at":now, "backup_expires_at":end}])
            );
            assert!((source().export)(tx, who, &Retention::load(tx, end)?)?.is_none());
            Ok(())
        })
    }

    #[test]
    fn account_erasure_covers_staff_exports_for_a_previous_link() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let account = atoll_types::AccountId::generate();
        let who = Target {
            subject: Subject {
                network: NetworkId::generate(),
                player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            },
            reference: PlayerRef::generate(),
            account: Some(account),
        };
        let previous = PlayerRef::generate();
        let job = JobId::generate();
        let file = Files {
            reference: previous,
            binding: binding(previous, Some(account)).unwrap(),
            requester: atoll_types::AccountId::generate().to_string(),
            scope: format!("network:{}", who.subject.network),
            kind: PrincipalKind::Staff,
            reason: Some(Reason::SubjectRequest),
            link: None,
            installation: None,
            survey: None,
            pages: Vec::new(),
            sections: BTreeMap::new(),
            archive: None,
            published: None,
            expires: None,
        };
        assert!(
            !file
                .matches(Target {
                    account: Some(atoll_types::AccountId::generate()),
                    ..who
                })
                .unwrap()
        );
        store
            .write(|tx| {
                tx.put(FILES, &job, &file, Some(0))?;
                Ok(())
            })
            .unwrap();
        assert!(store.read(|tx| Ok((source().discover)(tx, who)?)).unwrap());
        store
            .write(|tx| {
                let limits = Retention::current(tx)?;
                (source().erase)(tx, who, &limits, JobId::generate())?;
                assert!(tx.get(FILES, &job)?.is_none());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn inaccessible_private_storage_defers_collection_without_stopping_jobs()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let private = blobs(&store)?;
        let orphan = private.put(b"unfinished")?;
        let root = dir.path().join("blobs/private-exports");
        let offline = dir.path().join("offline");
        std::fs::rename(&root, &offline)?;
        std::fs::write(&root, [])?;
        let now = Timestamp::now();
        let registry = crate::privacy::Registry::default();
        registry.maintain(&store, now)?;
        std::fs::remove_file(&root)?;
        std::fs::rename(&offline, &root)?;
        private.verify(orphan)?;
        registry.maintain(&store, now.checked_add(Duration::from_secs(60)).unwrap())?;
        assert!(private.get(orphan).is_err());
        Ok(())
    }

    #[test]
    fn interrupted_collection_reclaims_only_abandoned_private_data()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let private = blobs(&store)?;
        let staged = private.put(b"abandoned section")?;
        let orphan = private.put(b"archive before reference commit")?;
        let active = private.put(b"live archive")?;
        let public = store.blobs().put(b"published artifact")?;
        let partial = dir
            .path()
            .join("blobs/private-exports/.partial-interrupted");
        std::fs::write(&partial, b"unfinished")?;
        let reference = PlayerRef::generate();
        let now = Timestamp::now();
        let abandoned = JobId::generate();
        let ready = JobId::generate();
        let mut file = Files {
            reference,
            binding: binding(reference, None)?,
            requester: atoll_types::AccountId::generate().to_string(),
            scope: format!("network:{}", NetworkId::generate()),
            kind: PrincipalKind::Staff,
            reason: Some(Reason::SubjectRequest),
            link: None,
            installation: None,
            survey: None,
            pages: Vec::new(),
            sections: BTreeMap::from([("players".into(), Some(staged))]),
            archive: None,
            published: None,
            expires: None,
        };
        store.write(|tx| {
            tx.put(FILES, &abandoned, &file, Some(0))?;
            file.sections.clear();
            file.published = Some(now);
            file.expires = now.checked_add(retention::days(1));
            file.archive = Some(active);
            tx.put(FILES, &ready, &file, Some(0))?;
            Ok(())
        })?;
        store.write(|tx| {
            let limits = Retention::load(tx, now)?;
            assert_eq!((source().retain)(tx, &limits)?, 1);
            assert!(tx.get(FILES, &abandoned)?.is_none());
            assert!(tx.get(FILES, &ready)?.is_some());
            Ok(())
        })?;
        // Simulate process loss after removing references but before GC.
        private.verify(staged)?;
        drop(private);
        drop(store);
        let store = Store::open(dir.path())?;
        collect(&store)?;
        collect(&store)?;
        let private = blobs(&store)?;
        assert!(!partial.exists());
        assert!(private.get(staged).is_err());
        assert!(private.get(orphan).is_err());
        private.verify(active)?;
        store.blobs().verify(public)?;
        assert!(store.blobs().get(active).is_err());
        Ok(())
    }

    #[test]
    fn a_backup_deadline_is_kept_until_the_older_generations_are_gone() {
        // Owned by the backup scheduler.
        const CONFIG: Table<(), Value> = Table::new("backup.config", 1);
        const STATUS: Table<(), Value> = Table::new("backup.status", 1);
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let now = Timestamp::now();
        let ago = |days: u32| now.checked_sub(retention::days(days)).unwrap();
        let job = JobId::generate();
        let later = JobId::generate();
        let row = Erasure {
            subject: None,
            replay: None,
            repository: None,
            generations: None,
            erased_at: ago(31),
            expire_at: ago(1),
        };
        let config = json!({"repository": "/unreachable", "recipient": "fixture"});
        store
            .write(|tx| {
                tx.put(BACKUPS, &job, &row, Some(0))?;
                // This decision has the same timestamp but a later revision.
                tx.put(BACKUPS, &later, &row, Some(0))?;
                tx.put(CONFIG, &(), &config, Some(0))?;
                Ok(())
            })
            .unwrap();
        let sweep = || {
            store
                .write(|tx| {
                    let limits = Retention::load(tx, now)?;
                    let removed = (source().retain)(tx, &limits)?;
                    Ok((removed, tx.get(BACKUPS, &job)?.is_some()))
                })
                .unwrap()
        };
        // The deadline has passed, but no retention run has reported success.
        assert_eq!(sweep(), (0, true));
        for (revision, expected) in [(0, (0, true)), (1, (1, false))] {
            let status = json!({
                "requested": false,
                "prune_requested": false,
                "expired_revision": revision,
            });
            store
                .write(|tx| tx.put(STATUS, &(), &status, None).map(drop))
                .unwrap();
            assert_eq!(sweep(), expected);
        }
        assert!(store.read(|tx| tx.get(BACKUPS, &later)).unwrap().is_some());
    }

    #[test]
    fn shorter_download_deadline_is_enforced_before_collection_and_cannot_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("operator", "Operator", &password).unwrap();
        let login = auth.login("operator", &password, "fixture").unwrap();
        let network = NetworkId::generate();
        let ctx = auth.context(
            auth.authenticate(
                &login.token,
                PrincipalKind::Staff,
                Some(Scope::Network(network)),
            )
            .unwrap(),
        );
        let subject = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let session = auth
            .player_login(
                subject,
                Profile {
                    name: "Synthetic".into(),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "lobby".into(),
                },
            )
            .unwrap();
        let reference = auth
            .player_context(&session)
            .unwrap()
            .principal
            .id
            .parse()
            .unwrap();
        let now = Timestamp::now();
        let job = JobId::generate();
        let private = blobs(&store).unwrap();
        let id = private.put(b"private").unwrap();
        let file = Files {
            reference,
            binding: binding(reference, None).unwrap(),
            requester: ctx.principal.id.clone(),
            scope: ctx.principal.scope.clone(),
            kind: PrincipalKind::Staff,
            reason: Some(Reason::SubjectRequest),
            link: None,
            installation: None,
            survey: None,
            pages: Vec::new(),
            sections: BTreeMap::new(),
            archive: Some(id),
            published: Some(now),
            expires: now.checked_add(retention::days(1)),
        };
        store
            .write(|tx| {
                tx.put(FILES, &job, &file, Some(0))?;
                Ok(())
            })
            .unwrap();
        let selected = download(&store, &ctx, job, now).unwrap();
        store
            .write(|tx| {
                (selected.recheck)(&ctx, &atoll_store::View::Writer(tx))?;
                restrict_lifetime(tx, 1)?;
                restrict_lifetime(tx, 24)?;
                // A request already encoding the ZIP must not release the old
                // access window after a concurrent policy change.
                assert!((selected.recheck)(&ctx, &atoll_store::View::Writer(tx)).is_err());
                Ok(())
            })
            .unwrap();
        let deadline = now.checked_add(Duration::from_secs(3600)).unwrap();
        assert_eq!(
            download(&store, &ctx, job, now).unwrap().expires_at,
            deadline
        );
        assert!(download(&store, &ctx, job, deadline).is_err());
        let current = download(&store, &ctx, job, now).unwrap();
        store
            .write(|tx| {
                (current.recheck)(&ctx, &atoll_store::View::Writer(tx))?;
                let mut row = tx.get(FILES, &job)?.unwrap();
                row.value.expires = Some(now);
                tx.put(FILES, &job, &row.value, Some(row.version))?;
                assert!((current.recheck)(&ctx, &atoll_store::View::Writer(tx)).is_err());
                Ok(())
            })
            .unwrap();
        private.verify(id).unwrap();
        crate::registry()
            .unwrap()
            .run_maintenance(&store, deadline)
            .unwrap();
        assert!(private.get(id).is_err());
    }
}
