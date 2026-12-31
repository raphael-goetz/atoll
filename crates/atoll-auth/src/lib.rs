//! Local staff authentication, player identities, exact grants and transactional auditing.
//!
//! Open the store once and share clones of [Authenticator] across connections.
//! Call blocking methods from a blocking worker. Authenticate each request with
//! a host-selected audience and the exact scope of the operation, then use
//! [Authenticator::context] to install the identity services and audit sink.
//! Use [Authenticator::anonymous] only for login, with a trusted source key.

mod accounts;
mod agent;
mod audit;
mod credentials;
mod limiter;
mod password;
pub mod players;
pub mod privacy;
mod roles;

use std::sync::{Arc, OnceLock};

use atoll_ops::{
    AuditEvent, AuditSink, Context, Principal, PrincipalKind, RecentReads, RegistrationError,
    Registry, Risk, WriteServices,
    audit::{AuditExport, AuditMetadata, AuditQuery, AuditRow, Outcome},
    auth::{self, Contract, Login, Query},
    migrations,
};
use atoll_store::{Storage, Store, StoreMigration, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, Page, Timestamp};
use serde_json::Value;

pub use atoll_ops::auth::{
    Account, AccountState, Assignment, Issued, Role, Scope, TokenInfo, TokenKind,
};
pub use credentials::looks_like_agent_token;

/// Every store-wide migration of this release, in order. Hosts run them when
/// they open the store. An interrupted run resumes on the next start.
///
/// New steps go to the end, whichever crate they come from. A store records
/// which steps it finished and refuses to open when one before them is missing,
/// so an entry that is moved or put in between locks every upgraded store.
pub const STORE_MIGRATIONS: &[StoreMigration] = &[
    migrations::UNVERIFIED_DISCORD,
    migrations::WORLD_RECOVERY,
    migrations::PRIVATE_AUDIENCES,
    migrations::ERASURE_REPLAY,
    migrations::UNRESOLVED_CASES,
    players::visits::FILL,
    accounts::passwords::FENCE,
    accounts::recipients::FILL,
    atoll_kraken::REFERENCE_INDEX,
];

/// The installation catalog with control-plane and identity operations.
pub fn registry() -> Result<Registry, RegistrationError> {
    let mut registry = Registry::standard()?.with_part_runtime(atoll_ops::NetworkParts);
    atoll_ops::control::register(&mut registry)?;
    register(&mut registry)?;
    Ok(registry)
}

/// Install the identity operations into an existing control-plane registry.
pub fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    register_with_privacy(registry, privacy::Registry::default())
}

/// Install additional data owners before exposing any identity operations.
pub fn register_with_privacy(
    registry: &mut Registry,
    sources: privacy::Registry,
) -> Result<(), RegistrationError> {
    sources.install(registry)?;
    registry.enable_webhook_worker(AuditLog);
    auth::register::<Service>(registry)?;
    auth::register_agent_policy::<Service>(registry)?;
    auth::register_audit_export::<Service>(registry)?;
    atoll_ops::social::register::<Service>(registry)?;
    players::register(registry)
}

// Keep the raw query and mutation callbacks private. External callers must
// go through the registry to authorize, plan and audit management operations.
struct Service(Authenticator);

/// Optional extra verification after a successful password check. An
/// installation can require a second factor per account through this hook.
pub trait SecondFactor: Send + Sync + 'static {
    /// Check the supplied proof without persisting or logging it.
    fn verify(&self, account: AccountId, proof: Option<&str>) -> Result<(), ApiError>;
}

/// Control-process identity service. Clones share storage,
/// login quotas, the menu clicks in progress and which reads are on record.
#[derive(Clone)]
pub struct Authenticator {
    store: Store,
    limiter: Arc<limiter::Limiter>,
    /// Own password changes, by account. Strangers cannot use these up.
    changes: Arc<limiter::Limiter>,
    previews: Arc<limiter::Limiter>,
    rejection_budget: Arc<limiter::Limiter>,
    second_factor: Option<Arc<dyn SecondFactor>>,
    external_verifier: Option<Arc<dyn players::ExternalVerifier>>,
    local_node: Arc<OnceLock<credentials::LocalNode>>,
    clicks: Arc<players::menus::Clicks>,
    routes: Arc<players::play::Routes>,
    reads: Arc<RecentReads>,
    parts: Arc<dyn atoll_control::settlement::Service>,
}

