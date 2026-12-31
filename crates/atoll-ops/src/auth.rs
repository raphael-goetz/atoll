//! Identity operation contracts. The host supplies the implementing service
//! through the request context. Passwords and one-time secrets have no Debug impl.

use std::{collections::BTreeSet, marker::PhantomData};

use atoll_store::{ReadTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, Page, Timestamp, TokenId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk,
    audit::{AuditExport, AuditQuery, AuditRow},
};

pub use atoll_types::Scope;

/// Rights to contact private hosts are installation-owner duties.
pub fn private_target(grant: &str) -> bool {
    matches!(grant, "webhooks.private" | "assistant.private")
}

/// Whether a right is one of Atoll. Any other one belongs to an installed
/// part and exists only in the networks that have this part.
pub fn builtin(grant: &str) -> bool {
    atoll_part::reserved(grant)
}

/// Upper bound for an API or agent credential, before the audience, scope,
/// issuer and policy checks. A credential cannot authorize another person.
pub fn credential_delegable(grant: &str) -> bool {
    !(grant.starts_with("auth.")
        || grant.starts_with("audit.")
        || grant.starts_with("privacy.")
        || grant.starts_with("players.")
        || private_target(grant)
        || matches!(
            grant,
            // Directory access follows the live network.read ceiling of a
            // personal API token. It cannot be delegated on its own.
            crate::build::MAPS_AUDIT
                | crate::context::PICTURE_SETTINGS
                | "cms.audit"
                | "ops.production"
                | "plans.approve"
                | "discord.manage"
                | "network.discover"
        ))
}

/// Upper bound on the rights a staff member may give a part. Staff can
/// authorize verified game results but cannot delegate a node identity.
/// An owner of the network holds every right that passes.
pub fn delegable(grant: &str) -> bool {
    grant == "players.read"
        || (credential_delegable(grant)
            // Backups cover the whole installation. Linked players hold the
            // social rights for themselves, and nobody holds the last one.
            && !grant.starts_with("backups.")
            && !matches!(
                grant,
                crate::control::NODE_ASSIGNMENTS
                    | crate::control::NODE_REPORT
                    | "social.read"
                    | "social.write"
                    | "operations.call"
            ))
}

/// Authority of the staff member who confirmed a part's installation.
/// The requester's token and the confirmation session grant no lasting access.
pub trait PartAuthority: Send + Sync + 'static {
    /// Resolve the installer's current ceiling in the transaction that will
    /// apply the part's effects. Take the reviewer from the verified approval
    /// or the installation record, never from a caller's input.
    fn grants(
        &self,
        tx: &WriteTx,
        reviewer: &str,
        network: NetworkId,
    ) -> Result<BTreeSet<String>, ApiError>;

    /// Delete what was given under the names of rights that no longer exist
    /// in this network. Their part is gone or stopped defining them. Another
    /// part may use the same names from this transaction on.
    fn withdraw(
        &self,
        tx: &mut WriteTx,
        network: NetworkId,
        rights: &BTreeSet<String>,
    ) -> Result<(), ApiError>;
}

/// Named, immutable set of exact capabilities.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Role {
    /// Unique role name.
    pub name: String,
    /// Dotted operation grants.
    pub capabilities: BTreeSet<String>,
}

/// Grant a named role at one boundary.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    /// Built-in or custom role.
    pub role: String,
    /// Omit for an installation-wide assignment.
    pub scope: Option<Scope>,
}

/// Staff sign-in state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    /// Staff may authenticate.
    Active,
    /// All credentials are invalid.
    Disabled,
}

/// Staff directory entry. Excludes all credential material.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
pub struct Account {
    /// Stable identity.
    pub id: AccountId,
    /// Canonical login name.
    pub handle: String,
    /// Staff-facing name.
    pub display_name: String,
    /// Whether credentials are usable.
    pub state: AccountState,
    /// First creation time.
    pub created_at: Timestamp,
    /// Last successful login.
    pub last_login: Option<Timestamp>,
    /// Current role grants.
    pub assignments: Vec<Assignment>,
    /// Set while somebody else has given this person their password. It signs
    /// them in until this time, and only to choose a password of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_expires_at: Option<Timestamp>,
    /// Who gave them this password and can sign in with it as well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_made_by: Option<AccountId>,
}

