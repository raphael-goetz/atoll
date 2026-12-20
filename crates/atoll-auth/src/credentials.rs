//! Store a hash index for lookup and a separate, fixed-length verifier. A
//! credential record is always resolved against the live staff account.

use std::{collections::BTreeSet, time::Duration};

use atoll_ops::{
    Authority, Context, Preview, Principal, PrincipalKind,
    auth::{Change, CreateToken, ListTokens, Login, Logout, Query, RevokeToken},
    control::{NODE_ASSIGNMENTS, NODE_REPORT},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, Timestamp, TokenId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::{
    AccountState, Authenticator, Issued, Scope, Service, Source, TokenInfo, TokenKind,
    accounts::{ACCOUNTS, HANDLES, PASSWORDS, account, validate_scope},
    denied, forbidden, global_staff, invalid, password, preview, record_exchange, roles,
};

const IDLE: Duration = Duration::from_secs(30 * 60);
const ABSOLUTE: Duration = Duration::from_secs(12 * 60 * 60);
const CREDENTIALS: Table<TokenId, Credential> = Table::new("auth.credentials", 1);
const BY_HASH: Table<[u8; 32], TokenId> = Table::new("auth.by_hash", 1);
const INVENTORY: Table<AccountId, Vec<TokenId>> = Table::new("auth.inventory", 1);

#[derive(Serialize, Deserialize)]
struct Credential {
    id: TokenId,
    issuer: AccountId,
    verifier: [u8; 32],
    created_at: Timestamp,
    expires_at: Timestamp,
    last_used: Option<Timestamp>,
    revoked_at: Option<Timestamp>,
    // Only the password exchange creates a session (no delegation).
    delegation: Option<Delegation>,
}

#[derive(Serialize, Deserialize)]
struct Delegation {
    kind: TokenKind,
    label: String,
    capabilities: BTreeSet<String>,
    scope: Option<Scope>,
}

fn audience(kind: TokenKind) -> PrincipalKind {
    match kind {
        TokenKind::Api => PrincipalKind::Api,
        TokenKind::Node => PrincipalKind::Node,
        TokenKind::Server => PrincipalKind::Server,
        TokenKind::Agent => PrincipalKind::Agent,
    }
}

fn node_grant(grant: &str) -> bool {
    matches!(grant, NODE_ASSIGNMENTS | NODE_REPORT)
}

fn scoped_node(kind: TokenKind, scope: Option<&Scope>) -> bool {
    kind == TokenKind::Node && matches!(scope, Some(Scope::Network(_)))
}

fn prefix(kind: PrincipalKind) -> Result<&'static str, ApiError> {
    match kind {
        PrincipalKind::Staff => Ok("atl_session_"),
        PrincipalKind::Api => Ok("atl_api_"),
        PrincipalKind::Agent => Ok("atl_agent_"),
        PrincipalKind::Node => Ok("atl_node_"),
        PrincipalKind::Server => Ok("atl_server_"),
        _ => Err(denied()),
    }
}

fn scope_key(scope: Option<&Scope>) -> String {
    match scope {
        None => "local".into(),
        Some(Scope::Network(id)) => format!("network:{id}"),
        Some(Scope::Group(id)) => format!("group:{id}"),
        Some(Scope::Namespace(name)) => format!("namespace:{name}"),
    }
}

fn expiry(now: Timestamp, duration: Duration) -> Result<Timestamp, ApiError> {
    now.checked_add(duration).ok_or_else(denied)
}

fn lookup(secret: &str) -> [u8; 32] {
    blake3::derive_key("atoll credential lookup v1", secret.as_bytes())
}

fn verifier(secret: &str) -> [u8; 32] {
    blake3::derive_key("atoll credential verifier v1", secret.as_bytes())
}

impl Credential {
    fn kind(&self) -> PrincipalKind {
        self.delegation
            .as_ref()
            .map_or(PrincipalKind::Staff, |d| audience(d.kind))
    }

