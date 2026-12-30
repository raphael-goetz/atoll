//! Installation privacy inventory. Declare each persistent table independently
//! from the handler that owns it. [crate::register_with_privacy] refuses an
//! incomplete or ambiguous inventory before installing any operation.
//!
//! Use [Retention::protect] in the same transaction as a preservation decision.
//! Owners check [Retention::disposition] in erasure, preview and enforcement,
//! including for indexes and derived data. See `docs/architecture/privacy.md`.

mod admission;
mod appeals;
mod assets;
mod cases;
mod chat;
mod console;
mod edits;
mod files;
mod handlers;
mod integrations;
#[cfg(test)]
mod inventory;
mod maps;
mod parts;
mod replay;
mod results;
mod retention;
mod sanctions;
mod support;
mod uploads;
mod webhooks;
mod world;

use atoll_control::server_privacy::Mounts;
use std::collections::BTreeSet;
use std::sync::Arc;

use atoll_ops::{
    Context, Preview, PrincipalKind, RegistrationError,
    jobs::{JobId, JobRef, Step},
    privacy::{self, Change, Download, Inspect, Report, Request},
};
use atoll_store::{ReadTransaction, Snapshot, Storage, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, Timestamp, players::PlayerRef};
use serde_json::{Value, json};

use crate::{Service, accounts, agent, audit, forbidden, global_staff, players, preview, roles};

pub use retention::{Disposition, Retention, restore_review_until};
pub(crate) use retention::{audit_cutoff, history_cutoff};

/// Verified identity. Only a confirmed installation link can supply an account.
#[derive(Clone, Copy)]
pub struct Target {
    /// Network and authenticated game identity.
    pub subject: players::Subject,
    /// Opaque reference valid only in this network.
    pub reference: PlayerRef,
    /// Installation account, if independently verified.
    pub account: Option<AccountId>,
}

/// All callbacks are mandatory. Discovery and export run on the same snapshot.
/// Release only the redaction callback's projection to the private archive.
pub struct Source {
    /// Stable archive section and review queue name.
    pub name: &'static str,
    /// Primary data, secondary indexes and derived records owned here.
    pub tables: &'static [&'static str],
    /// Find a subject, including expired and protected records.
    pub discover: fn(&Snapshot, Target) -> Result<bool, ApiError>,
    /// Select eligible records only. Never return credentials.
    pub export: fn(&Snapshot, Target, &Retention) -> Result<Option<Value>, ApiError>,
    /// Strip third parties and protected fields before staging.
    pub redact: fn(Target, Value) -> Result<Value, ApiError>,
    /// Purge eligible rows and their indexes or record a preservation exception.
    pub erase: fn(&mut WriteTx, Target, &Retention, JobId) -> Result<(), ApiError>,
    /// Count records that enforcement would purge.
    pub preview: fn(&Snapshot, &Retention) -> Result<usize, ApiError>,
    /// Enforce this owner's retention policy and return the affected count.
    pub retain: fn(&mut WriteTx, &Retention) -> Result<usize, ApiError>,
}

/// Startup builder. The order of registered owners is pinned in each plan.
pub struct Registry {
    known: BTreeSet<&'static str>,
    sources: Vec<Source>,
}

impl Default for Registry {
    fn default() -> Self {
        let known = [
            players::PLAYER_TABLES,
            accounts::privacy::TABLES,
            agent::privacy::TABLES,
            &[audit::ROWS.name],
            atoll_moderation::privacy::TABLES.as_slice(),
            atoll_moderation::cases::privacy::TABLES,
            atoll_moderation::appeals::privacy::TABLES,
            atoll_moderation::support::privacy::TABLES,
            atoll_chat::privacy::TABLES,
            atoll_social::privacy::TABLES,
            atoll_control::privacy::TABLES,
            atoll_control::admission_privacy::TABLES,
            atoll_control::console_privacy::TABLES,
            atoll_control::settlement::clock::TABLES,
            atoll_control::settlement::ledger::privacy::TABLES,
            atoll_control::settlement::receipts::TABLES,
            atoll_control::settlement::records::TABLES,
            atoll_kraken::privacy::TABLES,
            atoll_ops::assist::TABLES,
            atoll_ops::assets::privacy::TABLES,
            privacy::webhooks::TABLES,
            privacy::maps::TABLES,
            atoll_ops::uploads::privacy::TABLES,
            privacy::DERIVED_TABLES,
            files::TABLES,
            world::TABLES,
            atoll_store::edits::TABLES,
            atoll_store::insights::TABLES,
        ]
        .into_iter()
        .flatten()
        .copied()
        .collect();
        Self {
            known,
            sources: handlers::builtins(),
        }
    }
}