struct Source(String);

impl Authenticator {
    /// Check that a control-host service uses this installation's store.
    pub fn belongs_to(&self, store: &Store) -> bool {
        self.store.data_dir() == store.data_dir()
    }

    /// Use the same embedded store as the operation registry.
    pub fn new(store: Store) -> Self {
        Self {
            store,
            limiter: Arc::default(),
            changes: Arc::default(),
            previews: Arc::default(),
            rejection_budget: Arc::default(),
            second_factor: None,
            external_verifier: None,
            local_node: Arc::default(),
            clicks: Arc::default(),
            routes: Arc::default(),
            reads: Arc::default(),
            parts: Arc::new(atoll_control::settlement::Unavailable),
        }
    }

    /// Configure an additional verification policy before sharing the service.
    pub fn with_second_factor(mut self, policy: impl SecondFactor) -> Self {
        self.second_factor = Some(Arc::new(policy));
        self
    }

    /// Attach the network service host to authenticated operation contexts.
    /// Hosts without a worker reject part reads and preparations.
    pub fn with_part_service(mut self, parts: Arc<dyn atoll_control::settlement::Service>) -> Self {
        self.parts = parts;
        self
    }

    /// Build a request with the shared services. Use a principal returned by
    /// [Self::authenticate]. Never construct capabilities from request JSON.
    pub fn context(&self, principal: Principal) -> Context {
        Context::new(principal)
            .with_service(Service(self.clone()))
            .with_service(self.parts.clone())
            .with_service(Arc::new(self.clone()) as Arc<dyn atoll_ops::ReviewerAuthority>)
            .with_service(Arc::new(self.clone()) as Arc<dyn auth::PartAuthority>)
            .with_service(Arc::new(self.clone()) as Arc<dyn atoll_ops::social::PlayerReferences>)
            .with_service(
                Arc::new(self.clone()) as Arc<dyn atoll_ops::moderation_staff::StaffAccounts>
            )
            .with_service(
                WriteServices::new(self.store.clone(), AuditLog)
                    .with_recent_reads(self.reads.clone()),
            )
    }

    /// Construct a login-only request. Source is a trusted transport identifier.
    pub fn anonymous(&self, source: &str) -> Context {
        self.context(Principal::anonymous())
            .with_service(Source(source.into()))
    }

    /// Record a refusal before registry dispatch. Use only a registered name
    /// or a fixed endpoint class and a principal from successful authentication.
    /// Never supply a path, a tool argument or a claimed identity from the wire.
    pub fn record_refusal(
        &self,
        principal: Option<&Principal>,
        operation: &'static str,
        request_id: OperationId,
        reason: ErrorCode,
    ) -> Result<(), ApiError> {
        // A bad credential or a flood of requests without credentials must
        // not turn every packet into a durable write. These buckets are
        // separate from login limits and never gate registry-level denials.
        if (principal.is_none_or(|p| p.kind() == PrincipalKind::Anonymous)
            || reason == ErrorCode::RateLimited)
            && let Err(error) = self.rejection_budget.check(operation, "transport")
        {
            return if error.code == ErrorCode::RateLimited {
                Ok(())
            } else {
                Err(error)
            };
        }
        self.append_refusal(principal, operation, request_id, reason)
    }

    fn append_refusal(
        &self,
        principal: Option<&Principal>,
        operation: &'static str,
        request_id: OperationId,
        reason: ErrorCode,
    ) -> Result<(), ApiError> {
        let row = AuditRow {
            actor: principal.map_or_else(|| "anonymous".into(), |p| p.id.clone()),
            kind: principal.map_or(PrincipalKind::Anonymous, Principal::kind),
            delegation: principal
                .and_then(Principal::credential)
                .map(|id| id.to_string()),
            operation: operation.into(),
            scope: principal.map_or_else(|| "local".into(), |p| p.scope.clone()),
            target: operation.into(),
            request_id,
            timestamp: Timestamp::now(),
            outcome: Outcome::Denied,
            metadata: AuditMetadata {
                reason: Some(reason),
                ..Default::default()
            },
        };
        self.store
            .write(|tx| Ok(audit::append(tx, row)?))
            .map_err(Into::into)
    }