    fn issue(&mut self, tx: &mut WriteTx, expected: u64) -> Result<Issued, ApiError> {
        let mut random = [0; 32];
        getrandom::fill(&mut random)
            .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Credential service unavailable"))?;
        let token = format!(
            "{}{}",
            prefix(self.kind())?,
            blake3::Hash::from_bytes(random).to_hex()
        );
        self.verifier = verifier(&token);
        tx.put(BY_HASH, &lookup(&token), &self.id, Some(0))?;
        tx.put(CREDENTIALS, &self.id, self, Some(expected))?;
        Ok(Issued {
            id: self.id,
            account_id: self.issuer,
            expires_at: self.expires_at,
            token,
        })
    }

    fn grants(
        &self,
        tx: &impl ReadTransaction,
        scope: Option<&Scope>,
        now: Timestamp,
    ) -> Result<BTreeSet<String>, ApiError> {
        if self.revoked_at.is_some() || self.expires_at <= now {
            return Err(denied());
        }
        let issuer = account(tx, self.issuer)?.value;
        if issuer.state != AccountState::Active {
            return Err(denied());
        }
        let mut grants = roles::grants(tx, &issuer.assignments, scope)?;
        // Player management is available only in an exact staff network scope.
        if self.delegation.is_some() || !matches!(scope, Some(Scope::Network(_))) {
            grants.retain(|grant| !grant.starts_with("players."));
        }
        // Staff may delegate these grants but only an explicitly scoped node
        // credential can discover or exercise them. Check the stored boundary
        // even when a caller supplies a network scope on the current request.
        if !self
            .delegation
            .as_ref()
            .is_some_and(|d| scoped_node(d.kind, d.scope.as_ref()))
        {
            grants.retain(|grant| !node_grant(grant));
        }
        if let Some(delegation) = &self.delegation {
            if delegation.scope.is_some() && delegation.scope.as_ref() != scope {
                return Err(forbidden());
            }
            grants.retain(|grant| delegation.capabilities.contains(grant));
        } else {
            grants.insert("auth.logout".into());
            if scope.is_some() {
                grants.retain(|g| {
                    g == "auth.logout" || !(g.starts_with("auth.") || g.starts_with("audit."))
                });
            }
        }
        Ok(grants)
    }

    fn touch(&mut self, now: Timestamp) -> Result<(), ApiError> {
        self.last_used = Some(now);
        if self.delegation.is_none() {
            self.expires_at = expiry(now, IDLE)?.min(expiry(self.created_at, ABSOLUTE)?);
        }
        Ok(())
    }

    fn info(self) -> Option<TokenInfo> {
        let d = self.delegation?;
        Some(TokenInfo {
            id: self.id,
            issuer: self.issuer,
            kind: d.kind,
            label: d.label,
            capabilities: d.capabilities,
            scope: d.scope,
            created_at: self.created_at,
            expires_at: self.expires_at,
            last_used: self.last_used,
            revoked_at: self.revoked_at,
        })
    }
}

/// A principal retains a proof of this exact credential generation. No bearer
/// secret is retained. Rotation, revocation and role removal affect open contexts.
struct Proof {
    store: Store,
    id: TokenId,
    generation: [u8; 32],
    scope: Option<Scope>,
}

impl Proof {
    fn check_live(
        &self,
        tx: &impl ReadTransaction,
        principal: &Principal,
        capability: &str,
    ) -> Result<(), ApiError> {
        let row = tx.get(CREDENTIALS, &self.id)?.ok_or_else(denied)?.value;
        if !bool::from(row.verifier.ct_eq(&self.generation))
            || row.issuer.to_string() != principal.id
            || row.kind() != principal.kind()
            || scope_key(self.scope.as_ref()) != principal.scope
        {
            return Err(denied());
        }
        if !row
            .grants(tx, self.scope.as_ref(), Timestamp::now())?
            .contains(capability)
        {
            return Err(forbidden());
        }
        Ok(())
    }
}

impl Authority for Proof {
    fn check(
        &self,
        principal: &Principal,
        capability: &str,
        tx: Option<&WriteTx>,
    ) -> Result<(), ApiError> {
        if let Some(tx) = tx {
            return self.check_live(tx, principal, capability);
        }
        self.store
            .read(|snapshot| Ok(self.check_live(snapshot, principal, capability)?))
            .map_err(Into::into)
    }
}