/// Password exchange. The source is always supplied by the transport.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Login {
    /// Staff handle.
    pub handle: String,
    /// Login secret.
    pub password: String,
    /// Optional proof for the installation's second-factor policy.
    pub second_factor: Option<String>,
}

/// Staff account setup.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateAccount {
    /// Unique login name.
    pub handle: String,
    /// Name shown in staff tools.
    pub display_name: String,
    /// Temporary secret. It works for 7 days, and the first sign-in asks for
    /// a new one.
    pub password: String,
}

/// Replace the caller's own password. Only the signed-in session itself may.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChangePassword {
    /// The password that works now.
    pub current_password: String,
    /// The password that replaces it.
    pub new_password: String,
}

/// Give somebody else a new temporary password.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResetPassword {
    /// Staff identity.
    pub account_id: AccountId,
    /// Temporary secret. It works for 7 days, and the next sign-in asks for a
    /// new one.
    pub password: String,
}

/// Let a disabled account sign in again, always with a new password.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnableAccount {
    /// Staff identity.
    pub account_id: AccountId,
    /// Temporary secret. It works for 7 days, and the next sign-in asks for a
    /// new one.
    pub password: String,
}

/// Select the account to disable.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DisableAccount {
    /// Staff identity.
    pub account_id: AccountId,
}

/// Change one role assignment.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssignRole {
    /// Staff identity.
    pub account_id: AccountId,
    /// Role to grant or remove.
    pub role: String,
    /// Exact boundary of this grant.
    pub scope: Option<Scope>,
    /// Remove the matching assignment instead of adding it.
    #[serde(default)]
    pub remove: bool,
}

/// Permitted machine credential audiences. Sessions are issued only by login.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    /// Personal API client.
    Api,
    /// Node process.
    Node,
    /// Game server process.
    Server,
    /// Delegated MCP client.
    Agent,
}

/// Exact delegation request. No implicit capabilities are added.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateToken {
    /// Required credential audience.
    pub kind: TokenKind,
    /// Operator-facing description.
    pub label: String,
    /// Requested subset of the issuer's current grants.
    pub capabilities: BTreeSet<String>,
    /// Exact scope. Omit for installation-wide use.
    pub scope: Option<Scope>,
    /// Explicit expiry.
    pub expires_at: Timestamp,
}

/// Safe inventory entry without the secret or its hash.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
pub struct TokenInfo {
    /// Credential reference.
    pub id: TokenId,
    /// Staff member who delegated access.
    pub issuer: AccountId,
    /// Intended audience.
    pub kind: TokenKind,
    /// Operator-facing description.
    pub label: String,
    /// Maximum delegated grants, further limited by live policy.
    pub capabilities: BTreeSet<String>,
    /// Resource restriction.
    pub scope: Option<Scope>,
    /// Time of issue.
    pub created_at: Timestamp,
    /// Expiry instant.
    pub expires_at: Timestamp,
    /// Last successful authentication.
    pub last_used: Option<Timestamp>,
    /// Explicit revocation time.
    pub revoked_at: Option<Timestamp>,
}

/// Credential returned exactly once.
#[derive(Serialize, JsonSchema)]
pub struct Issued {
    /// Non-secret reference for auditing and revocation.
    pub id: TokenId,
    /// Staff subject.
    pub account_id: AccountId,
    /// Bearer secret. Never log or cache in a receipt.
    pub token: String,
    /// Current lifetime boundary.
    pub expires_at: Timestamp,
}

/// Revoke a personal or service token.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RevokeToken {
    /// Non-secret credential reference.
    pub token_id: TokenId,
}

/// Replace the bearer of an active delegation without changing its identity.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RotateToken {
    /// Non-secret credential reference from the issuer's token list.
    pub token_id: TokenId,
}

/// Inspect the installation's or a single scope's agent capability ceiling.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetAgentPolicy {
    /// Omit for the installation-wide ceiling.
    pub scope: Option<Scope>,
}

/// An exact allowlist can only narrow the grants available to an agent.
#[derive(Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentRules {
    /// Keep the enclosing policy and built-in restrictions.
    #[default]
    Inherit,
    /// Deny all grants outside this set. An empty set disables agent access.
    Allow(BTreeSet<String>),
}

/// Replace the agent capability ceiling at one boundary.
#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentPolicy {
    /// Omit to restrict every agent in this installation.
    pub scope: Option<Scope>,
    /// Explicit rule. Omitting this field never resets a policy.
    pub rules: AgentRules,
}

