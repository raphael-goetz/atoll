//! Store a hash index for lookup and a separate, fixed-length verifier. A
//! delegated credential is always resolved against the live staff account.

mod networks;
pub(crate) mod privacy;

use std::{collections::BTreeSet, time::Duration};

use atoll_ops::{
    Authority, Context, Preview, Principal, PrincipalKind,
    auth::{
        Change, CreateToken, ListTokens, Login, Logout, Query, RevokeToken, RotateToken, builtin,
    },
    control::{NODE_ASSIGNMENTS, NODE_REPORT},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, OperationId, Timestamp, TokenId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::{
    Account, AccountState, Authenticator, Issued, Scope, Service, Source, TokenInfo, TokenKind,
    accounts::{ACCOUNTS, HANDLES, PASSWORDS, account, passwords, validate_scope},
    agent, denied, forbidden, global_staff, invalid, password, preview, record_exchange, roles,
};

const IDLE: Duration = Duration::from_secs(30 * 60);
/// Everybody shares one writer, so a request does not note its use each time.
const USE_NOTED: Duration = Duration::from_secs(60);
const ABSOLUTE: Duration = Duration::from_secs(12 * 60 * 60);
/// Held only by a session that began with a temporary password.
pub(crate) const CHOOSE_PASSWORD: &str = "auth.choose_password";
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

pub(super) fn scope_key(scope: Option<&Scope>) -> String {
    match scope {
        None => "local".into(),
        Some(Scope::Network(id)) => format!("network:{id}"),
        Some(Scope::Group(id)) => format!("group:{id}"),
        Some(Scope::Namespace(name)) => format!("namespace:{name}"),
    }
}

// Durable work stores the canonical, already-authorized principal boundary.
// Never fall back to the installation scope on missing or malformed data.
fn parse_scope(key: &str) -> Result<Option<Scope>, ApiError> {
    let scope = match key.split_once(':') {
        None if key == "local" => None,
        Some(("network", id)) => Some(Scope::Network(id.parse().map_err(|_| denied())?)),
        Some(("group", id)) => Some(Scope::Group(id.parse().map_err(|_| denied())?)),
        Some(("namespace", name)) => Some(Scope::Namespace(name.into())),
        _ => return Err(denied()),
    };
    validate_scope(scope.as_ref())?;
    if scope_key(scope.as_ref()) != key {
        return Err(denied());
    }
    Ok(scope)
}

fn generation(verifier: &[u8; 32]) -> String {
    let bytes = blake3::derive_key("atoll credential generation v1", verifier);
    blake3::Hash::from_bytes(bytes).to_hex().to_string()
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

fn random_bytes() -> Result<[u8; 32], ApiError> {
    let mut random = [0; 32];
    getrandom::fill(&mut random)
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Credential service unavailable"))?;
    Ok(random)
}

// The bundled agent must run before there is an owner. Only an authenticator
// explicitly initialized by the local launcher recognizes this machine key.
// Normal delegated node credentials still use the staff-backed proof below.
#[derive(Clone)]
pub(super) struct LocalNode {
    network: NetworkId,
    id: TokenId,
    nonce: [u8; 32],
    verifier: [u8; 32],
}

impl LocalNode {
    fn principal(&self, scope: Option<&Scope>) -> Result<Principal, ApiError> {
        if scope != Some(&Scope::Network(self.network)) {
            return Err(forbidden());
        }
        let mut principal = Principal::new("local-node", [NODE_ASSIGNMENTS, NODE_REPORT]);
        principal.scope = scope_key(scope);
        Ok(principal.authenticated(PrincipalKind::Node, self.id, self.clone()))
    }
}

impl Authority for LocalNode {
    fn generation(&self) -> Option<String> {
        Some(generation(&self.verifier))
    }

    fn check(
        &self,
        principal: &Principal,
        capability: &str,
        _: Option<&WriteTx>,
    ) -> Result<(), ApiError> {
        if principal.kind() == PrincipalKind::Node
            && principal.credential() == Some(self.id)
            && principal.id == "local-node"
            && principal.scope == scope_key(Some(&Scope::Network(self.network)))
            && node_grant(capability)
        {
            Ok(())
        } else {
            Err(forbidden())
        }
    }
}

/// What an active account may do itself in this scope, without a token.
fn staff_grants(
    tx: &impl ReadTransaction,
    account: &Account,
    scope: Option<&Scope>,
) -> Result<BTreeSet<String>, ApiError> {
    if account.state != AccountState::Active {
        return Err(denied());
    }
    let mut grants = roles::grants(tx, &account.assignments, scope)?;
    // Installation-wide assignments can delegate these grants, but each
    // request has to name the network whose data it will read.
    if !matches!(scope, Some(Scope::Network(_))) {
        grants.retain(|grant| {
            !grant.starts_with("players.")
                && !grant.starts_with("privacy.")
                && !grant.starts_with("insights.")
                && !grant.starts_with("parts.")
                && builtin(grant)
        });
    }
    // Only an explicitly scoped node credential can exercise these.
    grants.retain(|grant| !node_grant(grant));
    // Marks a session that has to choose a password. No role can carry it.
    grants.remove(CHOOSE_PASSWORD);
    grants.insert("auth.password".into());
    grants.insert("auth.logout".into());
    if scope.is_some() {
        grants
            .retain(|g| g == "auth.logout" || !(g.starts_with("auth.") || g.starts_with("audit.")));
    }
    Ok(grants)
}

/// What a session may do. One that began with a temporary password can only
/// choose another one or sign out, whatever the roles of the account are.
fn session_grants(
    tx: &impl ReadTransaction,
    account: &Account,
    scope: Option<&Scope>,
    now: Timestamp,
) -> Result<BTreeSet<String>, ApiError> {
    if account.state != AccountState::Active || account.password_expires_at.is_none() {
        return staff_grants(tx, account, scope);
    }
    if !passwords::usable(account, now) {
        return Err(denied());
    }
    let mut grants = BTreeSet::from([CHOOSE_PASSWORD.into(), "auth.logout".into()]);
    if scope.is_none() {
        grants.insert("auth.password".into());
    }
    Ok(grants)
}

/// The staff account behind accepted work that outlives its session. Every
/// check reads the account and its roles again, so disabling or deleting the
/// account or taking a role away ends the work. The ended session stays the
/// reference of the work and grants nothing.
struct AccountProof {
    store: Store,
    account: AccountId,
    scope: Option<Scope>,
    generation: Option<String>,
}

impl AccountProof {
    fn grants(&self, tx: &impl ReadTransaction) -> Result<BTreeSet<String>, ApiError> {
        let row = tx.get(ACCOUNTS, &self.account)?.ok_or_else(denied)?;
        staff_grants(tx, &row.value, self.scope.as_ref())
    }

    fn check_live(
        &self,
        tx: &impl ReadTransaction,
        principal: &Principal,
        capability: &str,
    ) -> Result<(), ApiError> {
        if principal.id != self.account.to_string()
            || principal.kind() != PrincipalKind::Staff
            || principal.scope != scope_key(self.scope.as_ref())
        {
            return Err(denied());
        }
        if !self.grants(tx)?.contains(capability) {
            return Err(forbidden());
        }
        Ok(())
    }
}

impl Authority for AccountProof {
    fn generation(&self) -> Option<String> {
        self.generation.clone()
    }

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

impl Credential {
    fn kind(&self) -> PrincipalKind {
        self.delegation
            .as_ref()
            .map_or(PrincipalKind::Staff, |d| audience(d.kind))
    }

    fn issue(&mut self, tx: &mut WriteTx, expected: u64) -> Result<Issued, ApiError> {
        let token = format!(
            "{}{}",
            prefix(self.kind())?,
            blake3::Hash::from_bytes(random_bytes()?).to_hex()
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
        mcp: bool,
    ) -> Result<(BTreeSet<String>, String), ApiError> {
        if self.revoked_at.is_some() || self.expires_at <= now {
            return Err(denied());
        }
        let issuer = account(tx, self.issuer)?.value;
        let Some(delegation) = &self.delegation else {
            let mut grants = session_grants(tx, &issuer, scope, now)?;
            if issuer.password_expires_at.is_none() {
                networks::discover(tx, &issuer, scope, &mut grants)?;
            }
            return Ok((grants, String::new()));
        };
        if issuer.state != AccountState::Active {
            return Err(denied());
        }
        let mut grants = roles::grants(tx, &issuer.assignments, scope)?;
        if !matches!(scope, Some(Scope::Network(_))) {
            grants.retain(|grant| !grant.starts_with("insights.") && !grant.starts_with("parts."));
        }
        // Player management is available only in an exact staff network scope.
        grants.retain(|grant| !grant.starts_with("players.") && !grant.starts_with("privacy."));
        // Staff may delegate these grants but only an explicitly scoped node
        // credential can discover or exercise them. Check the stored boundary
        // even when a caller supplies a network scope on the current request.
        if !scoped_node(delegation.kind, delegation.scope.as_ref()) {
            grants.retain(|grant| !node_grant(grant));
        }
        // The rights of a part belong to one network, and so does a token
        // that carries them.
        if !matches!(delegation.scope, Some(Scope::Network(_))) {
            grants.retain(|grant| builtin(grant));
        }
        // A local agent token cannot be presented as a scoped remote one.
        if (delegation.kind == TokenKind::Agent || delegation.scope.is_some())
            && delegation.scope.as_ref() != scope
        {
            return Err(forbidden());
        }
        grants.retain(|g| agent::delegable(g) && delegation.capabilities.contains(g));
        let mut policy_revision = String::new();
        if mcp || delegation.kind == TokenKind::Agent {
            policy_revision = agent::restrict(tx, scope, &mut grants)?;
        }
        if !mcp
            && delegation.kind == TokenKind::Api
            && delegation.capabilities.contains("network.read")
        {
            networks::discover(tx, &issuer, scope, &mut grants)?;
        }
        Ok((grants, policy_revision))
    }

    fn principal(
        &self,
        store: &Store,
        tx: &impl ReadTransaction,
        scope: Option<Scope>,
        now: Timestamp,
        mcp: bool,
    ) -> Result<Principal, ApiError> {
        let (grants, policy_revision) = self.grants(tx, scope.as_ref(), now, mcp)?;
        let mut principal = Principal::new(self.issuer.to_string(), grants);
        principal.scope = scope_key(scope.as_ref());
        let proof = Proof {
            store: store.clone(),
            id: self.id,
            generation: self.verifier,
            scope,
            policy_revision,
        };
        Ok(principal.authenticated(self.kind(), self.id, proof))
    }

    fn touch(&mut self, now: Timestamp) -> Result<(), ApiError> {
        self.last_used = Some(now);
        if self.delegation.is_none() {
            self.expires_at = expiry(now, IDLE)?.min(expiry(self.created_at, ABSOLUTE)?);
        }
        Ok(())
    }

    /// Whether the stored use is so old that this one has to be written.
    fn use_due(&self, now: Timestamp) -> bool {
        self.last_used
            .and_then(|last| now.duration_since(last))
            .is_none_or(|age| age >= USE_NOTED)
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
    policy_revision: String,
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
        let (grants, revision) = row.grants(
            tx,
            self.scope.as_ref(),
            Timestamp::now(),
            !self.policy_revision.is_empty(),
        )?;
        if self.policy_revision != revision || !grants.contains(capability) {
            return Err(forbidden());
        }
        Ok(())
    }
}

impl Authority for Proof {
    fn generation(&self) -> Option<String> {
        Some(generation(&self.generation))
    }

    fn policy_revision(&self) -> String {
        self.policy_revision.clone()
    }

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

impl atoll_ops::auth::PartAuthority for Authenticator {
    fn grants(
        &self,
        tx: &WriteTx,
        reviewer: &str,
        network: NetworkId,
    ) -> Result<BTreeSet<String>, ApiError> {
        let id = reviewer.parse().map_err(|_| forbidden())?;
        let row = tx.get(ACCOUNTS, &id)?.ok_or_else(forbidden)?;
        if row.value.state != AccountState::Active || row.value.password_expires_at.is_some() {
            return Err(forbidden());
        }
        let mut grants = staff_grants(tx, &row.value, Some(&Scope::Network(network)))?;
        if !grants.contains("parts.manage") {
            return Err(forbidden());
        }
        // A staff member can authorize verified game results for a service.
        // This does not let a token or an agent read the player directory.
        grants.retain(|grant| atoll_ops::auth::delegable(grant));
        Ok(grants)
    }

    fn withdraw(
        &self,
        tx: &mut WriteTx,
        network: NetworkId,
        rights: &BTreeSet<String>,
    ) -> Result<(), ApiError> {
        roles::withdraw(tx, rights)?;
        agent::withdraw(tx, network, rights)?;
        let scope = Some(Scope::Network(network));
        let mut tokens = Vec::new();
        tx.visit(CREDENTIALS, |id, mut row| {
            if let Some(delegation) = &mut row.value.delegation
                && delegation.scope == scope
                && !delegation.capabilities.is_disjoint(rights)
            {
                delegation
                    .capabilities
                    .retain(|grant| !rights.contains(grant));
                tokens.push((id, row));
            }
            Ok(())
        })?;
        for (id, row) in tokens {
            tx.put(CREDENTIALS, &id, &row.value, Some(row.version))?;
        }
        Ok(())
    }
}

impl atoll_ops::ReviewerAuthority for Authenticator {
    fn verify(
        &self,
        tx: &WriteTx,
        reviewer: &str,
        credential: TokenId,
        expected_generation: &str,
        scope: &str,
        capability: &str,
    ) -> Result<(), ApiError> {
        let session = tx.get(CREDENTIALS, &credential)?.ok_or_else(denied)?.value;
        if session.kind() != PrincipalKind::Staff
            || session.issuer.to_string() != reviewer
            || generation(&session.verifier) != expected_generation
        {
            return Err(denied());
        }
        let scope = parse_scope(scope)?;
        let (grants, _) = session.grants(tx, scope.as_ref(), Timestamp::now(), false)?;
        if !grants.contains(capability) {
            return Err(forbidden());
        }
        Ok(())
    }

    fn reaches(&self, principal: &Principal, scope: &str) -> BTreeSet<String> {
        let (Some(credential), Ok(scope)) = (principal.credential(), parse_scope(scope)) else {
            return BTreeSet::new();
        };
        self.store
            .read(|tx| {
                let row = tx.get(CREDENTIALS, &credential)?.ok_or_else(denied)?.value;
                if row.issuer.to_string() != principal.id
                    || row.kind() != principal.kind()
                    || principal.generation() != Some(generation(&row.verifier))
                {
                    return Ok(BTreeSet::new());
                }
                let agent = !principal.policy_revision().is_empty();
                let (grants, _) = row.grants(tx, scope.as_ref(), Timestamp::now(), agent)?;
                Ok(grants)
            })
            .unwrap_or_default()
    }
}

fn validate_format(secret: &str, kind: PrincipalKind) -> Result<(), ApiError> {
    let suffix = secret.strip_prefix(prefix(kind)?).ok_or_else(denied)?;
    if suffix.len() != 64 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(denied());
    }
    Ok(())
}

/// Check the intended audience and shape before forwarding an environment
/// value to an MCP host. Only the host can authenticate the credential.
pub fn looks_like_agent_token(secret: &str) -> bool {
    validate_format(secret, PrincipalKind::Agent).is_ok()
}

fn resolve(
    tx: &impl ReadTransaction,
    secret: &str,
    kind: PrincipalKind,
) -> Result<atoll_store::Record<Credential>, ApiError> {
    validate_format(secret, kind)?;
    let id = tx.get(BY_HASH, &lookup(secret))?.ok_or_else(denied)?.value;
    let row = tx.get(CREDENTIALS, &id)?.ok_or_else(denied)?;
    if !bool::from(row.value.verifier.ct_eq(&verifier(secret))) || row.value.kind() != kind {
        return Err(denied());
    }
    Ok(row)
}

impl Authenticator {
    /// Bind one installation-owned agent to this authenticator and its clones.
    /// The host supplies a private, persistent, randomly generated key. Only
    /// the stable token ID belongs in the node registration. Each launch of
    /// the control process gives the bundled node a fresh bearer.
    pub fn bind_local_node(
        &self,
        network: NetworkId,
        key: &[u8; 32],
    ) -> Result<(TokenId, String), ApiError> {
        let mut bytes = u128::from(network.into_ulid()).to_be_bytes();
        let digest = blake3::keyed_hash(key, &bytes);
        bytes[6..].copy_from_slice(&digest.as_bytes()[..10]);
        let id = TokenId::from_ulid(u128::from_be_bytes(bytes).into());
        let bearer = |nonce: &[u8; 32]| {
            let mut hash = blake3::Hasher::new_keyed(key);
            hash.update(b"atoll local node bearer v2");
            hash.update(&bytes);
            hash.update(nonce);
            format!("atl_node_{}", hash.finalize().to_hex())
        };
        // Keep only the public nonce and verifier so repeated setup with
        // the installation key works without retaining the bearer in proofs.
        let nonce = random_bytes()?;
        let binding = self.local_node.get_or_init(|| LocalNode {
            network,
            id,
            nonce,
            verifier: verifier(&bearer(&nonce)),
        });
        let token = bearer(&binding.nonce);
        if binding.network != network
            || binding.id != id
            || !bool::from(binding.verifier.ct_eq(&verifier(&token)))
        {
            return Err(crate::conflict("A different local node is already bound"));
        }
        Ok((id, token))
    }

    /// Resolve a bearer value or Studio session for a host-selected audience
    /// and resource. Successful session use slides the idle deadline up to 12h.
    pub fn authenticate(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Option<Scope>,
    ) -> Result<Principal, ApiError> {
        self.authenticate_for(credential, kind, scope, false)
            .map_err(|error| self.failure("auth.authenticate", OperationId::generate(), error))
    }

    /// Check the same audience, expiry, generation and grants for a write-free
    /// scan. Do not refresh credential usage or extend the session lifetime.
    pub fn authenticate_snapshot(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Option<Scope>,
    ) -> Result<Principal, ApiError> {
        self.snapshot(credential, kind, scope, false)
            .map_err(|error| self.failure("auth.authenticate", OperationId::generate(), error))
    }

    /// Authenticate a management request and correlate an early credential
    /// failure with the response trace. Remote agents require an exact scope.
    /// Snapshot reads do not refresh credential usage or session deadlines.
    /// A host with request limits checks those first, then [Self::note_use].
    pub fn authenticate_request(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Option<Scope>,
        request_id: OperationId,
        snapshot: bool,
    ) -> Result<Principal, ApiError> {
        let result = if kind == PrincipalKind::Agent && scope.is_none() {
            Err(denied())
        } else if snapshot {
            self.snapshot(credential, kind, scope, kind == PrincipalKind::Agent)
        } else {
            self.authenticate_for(credential, kind, scope, kind == PrincipalKind::Agent)
        };
        result.map_err(|error| {
            self.record_refusal(None, "auth.authenticate", request_id, error.code)
                .err()
                .unwrap_or(error)
        })
    }

    fn snapshot(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Option<Scope>,
        mcp: bool,
    ) -> Result<Principal, ApiError> {
        validate_scope(scope.as_ref())?;
        if kind == PrincipalKind::Node
            && let Some(local) = self.local_node.get()
            && bool::from(local.verifier.ct_eq(&verifier(credential)))
        {
            return local.principal(scope.as_ref());
        }
        self.store
            .read(|tx| {
                let row = resolve(tx, credential, kind)?;
                Ok(row
                    .value
                    .principal(&self.store, tx, scope, Timestamp::now(), mcp)?)
            })
            .map_err(Into::into)
    }

    fn authenticate_for(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Option<Scope>,
        mcp: bool,
    ) -> Result<Principal, ApiError> {
        let principal = self.snapshot(credential, kind, scope, mcp)?;
        self.note_use(&principal)?;
        Ok(principal)
    }

    /// Note that a credential was used, which also keeps its session alive.
    /// Call this once a request passed its limits. It writes at most once a
    /// minute for each credential, and nothing for one that has ended since.
    pub fn note_use(&self, principal: &Principal) -> Result<(), ApiError> {
        let Some(id) = principal.credential() else {
            return Ok(());
        };
        let due = |row: &Credential, now| {
            row.revoked_at.is_none() && row.expires_at > now && row.use_due(now)
        };
        if !self.store.read(|tx| {
            let row = tx.get(CREDENTIALS, &id)?;
            Ok(row.is_some_and(|row| due(&row.value, Timestamp::now())))
        })? {
            return Ok(());
        }
        self.store
            .write(|tx| {
                let now = Timestamp::now();
                if let Some(mut row) = tx.get(CREDENTIALS, &id)?
                    && due(&row.value, now)
                {
                    row.value.touch(now)?;
                    tx.put(CREDENTIALS, &id, &row.value, Some(row.version))?;
                }
                Ok(())
            })
            .map_err(Into::into)
    }

    /// Resolve a local MCP profile. Apply project policy even when the profile
    /// supplies a personal API credential, and never accept a staff session.
    pub fn authenticate_mcp(
        &self,
        credential: &str,
        kind: PrincipalKind,
        scope: Scope,
    ) -> Result<Principal, ApiError> {
        if !matches!(kind, PrincipalKind::Agent | PrincipalKind::Api) {
            return Err(self.failure("auth.authenticate", OperationId::generate(), denied()));
        }
        self.authenticate_for(credential, kind, Some(scope), true)
            .map_err(|error| self.failure("auth.authenticate", OperationId::generate(), error))
    }

    /// Authenticate the agent audience at the exact scope of a remote MCP request.
    /// Installation-wide credentials are never valid for this entry point.
    pub fn authenticate_agent(
        &self,
        credential: &str,
        scope: Scope,
    ) -> Result<Principal, ApiError> {
        self.authenticate_mcp(credential, PrincipalKind::Agent, scope)
    }

    /// Restore the original credential for trusted, persisted job work without
    /// extending its lifetime. Work that outlives its staff session runs with
    /// the current state and grants of the account instead. Never supply an
    /// owner from transport input.
    pub fn job_context(&self, owner: &atoll_ops::jobs::JobOwner) -> Result<Context, ApiError> {
        self.restore_job_owner(owner)
            .map_err(|error| self.failure("job.authenticate", OperationId::generate(), error))
    }

    fn restore_job_owner(&self, owner: &atoll_ops::jobs::JobOwner) -> Result<Context, ApiError> {
        if owner.kind == PrincipalKind::Local {
            return self.linked_job_context(owner);
        }
        let credential = owner.credential.ok_or_else(denied)?;
        let scope = parse_scope(&owner.scope)?;
        if owner.outlives_session {
            return self.restore_job_account(owner, credential, scope);
        }
        let principal = self.store.read(|tx| {
            let row = tx.get(CREDENTIALS, &credential)?.ok_or_else(denied)?.value;
            let principal = row.principal(
                &self.store,
                tx,
                scope,
                Timestamp::now(),
                !owner.policy_revision.is_empty(),
            )?;
            if !owner.matches(&principal) {
                return Err(denied().into());
            }
            Ok(principal)
        })?;
        Ok(self.context(principal))
    }

    fn restore_job_account(
        &self,
        owner: &atoll_ops::jobs::JobOwner,
        credential: TokenId,
        scope: Option<Scope>,
    ) -> Result<Context, ApiError> {
        if owner.kind != PrincipalKind::Staff {
            return Err(denied());
        }
        let proof = AccountProof {
            store: self.store.clone(),
            account: owner.subject.parse().map_err(|_| denied())?,
            scope,
            generation: owner.generation.clone(),
        };
        let grants = self.store.read(|tx| Ok(proof.grants(tx)?))?;
        let mut principal = Principal::new(owner.subject.clone(), grants);
        principal.scope = owner.scope.clone();
        let principal = principal.authenticated(PrincipalKind::Staff, credential, proof);
        if !owner.matches(&principal) {
            return Err(denied());
        }
        Ok(self.context(principal))
    }

    /// Replace a session secret atomically. Old bearer values and principals
    /// become invalid immediately. Rotation preserves the absolute deadline.
    pub fn rotate_session(&self, credential: &str) -> Result<Issued, ApiError> {
        let request_id = OperationId::generate();
        self.store
            .write(|tx| {
                let mut row = resolve(tx, credential, PrincipalKind::Staff)?;
                let now = Timestamp::now();
                row.value.grants(tx, None, now, false)?;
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

    /// Whether this session began with a temporary password and has to choose
    /// another one before the host does anything else for it.
    pub fn must_choose_password(&self, principal: &Principal) -> bool {
        principal.kind() == PrincipalKind::Staff && principal.allows(CHOOSE_PASSWORD)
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
            .map_err(|e| self.failure("auth.login", request_id, e.into()))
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
            let found = account(tx, id.value)?.value;
            if found.state != AccountState::Active || !passwords::usable(&found, Timestamp::now()) {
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
    let now = Timestamp::now();
    if row.value.state != AccountState::Active
        || !passwords::usable(&row.value, now)
        || tx
            .get(PASSWORDS, &verified.id)?
            .is_none_or(|hash| hash.version != verified.revision)
    {
        return Err(denied());
    }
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

fn end(tx: &mut WriteTx, selected: impl Fn(&Credential) -> bool) -> Result<(), ApiError> {
    let mut ids = Vec::new();
    tx.visit(CREDENTIALS, |id, row| {
        if row.value.revoked_at.is_none() && selected(&row.value) {
            ids.push(id);
        }
        Ok(())
    })?;
    for id in ids {
        revoke(tx, id)?;
    }
    Ok(())
}

/// End the selected staff sessions, by account and session. Tokens for
/// programs stay.
pub(super) fn end_sessions(
    tx: &mut WriteTx,
    selected: impl Fn(AccountId, TokenId) -> bool,
) -> Result<(), ApiError> {
    end(tx, |c| c.delegation.is_none() && selected(c.issuer, c.id))
}

pub(super) fn end_tokens(tx: &mut WriteTx, issuer: AccountId) -> Result<(), ApiError> {
    end(tx, |c| c.delegation.is_some() && c.issuer == issuer)
}

/// Give a session a new secret. A copy of the old one no longer signs anybody
/// in, and connections that were opened with it end.
pub(super) fn renew_session(tx: &mut WriteTx, id: TokenId) -> Result<Issued, ApiError> {
    let mut row = tx.get(CREDENTIALS, &id)?.ok_or_else(denied)?;
    remove_lookups(tx, |other| *other == id)?;
    row.value.issue(tx, row.version)
}

/// The names of this account's tokens that still work, oldest first.
pub(super) fn active_tokens(
    tx: &impl ReadTransaction,
    issuer: AccountId,
) -> Result<Vec<String>, ApiError> {
    let now = Timestamp::now();
    let mut active = Vec::new();
    for id in tx
        .get(INVENTORY, &issuer)?
        .map(|r| r.value)
        .unwrap_or_default()
    {
        let Some(row) = tx.get(CREDENTIALS, &id)? else {
            continue;
        };
        if row.value.revoked_at.is_none()
            && row.value.expires_at > now
            && let Some(delegation) = row.value.delegation
        {
            active.push(delegation.label);
        }
    }
    Ok(active)
}

/// The caller's own signed-in session. Work that outlives its session and
/// delegated credentials have none.
pub(super) fn live_session(
    tx: &impl ReadTransaction,
    principal: &Principal,
    account: AccountId,
) -> Result<TokenId, ApiError> {
    let id = principal.credential().ok_or_else(denied)?;
    let row = tx.get(CREDENTIALS, &id)?.ok_or_else(denied)?.value;
    if row.issuer != account
        || row.delegation.is_some()
        || principal.generation() != Some(generation(&row.verifier))
    {
        return Err(denied());
    }
    row.grants(tx, None, Timestamp::now(), false)?;
    Ok(id)
}

// Lookup hashes are independent of verification hashes, so operations by
// credential ID must find the matching entries without the old bearer.
fn remove_lookups(tx: &mut WriteTx, selected: impl Fn(&TokenId) -> bool) -> Result<(), ApiError> {
    let mut hashes = Vec::new();
    tx.visit(BY_HASH, |hash, row| {
        if selected(&row.value) {
            hashes.push((hash, row.version));
        }
        Ok(())
    })?;
    for (hash, version) in hashes {
        tx.delete(BY_HASH, &hash, Some(version))?;
    }
    Ok(())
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
        let mut grants = roles::grants(state, &row.value.assignments, input.scope.as_ref())?;
        let policy = if input.kind == TokenKind::Agent {
            Some(agent::restrict(state, input.scope.as_ref(), &mut grants)?)
        } else {
            None
        };
        if !input.capabilities.is_subset(&grants)
            || input.capabilities.iter().any(|grant| {
                !agent::delegable(grant)
                    || (node_grant(grant) && !scoped_node(input.kind, input.scope.as_ref()))
            })
        {
            return Err(forbidden());
        }
        if !matches!(input.scope, Some(Scope::Network(_)))
            && !input.capabilities.iter().all(|grant| builtin(grant))
        {
            return Err(invalid(
                "Choose one network for a token with the rights of a part",
            ));
        }
        Ok(preview(
            issuer,
            json!({"issuer":row.version, "agent_policy":policy}),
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

impl Change<RotateToken> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &RotateToken,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let issuer = global_staff(ctx)?;
        let token = state
            .get(CREDENTIALS, &input.token_id)?
            .filter(|row| row.value.issuer == issuer)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown token"))?
            .value;
        let delegation = token
            .delegation
            .as_ref()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown token"))?;
        let now = Timestamp::now();
        if token.revoked_at.is_some() || token.expires_at <= now {
            return Err(crate::conflict("Only active tokens can be rotated"));
        }
        let (grants, policy) = token.grants(state, delegation.scope.as_ref(), now, false)?;
        if !delegation.capabilities.is_subset(&grants) {
            return Err(forbidden());
        }
        // A live node keeps polling between plan and apply. Pin the bearer
        // generation, which changes on rotation but stays stable on use.
        let mut plan = preview(
            token.id,
            json!({"generation":generation(&token.verifier), "agent_policy":policy}),
            json!({
                "kind":delegation.kind, "scope":delegation.scope,
                "capabilities":delegation.capabilities, "expires_at":token.expires_at,
            }),
        );
        plan.impact.warnings.push(
            "The old token stops working immediately. Reconnect with the replacement.".into(),
        );
        Ok(plan)
    }

    fn apply(&self, _: &Context, input: RotateToken, tx: &mut WriteTx) -> Result<Issued, ApiError> {
        let mut row = tx.get(CREDENTIALS, &input.token_id)?.ok_or_else(denied)?;
        remove_lookups(tx, |id| *id == input.token_id)?;
        row.value.last_used = None;
        row.value.issue(tx, row.version)
    }

    fn target(output: &Issued) -> String {
        output.id.to_string()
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
    fn part_grants_follow_the_reviewers_live_network_roles() -> atoll_store::Result<()> {
        use crate::{Assignment, Role};
        use atoll_ops::auth::PartAuthority;
        use std::sync::Arc;

        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let auth = Authenticator::new(store.clone());
        let network = NetworkId::generate();
        let id = AccountId::generate();
        let reviewer = id.to_string();
        let mut person = Account {
            id,
            handle: "installer".into(),
            display_name: "Installer".into(),
            state: AccountState::Active,
            created_at: Timestamp::now(),
            last_login: None,
            assignments: vec![Assignment {
                role: "admin".into(),
                scope: Some(Scope::Network(network)),
            }],
            password_expires_at: None,
            password_made_by: None,
        };
        // The worker needs no live staff session and reads from its own writer.
        let context = auth.context(Principal::new("worker", ["system.read"]));
        let authority = context.service::<Arc<dyn PartAuthority>>()?;
        store.write(|tx| {
            tx.put(ACCOUNTS, &id, &person, Some(0))?;
            let grants = authority.grants(tx, &reviewer, network)?;
            for grant in [
                "parts.read",
                "parts.manage",
                "interactions.read",
                "messages.send",
                "events.publish",
                "rewards.settle",
            ] {
                assert!(grants.contains(grant), "{grant}");
            }
            assert!(!grants.contains("players.read"));
            person.assignments.push(Assignment {
                role: "supporter".into(),
                scope: Some(Scope::Network(network)),
            });
            tx.put(ACCOUNTS, &id, &person, None)?;
            assert!(
                authority
                    .grants(tx, &reviewer, network)?
                    .contains("players.read")
            );
            assert!(!agent::delegable("players.read"));
            assert!(!grants.contains("plans.approve"));
            assert!(!grants.contains("auth.logout"));
            assert!(authority.grants(tx, "", network).is_err());
            assert!(
                authority
                    .grants(tx, &reviewer, NetworkId::generate())
                    .is_err()
            );

            let restricted = Role {
                name: "installer".into(),
                capabilities: BTreeSet::from(["parts.manage".into()]),
            };
            roles::insert(tx, &restricted)?;
            person.assignments[0].role = restricted.name;
            tx.put(ACCOUNTS, &id, &person, None)?;
            assert!(
                !authority
                    .grants(tx, &reviewer, network)?
                    .contains("rewards.settle")
            );
            person.state = AccountState::Disabled;
            tx.put(ACCOUNTS, &id, &person, None)?;
            assert!(authority.grants(tx, &reviewer, network).is_err());
            person.state = AccountState::Active;
            person.assignments.clear();
            tx.put(ACCOUNTS, &id, &person, None)?;
            assert!(authority.grants(tx, &reviewer, network).is_err());
            tx.delete(ACCOUNTS, &id, None)?;
            assert!(authority.grants(tx, &reviewer, network).is_err());
            Ok(())
        })
    }

    #[test]
    fn bundled_node_cannot_cross_networks_or_use_staff_operations() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let network = NetworkId::generate();
        let scope = Some(Scope::Network(network));
        let mut key = [0; 32];
        getrandom::fill(&mut key).unwrap();
        let (id, token) = auth.bind_local_node(network, &key).unwrap();
        let (same_id, same_token) = auth.clone().bind_local_node(network, &key).unwrap();
        assert_eq!(same_id, id);
        assert!(same_token == token);
        assert!(!auth.owner_exists().unwrap());
        let mut principal = auth
            .clone()
            .authenticate(&token, PrincipalKind::Node, scope.clone())
            .unwrap();
        assert_eq!(principal.credential(), Some(id));
        assert!(principal.allows(NODE_ASSIGNMENTS));
        assert!(principal.allows(NODE_REPORT));
        assert!(!principal.allows("network.write"));
        principal.scope = "local".into();
        assert!(!principal.allows(NODE_REPORT));
        assert!(
            auth.authenticate(&token, PrincipalKind::Node, None)
                .is_err()
        );
        assert!(
            auth.authenticate(&token, PrincipalKind::Api, scope.clone())
                .is_err()
        );
        let other = NetworkId::generate();
        assert!(
            auth.authenticate(&token, PrincipalKind::Node, Some(Scope::Network(other)))
                .is_err()
        );
        assert!(auth.bind_local_node(other, &key).is_err());
        let standalone = Authenticator::new(store);
        assert!(
            standalone
                .authenticate(&token, PrincipalKind::Node, scope.clone())
                .is_err()
        );
        let (restored, replacement) = standalone.bind_local_node(network, &key).unwrap();
        assert_eq!(restored, id);
        assert!(
            standalone
                .authenticate(&token, PrincipalKind::Node, scope.clone())
                .is_err()
        );
        assert!(
            standalone
                .authenticate(&replacement, PrincipalKind::Node, scope)
                .unwrap()
                .allows(NODE_ASSIGNMENTS)
        );
    }

    #[test]
    fn a_use_is_written_once_a_minute_and_never_for_an_unknown_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let login = auth.login("owner", &password, "fixture").unwrap();
        let version = || {
            let row = store.read(|tx| tx.get(CREDENTIALS, &login.id));
            row.unwrap().unwrap().version
        };
        let authenticate = |token: &str| auth.authenticate(token, PrincipalKind::Staff, None);
        let issued = version();
        let principal = authenticate(&login.token).unwrap();
        assert_eq!(version(), issued + 1);
        for _ in 0..3 {
            authenticate(&login.token).unwrap();
        }
        assert_eq!(version(), issued + 1);
        // A minute later the next use counts again and keeps the session alive.
        let long_ago = Timestamp::now().checked_sub(USE_NOTED).unwrap();
        store
            .write(|tx| {
                let mut row = tx.get(CREDENTIALS, &login.id)?.unwrap().value;
                row.touch(long_ago)?;
                tx.put(CREDENTIALS, &login.id, &row, None)
            })
            .unwrap();
        auth.note_use(&principal).unwrap();
        assert_eq!(version(), issued + 3);

        // While somebody else holds the writer, an invented token is refused.
        let invented = format!(
            "{}{}",
            prefix(PrincipalKind::Staff).unwrap(),
            "0".repeat(64)
        );
        store
            .write(|_| {
                let refused = auth.snapshot(&invented, PrincipalKind::Staff, None, false);
                assert_eq!(refused.err().unwrap().code, ErrorCode::Unauthorized);
                Ok(())
            })
            .unwrap();
    }

    /// The host writes a use after the request was let in. A new password can
    /// come in between.
    #[test]
    fn a_late_use_brings_no_session_back_that_a_new_password_ended() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = || OperationId::generate().to_string();
        let first = password();
        auth.bootstrap("owner", "Owner", &first).unwrap();
        let login = auth.login("owner", &first, "fixture").unwrap();
        let session = || auth.snapshot(&login.token, PrincipalKind::Staff, None, false);
        let principal = session().unwrap();
        let ended = store
            .write(|tx| {
                let mut row = tx.get(CREDENTIALS, &login.id)?.unwrap().value;
                row.touch(Timestamp::now().checked_sub(USE_NOTED).unwrap())?;
                tx.put(CREDENTIALS, &login.id, &row, None)
            })
            .and_then(|_| {
                auth.reset_password("owner", &password()).unwrap();
                store.read(|tx| tx.get(CREDENTIALS, &login.id))
            })
            .unwrap()
            .unwrap();
        assert!(ended.value.revoked_at.is_some());
        auth.note_use(&principal).unwrap();
        let row = store.read(|tx| tx.get(CREDENTIALS, &login.id)).unwrap();
        assert_eq!(row.unwrap().version, ended.version);
        assert_eq!(session().err().unwrap().code, ErrorCode::Unauthorized);
    }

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
                    credential.grants(tx, None, end, false).unwrap_err().code,
                    ErrorCode::Unauthorized
                );
                Ok(())
            })
            .unwrap();
    }
}