fn resolve(
    tx: &impl ReadTransaction,
    secret: &str,
    kind: PrincipalKind,
) -> Result<atoll_store::Record<Credential>, ApiError> {
    let suffix = secret.strip_prefix(prefix(kind)?).ok_or_else(denied)?;
    if suffix.len() != 64 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(denied());
    }
    let id = tx.get(BY_HASH, &lookup(secret))?.ok_or_else(denied)?.value;
    let row = tx.get(CREDENTIALS, &id)?.ok_or_else(denied)?;
    if !bool::from(row.value.verifier.ct_eq(&verifier(secret))) || row.value.kind() != kind {
        return Err(denied());
    }
    Ok(row)
}

impl Authenticator {
    /// Resolve a bearer value or Studio session for a host-selected audience
    /// and resource. Successful session use slides the idle deadline up to 12h.
    pub fn authenticate(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Option<Scope>,
    ) -> Result<Principal, ApiError> {
        validate_scope(scope.as_ref())?;
        self.store
            .write(|tx| {
                let mut row = resolve(tx, credential, kind)?;
                let now = Timestamp::now();
                let grants = row.value.grants(tx, scope.as_ref(), now)?;
                row.value.touch(now)?;
                let c = row.value;
                tx.put(CREDENTIALS, &c.id, &c, Some(row.version))?;
                let proof = Proof {
                    store: self.store.clone(),
                    id: c.id,
                    generation: c.verifier,
                    scope,
                };
                let mut principal = Principal::new(c.issuer.to_string(), grants);
                principal.scope = scope_key(proof.scope.as_ref());
                Ok(principal.authenticated(kind, c.id, proof))
            })
            .map_err(|e| self.failure("auth.authenticate", OperationId::generate(), e.into()))
    }

    /// Replace a session secret atomically. Old bearer values and principals
    /// become invalid immediately. Rotation preserves the absolute deadline.
    pub fn rotate_session(&self, credential: &str) -> Result<Issued, ApiError> {
        let request_id = OperationId::generate();
        self.store
            .write(|tx| {
                let mut row = resolve(tx, credential, PrincipalKind::Staff)?;
                let now = Timestamp::now();
                row.value.grants(tx, None, now)?;
                row.value.touch(now)?;
                tx.delete(BY_HASH, &lookup(credential), None)?;
                let issued = row.value.issue(tx, row.version)?;
                record_exchange(
                    tx,
                    "auth.rotate",
                    request_id,
                    issued.account_id,
                    PrincipalKind::Staff,
                    issued.id,
                )?;
                Ok(issued)
            })
            .map_err(|e| self.failure("auth.rotate", request_id, e.into()))
    }

    /// Exchange a password for a session in a trusted local client. The
    /// registered login operation also accepts an optional second-factor proof.
    pub fn login(&self, handle: &str, password: &str, source: &str) -> Result<Issued, ApiError> {
        let request_id = OperationId::generate();
        let verified = self
            .verify_login(handle, password, source, None)
            .map_err(|e| self.failure("auth.login", request_id, e))?;
        self.store
            .write(|tx| {
                let issued = begin_session(tx, &verified)?;
                record_exchange(
                    tx,
                    "auth.login",
                    request_id,
                    issued.account_id,
                    PrincipalKind::Staff,
                    issued.id,
                )?;
                Ok(issued)
            })
            .map_err(Into::into)
    }

    fn verify_login(
        &self,
        handle: &str,
        secret: &str,
        source: &str,
        factor: Option<&str>,
    ) -> Result<Verified, ApiError> {
        let handle = handle.to_ascii_lowercase();
        self.limiter.check(&handle, source)?;
        let candidate = self.store.read(|tx| {
            let Some(id) = tx.get(HANDLES, &handle)? else {
                return Ok(None);
            };
            if account(tx, id.value)?.value.state != AccountState::Active {
                return Ok(None);
            }
            Ok(tx.get(PASSWORDS, &id.value)?.map(|hash| (id.value, hash)))
        })?;
        password::verify(
            secret,
            candidate.as_ref().map(|(_, hash)| hash.value.as_str()),
        )?;
        let (id, hash) = candidate.ok_or_else(denied)?;
        if let Some(policy) = &self.second_factor {
            policy.verify(id, factor).map_err(|_| denied())?;
        }
        Ok(Verified {
            id,
            revision: hash.version,
        })
    }
}