macro_rules! empty {
    ($($name:ident),*) => {$(
        #[doc = concat!("No arguments for ", stringify!($name), ".")]
        #[derive(Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        pub struct $name {}
    )*};
}
empty!(
    Logout,
    ListAccounts,
    ListTokens,
    NetworkDirectory,
    SupportResponders,
    ModerationCandidates
);

/// A staff member eligible for the selected action in this network.
#[derive(Serialize, JsonSchema)]
pub struct StaffChoice {
    /// Opaque reference for the assignment or limits form.
    pub id: AccountId,
    /// Staff-facing name.
    pub display_name: String,
}

/// Inspect roles or ask which ones you can give.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRoles {
    /// Omit to inspect every role. Otherwise each role shows the rights that
    /// it gives there.
    pub assignable: Option<RoleSelection>,
}

/// Where and to whom a role would be given.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoleSelection {
    /// Omit for a role across the installation.
    pub network: Option<NetworkId>,
    /// Omit for a new invitation.
    pub account_id: Option<AccountId>,
}

/// A choice in the caller's network directory. Budgets require a scoped read.
#[derive(Serialize, JsonSchema)]
pub struct NetworkName {
    /// Opaque ID for selecting this network.
    pub id: NetworkId,
    /// Name chosen by the operator.
    pub name: String,
}

/// Input and output contract of a registered identity operation.
pub trait Contract: DeserializeOwned + JsonSchema + Send + 'static {
    /// Wire result.
    type Output: Serialize + JsonSchema + Send + 'static;
    /// Stable name.
    const NAME: &'static str;
    /// Description for discovery.
    const SUMMARY: &'static str;
    /// Required grant.
    const CAPABILITY: &'static str;
    /// Highest possible effect.
    const RISK: Risk;
    /// Contains a password.
    const SENSITIVE: bool = false;
    /// Returns a non-replayable secret.
    const ONE_TIME: bool = false;
    /// Changes permissions and requires a staff confirmation.
    const CONFIRM: bool = false;
    /// Only this subject may receive events about their own credentials.
    const PRIVATE_EVENTS: bool = false;
    /// Keep a private change in the audit log alone.
    const AUDIT_ONLY: bool = false;
}

macro_rules! contract {
    ($input:ty, $output:ty, $name:literal, $cap:literal, $risk:ident, $summary:literal $(, $flag:ident)*) => {
        impl Contract for $input {
            type Output = $output;
            const NAME: &'static str = $name;
            const CAPABILITY: &'static str = $cap;
            const RISK: Risk = Risk::$risk;
            const SUMMARY: &'static str = $summary;
            $(const $flag: bool = true;)*
        }
    };
}