impl Registry {
    /// Include the independent table inventory of a data owner.
    pub fn require(&mut self, tables: &'static [&'static str]) {
        self.known.extend(tables);
    }

    /// Register a complete handler set. Duplicate sections or table owners
    /// and undeclared tables fail [Self::check] at installation.
    pub fn register(&mut self, source: Source) {
        self.sources.push(source);
    }

    /// Verify both directions of coverage, including player secondary indexes.
    pub fn check(&self) -> Result<(), RegistrationError> {
        let error = RegistrationError::PrivacyCoverage;
        let mut names = BTreeSet::new();
        let mut tables = BTreeSet::new();
        // One monotonically increasing progress checkpoint per handler.
        if self.sources.len() > 99
            || players::privacy::PrivacyRegistry::default()
                .check_coverage(&[])
                .is_err()
        {
            return Err(error);
        }
        for source in &self.sources {
            if source.name.is_empty()
                || !names.insert(source.name)
                || !source
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c == b'_')
                || source.tables.is_empty()
                || source
                    .tables
                    .iter()
                    .any(|&name| name.is_empty() || !tables.insert(name))
            {
                return Err(error);
            }
        }
        if tables != self.known {
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn install(
        self,
        registry: &mut atoll_ops::Registry,
    ) -> Result<(), RegistrationError> {
        self.check()?;
        privacy::register(registry, Engine(self))
    }
}

// Only installed operations may call publishing and policy callbacks.
struct Engine(Registry);

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Privacy data unavailable")
}

fn store(ctx: &Context) -> Result<&Store, ApiError> {
    Ok(&ctx.service::<Service>()?.0.store)
}