struct Verified {
    id: AccountId,
    revision: u64,
}

fn begin_session(tx: &mut WriteTx, verified: &Verified) -> Result<Issued, ApiError> {
    let mut row = account(tx, verified.id)?;
    if row.value.state != AccountState::Active
        || tx
            .get(PASSWORDS, &verified.id)?
            .is_none_or(|hash| hash.version != verified.revision)
    {
        return Err(denied());
    }
    let now = Timestamp::now();
    row.value.last_login = Some(now);
    tx.put(ACCOUNTS, &verified.id, &row.value, Some(row.version))?;
    Credential {
        id: TokenId::generate(),
        issuer: verified.id,
        verifier: [0; 32],
        created_at: now,
        expires_at: expiry(now, IDLE)?,
        last_used: None,
        revoked_at: None,
        delegation: None,
    }
    .issue(tx, 0)
}

// The request starts anonymously. Attribute a successful login to the
// subject of the session staged in this same transaction.
pub(super) fn session_owner(tx: &WriteTx, target: &str) -> Result<AccountId, ApiError> {
    let id = target.parse().map_err(|_| denied())?;
    tx.get(CREDENTIALS, &id)?
        .filter(|row| row.value.kind() == PrincipalKind::Staff)
        .map(|row| row.value.issuer)
        .ok_or_else(denied)
}

impl Change<Login> for Service {
    fn prepare(&self, ctx: &Context, input: &Login) -> Result<Context, ApiError> {
        let verified = self.0.verify_login(
            &input.handle,
            &input.password,
            &ctx.service::<Source>()?.0,
            input.second_factor.as_deref(),
        )?;
        Ok(ctx.clone().with_service(verified))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &Login,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        if ctx.principal.kind() != PrincipalKind::Anonymous {
            return Err(forbidden());
        }
        let source = ctx.service::<Source>()?;
        // Planning persists a fingerprint. Bound unauthenticated previews
        // independently so they cannot fill the store or spend login quotas.
        if ctx.service::<Verified>().is_err() {
            self.0
                .previews
                .check(&input.handle.to_ascii_lowercase(), &source.0)?;
        }
        Ok(preview(
            "session",
            Value::Null,
            json!({"issue_session":true}),
        ))
    }

    fn apply(&self, ctx: &Context, _: Login, tx: &mut WriteTx) -> Result<Issued, ApiError> {
        begin_session(tx, ctx.service::<Verified>()?)
    }

    fn target(output: &Issued) -> String {
        output.id.to_string()
    }
}

impl Change<Logout> for Service {
    fn preview(
        &self,
        ctx: &Context,
        _: &Logout,
        _: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        if ctx.principal.kind() != PrincipalKind::Staff {
            return Err(forbidden());
        }
        let id = ctx.principal.credential().ok_or_else(denied)?;
        Ok(preview(id, Value::Null, json!({"revoke_session":true})))
    }

    fn apply(&self, ctx: &Context, _: Logout, tx: &mut WriteTx) -> Result<TokenId, ApiError> {
        revoke(tx, ctx.principal.credential().ok_or_else(denied)?)
    }

    fn target(output: &TokenId) -> String {
        output.to_string()
    }
}

fn revoke(tx: &mut WriteTx, id: TokenId) -> Result<TokenId, ApiError> {
    let mut row = tx.get(CREDENTIALS, &id)?.ok_or_else(denied)?;
    row.value.revoked_at = Some(Timestamp::now());
    tx.put(CREDENTIALS, &id, &row.value, Some(row.version))?;
    Ok(id)
}