    fn failure(
        &self,
        operation: &'static str,
        request_id: OperationId,
        error: ApiError,
    ) -> ApiError {
        match self.append_refusal(None, operation, request_id, error.code) {
            Ok(()) => error,
            Err(error) => error,
        }
    }
}

/// Sink for the registry's committed changes, reads and rejected attempts.
/// The write transaction always belongs to the calling operation.
pub struct AuditLog;

impl AuditSink for AuditLog {
    fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        let (actor, kind) = if event.operation == Login::NAME {
            (
                credentials::session_owner(tx, &event.target)?.to_string(),
                PrincipalKind::Staff,
            )
        } else {
            (event.actor.to_owned(), event.kind)
        };
        audit::append(
            tx,
            AuditRow {
                actor,
                kind,
                delegation: event.delegation.clone(),
                operation: event.operation.into(),
                scope: event.scope.into(),
                target: event.target.clone(),
                request_id: event.request_id,
                timestamp: event.timestamp,
                outcome: Outcome::Success,
                metadata: AuditMetadata {
                    risk: Some(event.risk),
                    plan_id: Some(event.plan_id),
                    digest: Some(event.digest.into()),
                    approved_by: event.approved_by.map(String::from),
                    own_decision: event.own_decision,
                    reason: None,
                    request: event.request.clone(),
                },
            },
        )
    }

    fn access(&self, tx: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        audit::append(tx, row)
    }
}

impl Query<AuditQuery> for Service {
    fn query(&self, ctx: &Context, input: AuditQuery) -> Result<Page<AuditRow>, ApiError> {
        global_staff(ctx)?;
        self.0
            .store
            .read(|tx| Ok(audit::query(tx, input)?))
            .map_err(Into::into)
    }
}

impl Query<AuditExport> for Service {
    fn query(&self, ctx: &Context, input: AuditExport) -> Result<Page<AuditRow>, ApiError> {
        // The registry has already checked audit.export. Reuse the same global
        // staff restriction, projection and retention boundary as inspection.
        <Self as Query<AuditQuery>>::query(self, ctx, input.0)
    }
}

fn global_staff(ctx: &Context) -> Result<AccountId, ApiError> {
    if ctx.principal.kind() != PrincipalKind::Staff || ctx.principal.scope != "local" {
        return Err(forbidden());
    }
    ctx.principal.id.parse().map_err(|_| forbidden())
}

fn forbidden() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Operation not permitted")
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Unauthorized, "Invalid credentials")
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn conflict(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message)
}

fn preview(
    target: impl ToString,
    observed: impl Into<Value>,
    changes: Value,
) -> atoll_ops::Preview {
    atoll_ops::Preview {
        observed: observed.into(),
        impact: atoll_ops::Impact {
            resources: vec![target.to_string()],
            changes,
            ..Default::default()
        },
    }
}

// Bootstrap and direct credential exchanges have no management plan. Keep
// their audit and notification in the same commit as the credential change.
fn record_exchange(
    tx: &mut WriteTx,
    operation: &'static str,
    request_id: OperationId,
    actor: AccountId,
    kind: PrincipalKind,
    target: impl ToString,
) -> Result<(), ApiError> {
    audit::append(
        tx,
        AuditRow {
            actor: actor.to_string(),
            kind,
            delegation: None,
            operation: operation.into(),
            scope: "local".into(),
            target: target.to_string(),
            request_id,
            timestamp: Timestamp::now(),
            outcome: Outcome::Success,
            metadata: AuditMetadata {
                risk: Some(Risk::Write),
                ..Default::default()
            },
        },
    )?;
    tx.append("operation.applied", (operation, request_id))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // An upgraded store has recorded these in this order and refuses any
    // other. Only ever add a line at the end.
    #[test]
    fn upgrades_keep_their_order_and_new_ones_go_to_the_end() {
        let ids: Vec<_> = STORE_MIGRATIONS.iter().map(|step| step.id).collect();
        assert_eq!(
            ids,
            [
                "discord.drop-unverified-links",
                "control.world-recovery-v1",
                "privacy.private-event-audiences",
                "privacy.erasure-replay",
                "moderation.unresolved-cases-v1",
                "players.recent-visits-v1",
                "auth.temporary-passwords-v1",
                "auth.staff-recipients-v1",
                "kraken.reverse-references-v1",
            ]
        );
    }
}