fn target(
    tx: &impl ReadTransaction,
    ctx: &Context,
    input: &Request,
    erase: bool,
) -> Result<Target, ApiError> {
    let actor = &ctx.principal;
    let network: NetworkId = actor
        .scope
        .strip_prefix("network:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(forbidden)?;
    let reference = match actor.kind() {
        PrincipalKind::Local if actor.generation().is_some() && actor.credential().is_some() => {
            players::privacy::verify_request(tx, actor)?;
            let own = actor.id.parse().map_err(|_| forbidden())?;
            if input.reference.is_some_and(|id| id != own) || input.reason.is_some() {
                return Err(forbidden());
            }
            own
        }
        PrincipalKind::Staff if input.reason.is_some() => input.reference.ok_or_else(forbidden)?,
        _ => return Err(forbidden()),
    };
    let (subject, account) = players::privacy::resolve_target(tx, network, reference)?;
    if let Some(id) = account {
        // Network-only staff must not administer installation-wide accounts.
        if actor.kind() == PrincipalKind::Staff {
            let requester = actor.id.parse().map_err(|_| forbidden())?;
            let staff = accounts::account(tx, requester)?.value;
            let grant = if erase {
                "privacy.erase"
            } else {
                "privacy.export"
            };
            if !roles::grants(tx, &staff.assignments, None)?.contains(grant) {
                return Err(forbidden());
            }
        }
        if erase {
            accounts::privacy::erasable(tx, id)?;
        }
    }
    let who = Target {
        subject,
        reference,
        account,
    };
    if erase {
        admission::erasable(tx, who)?;
        maps::erasable(tx, who)?;
    }
    Ok(who)
}

fn erasure_impact(
    tx: &impl ReadTransaction,
    who: Target,
    current: Option<JobId>,
    preview: &mut Preview,
) -> Result<(), ApiError> {
    use crate::credentials::privacy::Class;

    let (removed, cancelled) = privacy::affected_jobs(tx, who.reference, who.account, current)?;
    let installations = who
        .account
        .map(|id| accounts::privacy::installations(tx, id))
        .transpose()?
        .unwrap_or_default();
    let (account, sessions, tokens, drafts) = match who.account {
        Some(id) => (
            tx.get(accounts::ACCOUNTS, &id)?.map(|row| row.value),
            Class::Sessions.affected(tx, id)?,
            Class::Delegations.affected(tx, id)?,
            atoll_kraken::privacy::discarded_drafts(tx, id)?,
        ),
        None => (None, vec![], vec![], vec![]),
    };
    preview.impact.changes["all_networks"] = json!({
        "delete_installation_account": account.is_some(),
        "remove_role_assignments": account.as_ref().map_or(0, |a| a.assignments.len()),
        "delete_sessions": sessions.len(),
        "delete_delegated_credentials": tokens.len(),
        "discard_unfinished_drafts": drafts.len(),
        "revoke_part_approvals": installations.len(),
        "delete_jobs": removed.len(),
        "cancel_other_jobs": cancelled.len(),
    });
    let access = account.map(|a| (a.state, a.assignments));
    preview.observed = json!([
        preview.observed,
        access,
        sessions,
        tokens,
        drafts,
        installations,
        removed,
        cancelled
    ]);
    Ok(())
}

impl privacy::Service for Engine {
    fn prepare(&self, ctx: &Context) -> Result<Context, ApiError> {
        let network = ctx
            .principal
            .scope
            .strip_prefix("network:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(forbidden)?;
        Ok(ctx
            .clone()
            .with_service(world::prepare(store(ctx)?, network)?))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Request,
        erase: bool,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let target = target(tx, ctx, input, erase)?;
        // Planning runs on a snapshot. Apply and publication bring the
        // preflight leases in their context before they acquire the writer.
        let network = target.subject.network;
        let mounts = match ctx.service::<Arc<Mounts>>() {
            Ok(mounts) => mounts.clone(),
            Err(_) if ctx.committing_plan().is_none() && ctx.service::<JobRef>().is_err() => {
                world::prepare(store(ctx)?, network)?
            }
            Err(error) => return Err(error),
        };
        let roots = mounts
            .checked(tx, network)
            .map_err(|_| crate::conflict("Node enrollment changed"))?;
        let names: Vec<_> = self.0.sources.iter().map(|s| s.name).collect();
        let (version, policy) = retention::policy(tx)?;
        let mut result = preview(
            target.reference,
            json!([
                target.subject,
                target.reference,
                target.account,
                version,
                names,
                roots
            ]),
            json!({"erase":erase,"sources":names,"reason":input.reason,"detached_nodes":roots.detached,
                "linked_account":target.account.is_some(),"revoke_sessions":erase,
                "backup_days":policy.backups,"export_hours":policy.export_hours}),
        );
        if erase {
            erasure_impact(
                tx,
                target,
                ctx.service::<JobRef>().ok().map(|job| job.job_id),
                &mut result,
            )?;
        }
        result.impact.affected_players = Some(1);
        Ok(result)
    }

    fn step(
        &self,
        ctx: &Context,
        input: &Request,
        erase: bool,
        checkpoint: Value,
    ) -> Result<Step, ApiError> {
        let job = ctx.service::<JobRef>()?.job_id;
        let store = store(ctx)?;
        let (index, cursor) = if checkpoint.is_null() {
            (0, None)
        } else if checkpoint.is_array() && erase {
            serde_json::from_value(checkpoint.clone()).map_err(|_| unavailable())?
        } else {
            (
                serde_json::from_value(checkpoint.clone()).map_err(|_| unavailable())?,
                None,
            )
        };
        let sources = &self.0.sources;
        if index == sources.len() {
            return if erase {
                replay::prepare(&self.0, ctx, input, job, index)
            } else {
                files::assemble(store, job, input.locale, sources)
            };
        }
        let source = sources.get(index).ok_or_else(unavailable)?;
        let now = Timestamp::now();
        let mut more = None;
        let pending = store.read(|tx| {
            let who = target(tx, ctx, input, erase)?;
            if !erase && files::staged(tx, ctx, who, job, source.name)? {
                return Ok(None);
            }
            let limits = Retention::load(tx, now)?;
            if source.name == world::NAME {
                let before = if erase {
                    cursor
                } else {
                    files::resume(tx, job)?
                };
                let names = players::known_names(tx, who.subject)?;
                let mounts = Mounts::open(tx, who.subject.network)?;
                let (rows, after) = mounts.page(
                    tx,
                    &console::subject(who, &names),
                    world::limits(&limits)?,
                    !erase,
                    before,
                )?;
                more = after;
                let section = (!erase && !rows.is_empty())
                    .then(|| (source.redact)(who, Value::Array(rows)))
                    .transpose()?;
                return Ok((!erase).then_some((
                    who,
                    files::Section {
                        name: source.name,
                        section,
                        installation: Some(mounts.checked(tx, who.subject.network)?),
                        before,
                        after,
                    },
                )));
            }
            let found = (source.discover)(tx, who)?;
            let section = if !erase && found {
                (source.export)(tx, who, &limits)?
                    .map(|v| (source.redact)(who, v))
                    .transpose()?
            } else {
                None
            };
            Ok((!erase).then_some((
                who,
                files::Section {
                    name: source.name,
                    section,
                    installation: None,
                    before: None,
                    after: None,
                },
            )))
        });
        let pending = match pending {
            Err(atoll_store::Error::Io(_)) if source.name == world::NAME => {
                // A temporarily missing volume must not burn the retry budget.
                return Ok(Step::Yield {
                    checkpoint,
                    retry_after: std::time::Duration::from_secs(5),
                });
            }
            other => other?,
        };
        if let Some((who, section)) = pending {
            files::stage(store, ctx, input, who, job, section)?;
        }
        if let Some(next) = more {
            return Ok(Step::Yield {
                checkpoint: if erase {
                    json!([index, next])
                } else {
                    json!(index)
                },
                retry_after: std::time::Duration::ZERO,
            });
        }
        let completed = index + 1;
        Ok(Step::Progress {
            percent: (completed * 100 / (sources.len() + 1)) as u8,
            checkpoint: json!(completed),
        })
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &Request,
        erase: bool,
        ready: Value,
        tx: &mut WriteTx,
    ) -> Result<(), ApiError> {
        let job = ctx.service::<JobRef>()?.job_id;
        let who = target(tx, ctx, input, erase)?;
        if erase {
            replay::record(&self.0, ctx, tx, who, job, input.reason)?;
        } else {
            let mut limits = Retention::load(tx, Timestamp::now())?;
            limits.mounts = Some(ctx.service::<Arc<Mounts>>()?.clone());
            files::publish(store(ctx)?, ctx, tx, who, job, ready, &limits)?;
        }
        retention::outcome(tx, ctx, input, erase, job)
    }

    fn download(&self, ctx: &Context, job: JobRef) -> Result<Download, ApiError> {
        files::download(store(ctx)?, ctx, job.job_id, Timestamp::now())
    }

    fn report(&self, ctx: &Context, _: Inspect) -> Result<Report, ApiError> {
        global_staff(ctx)?;
        store(ctx)?
            .read(|tx| Ok(self.0.report(tx, Timestamp::now())?))
            .map_err(Into::into)
    }

    fn review(
        &self,
        ctx: &Context,
        input: &Change,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        global_staff(ctx)?;
        retention::review(tx, input, Timestamp::now())
    }

    fn change(&self, ctx: &Context, input: Change, tx: &mut WriteTx) -> Result<(), ApiError> {
        global_staff(ctx)?;
        retention::change(tx, input)
    }

    fn maintain(&self, store: &Store, now: Timestamp) -> Result<(), ApiError> {
        self.0.maintain(store, now)
    }
}

#[cfg(test)]
mod tests;