impl Change<CreateToken> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &CreateToken,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let issuer = global_staff(ctx)?;
        validate_scope(input.scope.as_ref())?;
        if input.label.trim().is_empty()
            || input.label.len() > 128
            || input.label.contains(char::is_control)
            || input.expires_at <= Timestamp::now()
            || input.capabilities.is_empty()
        {
            return Err(invalid(
                "Supply a label, future expiry and non-empty capabilities",
            ));
        }
        let row = account(state, issuer)?;
        let grants = roles::grants(state, &row.value.assignments, input.scope.as_ref())?;
        if !input.capabilities.is_subset(&grants)
            || input.capabilities.iter().any(|grant| {
                grant.starts_with("auth.")
                    || grant.starts_with("audit.")
                    || grant.starts_with("players.")
                    || grant == "ops.production"
                    || (node_grant(grant) && !scoped_node(input.kind, input.scope.as_ref()))
            })
        {
            return Err(forbidden());
        }
        Ok(preview(
            issuer,
            row.version,
            json!({
                "kind":input.kind, "label":input.label, "scope":input.scope,
                "capabilities":input.capabilities, "expires_at":input.expires_at,
            }),
        ))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: CreateToken,
        tx: &mut WriteTx,
    ) -> Result<Issued, ApiError> {
        let issuer = global_staff(ctx)?;
        let id = TokenId::generate();
        let mut inventory = tx
            .get(INVENTORY, &issuer)?
            .map(|r| r.value)
            .unwrap_or_default();
        inventory.push(id);
        tx.put(INVENTORY, &issuer, &inventory, None)?;
        Credential {
            id,
            issuer,
            verifier: [0; 32],
            created_at: Timestamp::now(),
            expires_at: input.expires_at,
            last_used: None,
            revoked_at: None,
            delegation: Some(Delegation {
                kind: input.kind,
                label: input.label,
                capabilities: input.capabilities,
                scope: input.scope,
            }),
        }
        .issue(tx, 0)
    }

    fn target(output: &Issued) -> String {
        output.id.to_string()
    }
}

impl Query<ListTokens> for Service {
    fn query(&self, ctx: &Context, _: ListTokens) -> Result<Vec<TokenInfo>, ApiError> {
        let issuer = global_staff(ctx)?;
        self.0
            .store
            .read(|tx| {
                let ids = tx
                    .get(INVENTORY, &issuer)?
                    .map(|r| r.value)
                    .unwrap_or_default();
                ids.into_iter()
                    .map(|id| {
                        tx.get(CREDENTIALS, &id)?
                            .and_then(|row| row.value.info())
                            .ok_or_else(|| {
                                ApiError::new(ErrorCode::Internal, "Invalid token inventory").into()
                            })
                    })
                    .collect()
            })
            .map_err(Into::into)
    }
}

impl Change<RevokeToken> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &RevokeToken,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let issuer = global_staff(ctx)?;
        let token = state
            .get(CREDENTIALS, &input.token_id)?
            .filter(|row| row.value.issuer == issuer && row.value.delegation.is_some())
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown token"))?
            .value;
        // Last use is informational, so it must not invalidate a pending revocation.
        Ok(preview(
            token.id,
            json!(token.revoked_at),
            json!({"revoked":true}),
        ))
    }

    fn apply(
        &self,
        _: &Context,
        input: RevokeToken,
        tx: &mut WriteTx,
    ) -> Result<TokenId, ApiError> {
        revoke(tx, input.token_id)
    }

    fn target(output: &TokenId) -> String {
        output.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_deadline_slides_only_for_sessions_and_never_past_the_absolute_limit() {
        let start = Timestamp::now();
        let initial = expiry(start, IDLE).unwrap();
        let mut credential = Credential {
            id: TokenId::generate(),
            issuer: AccountId::generate(),
            verifier: [0; 32],
            created_at: start,
            expires_at: initial,
            last_used: None,
            revoked_at: None,
            delegation: None,
        };
        let later = expiry(start, Duration::from_secs(60)).unwrap();
        credential.touch(later).unwrap();
        assert_eq!(credential.expires_at, expiry(later, IDLE).unwrap());
        let end = expiry(start, ABSOLUTE).unwrap();
        credential
            .touch(end.checked_sub(Duration::from_secs(1)).unwrap())
            .unwrap();
        assert_eq!(credential.expires_at, end);
        credential.delegation = Some(Delegation {
            kind: TokenKind::Node,
            label: "node".into(),
            capabilities: BTreeSet::new(),
            scope: None,
        });
        credential.touch(later).unwrap();
        assert_eq!(credential.expires_at, end);
        let dir = tempfile::tempdir().unwrap();
        Store::open(dir.path())
            .unwrap()
            .read(|tx| {
                assert_eq!(
                    credential.grants(tx, None, end).unwrap_err().code,
                    ErrorCode::Unauthorized
                );
                Ok(())
            })
            .unwrap();
    }
}