contract!(
    Login,
    Issued,
    "auth.login",
    "auth.login",
    Write,
    "Verify staff credentials and issue a session once",
    SENSITIVE,
    ONE_TIME
);
contract!(
    Logout,
    TokenId,
    "auth.logout",
    "auth.logout",
    Write,
    "Revoke the current staff session",
    PRIVATE_EVENTS
);
contract!(
    CreateAccount,
    AccountId,
    "account.create",
    "auth.admin",
    Write,
    "Create a staff account without any assigned roles",
    SENSITIVE,
    CONFIRM
);
contract!(
    ChangePassword,
    Issued,
    "account.password.change",
    "auth.password",
    Write,
    "Change your own password, end your other sessions and give this one a new secret",
    SENSITIVE,
    ONE_TIME,
    PRIVATE_EVENTS,
    CONFIRM
);
contract!(
    ResetPassword,
    AccountId,
    "account.password.reset",
    "auth.admin",
    Write,
    "Give somebody a temporary password and end their sessions",
    SENSITIVE,
    CONFIRM
);
contract!(
    EnableAccount,
    AccountId,
    "account.enable",
    "auth.admin",
    Write,
    "Let a disabled staff account sign in again with a temporary password",
    SENSITIVE,
    CONFIRM
);
contract!(
    SupportResponders,
    Vec<StaffChoice>,
    "support.responders",
    "support.assign",
    Read,
    "List staff who can answer conversations in this network"
);
contract!(
    ModerationCandidates,
    Vec<StaffChoice>,
    "moderation.staff.candidates",
    "moderation.staff",
    Read,
    "List other staff who can issue sanctions in this network, to set their limits"
);
contract!(
    NetworkDirectory,
    Vec<NetworkName>,
    "network.directory",
    "network.discover",
    Read,
    "List only the IDs and names of networks this credential can read"
);
contract!(
    ListAccounts,
    Vec<Account>,
    "account.list",
    "auth.admin",
    Read,
    "Inspect staff accounts and role assignments"
);
contract!(
    DisableAccount,
    AccountId,
    "account.disable",
    "auth.admin",
    Destructive,
    "Disable a staff account and invalidate its credentials"
);
contract!(
    ListRoles,
    Vec<Role>,
    "role.list",
    "auth.admin",
    Read,
    "Inspect built-in and custom roles"
);
contract!(
    Role,
    String,
    "role.create",
    "auth.admin",
    Write,
    "Define an immutable custom role",
    CONFIRM
);
contract!(
    AssignRole,
    AccountId,
    "role.assign",
    "auth.admin",
    Write,
    "Grant or remove one role in the specified scope",
    CONFIRM
);
contract!(
    CreateToken,
    Issued,
    "token.create",
    "auth.tokens",
    Write,
    "Issue a scoped credential once",
    PRIVATE_EVENTS,
    ONE_TIME,
    CONFIRM
);
contract!(
    ListTokens,
    Vec<TokenInfo>,
    "token.list",
    "auth.tokens",
    Read,
    "List your delegated credentials without their secrets"
);
contract!(
    RevokeToken,
    TokenId,
    "token.revoke",
    "auth.tokens",
    Write,
    "Revoke one of your credentials immediately",
    PRIVATE_EVENTS,
    CONFIRM
);
contract!(
    RotateToken,
    Issued,
    "token.rotate",
    "auth.tokens",
    Write,
    "Rotate your token and show the replacement once, keeping its ID, scope, grants and expiry",
    PRIVATE_EVENTS,
    AUDIT_ONLY,
    ONE_TIME,
    CONFIRM
);
contract!(
    AuditQuery,
    Page<AuditRow>,
    "audit.query",
    "audit.read",
    Read,
    "Inspect a filtered page of redacted audit events"
);
contract!(
    AuditExport,
    Page<AuditRow>,
    "audit.export",
    "audit.export",
    Read,
    "Export a filtered page of redacted audit events as JSON"
);
contract!(
    GetAgentPolicy,
    AgentPolicy,
    "agent.policy.get",
    "auth.agent_policy",
    Read,
    "Inspect the agent capability ceiling at one boundary"
);
contract!(
    AgentPolicy,
    AgentPolicy,
    "agent.policy.set",
    "auth.agent_policy",
    Write,
    "Replace the agent capability ceiling and invalidate affected plans",
    CONFIRM
);

/// Domain implementation of a privileged read.
pub trait Query<I: Contract>: Send + Sync + 'static {
    /// Read authorized data on a blocking worker.
    fn query(&self, ctx: &Context, input: I) -> Result<I::Output, ApiError>;

    /// Recheck result-dependent permissions in the final audit transaction.
    fn read_check(_: &I::Output) -> Option<crate::ReadCheck> {
        None
    }
}

/// Domain implementation of a management mutation.
pub trait Change<I: Contract>: Send + Sync + 'static {
    /// Perform expensive work on apply before taking the write lock.
    fn prepare(&self, ctx: &Context, _: &I) -> Result<Context, ApiError> {
        Ok(ctx.clone())
    }
    /// Inspect live policy and revisions on the supplied snapshot.
    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError>;
    /// Stage the verified change only in this transaction.
    fn apply(&self, ctx: &Context, input: I, tx: &mut WriteTx) -> Result<I::Output, ApiError>;
    /// Opaque identifier to retain in the audit history.
    fn target(output: &I::Output) -> String;
}

struct Handler<S, I>(PhantomData<fn() -> (S, I)>);

impl<S: 'static, I: Contract> Operation for Handler<S, I> {
    type Input = I;
    type Output = I::Output;
    const NAME: &'static str = I::NAME;
    const SUMMARY: &'static str = I::SUMMARY;
    const DESCRIPTION: &'static str = I::SUMMARY;
    const CAPABILITY: &'static str = I::CAPABILITY;
    const RISK: Risk = I::RISK;
    const IDEMPOTENT: bool = matches!(I::RISK, Risk::Read);
}

impl<S: Query<I>, I: Contract> ReadOperation for Handler<S, I> {
    fn read_check(output: &I::Output) -> Option<crate::ReadCheck> {
        S::read_check(output)
    }

    async fn execute(&self, ctx: &Context, input: I) -> Result<I::Output, ApiError> {
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || ctx.service::<S>()?.query(&ctx, input))
            .await
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Identity worker stopped"))?
    }
}

impl<S: Change<I>, I: Contract> Mutation for Handler<S, I> {
    const SENSITIVE_INPUT: bool = I::SENSITIVE;
    const ONE_TIME_OUTPUT: bool = I::ONE_TIME;
    const HUMAN_CONFIRMATION: bool = I::CONFIRM;
    const PRIVATE_EVENTS: bool = I::PRIVATE_EVENTS;
    const DOMAIN_EVENT_ONLY: bool = I::AUDIT_ONLY;
    fn prepare(&self, ctx: &Context, input: &I) -> Result<Context, ApiError> {
        ctx.service::<S>()?.prepare(ctx, input)
    }
    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        ctx.service::<S>()?.preview(ctx, input, state)
    }
    fn apply(&self, ctx: &Context, input: I, tx: &mut WriteTx) -> Result<I::Output, ApiError> {
        ctx.service::<S>()?.apply(ctx, input, tx)
    }
    fn audit_target(output: &I::Output, _: &Impact) -> String {
        S::target(output)
    }
}

/// Install the typed operations against the host's identity implementation.
pub fn register<S>(registry: &mut Registry) -> Result<(), RegistrationError>
where
    S: Query<ListAccounts>
        + Query<NetworkDirectory>
        + Query<SupportResponders>
        + Query<ModerationCandidates>
        + Query<ListRoles>
        + Query<ListTokens>
        + Query<AuditQuery>
        + Change<Login>
        + Change<Logout>
        + Change<CreateAccount>
        + Change<ChangePassword>
        + Change<ResetPassword>
        + Change<EnableAccount>
        + Change<DisableAccount>
        + Change<AssignRole>
        + Change<Role>
        + Change<CreateToken>
        + Change<RotateToken>
        + Change<RevokeToken>,
{
    registry.register_read(Handler::<S, ListAccounts>(PhantomData))?;
    registry.register_read_hidden(Handler::<S, NetworkDirectory>(PhantomData), None)?;
    registry.register_read_hidden(Handler::<S, SupportResponders>(PhantomData), None)?;
    registry.register_read_hidden(Handler::<S, ModerationCandidates>(PhantomData), None)?;
    registry.register_read(Handler::<S, ListRoles>(PhantomData))?;
    registry.register_read(Handler::<S, ListTokens>(PhantomData))?;
    registry.register_read(Handler::<S, AuditQuery>(PhantomData))?;
    registry.register_mutation(Handler::<S, Login>(PhantomData))?;
    registry.register_mutation(Handler::<S, Logout>(PhantomData))?;
    registry.register_mutation(Handler::<S, CreateAccount>(PhantomData))?;
    registry.register_mutation(Handler::<S, ChangePassword>(PhantomData))?;
    registry.register_mutation(Handler::<S, ResetPassword>(PhantomData))?;
    registry.register_mutation(Handler::<S, EnableAccount>(PhantomData))?;
    registry.register_mutation(Handler::<S, DisableAccount>(PhantomData))?;
    registry.register_mutation(Handler::<S, AssignRole>(PhantomData))?;
    registry.register_mutation(Handler::<S, Role>(PhantomData))?;
    registry.register_mutation(Handler::<S, CreateToken>(PhantomData))?;
    registry.register_mutation(Handler::<S, RotateToken>(PhantomData))?;
    registry.register_mutation(Handler::<S, RevokeToken>(PhantomData))
}

/// Add agent policy management without changing the existing identity service contract.
pub fn register_agent_policy<S>(registry: &mut Registry) -> Result<(), RegistrationError>
where
    S: Query<GetAgentPolicy> + Change<AgentPolicy>,
{
    registry.register_read(Handler::<S, GetAgentPolicy>(PhantomData))?;
    registry.register_mutation(Handler::<S, AgentPolicy>(PhantomData))
}

/// Install export separately from inspection, with its own authority on every page.
pub fn register_audit_export<S: Query<AuditExport>>(
    registry: &mut Registry,
) -> Result<(), RegistrationError> {
    registry.register_read(Handler::<S, AuditExport>(PhantomData))
}
