//! The moderation staff directory: ranks, scopes, kinds and durations per
//! account and network. Live grants decide *whether* someone moderates; the
//! directory only narrows *how far*. Accounts holding `moderation.staff`
//! manage the directory and act with the manager limits themselves.

use std::sync::Arc;

use atoll_moderation::{
    cases,
    decisions::{self, Actor, Managers, RoleLimits, StaffDirectory},
};
use atoll_store::{ReadTransaction, Storage, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, Timestamp};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Context, Impact, Mutation, Operation, Preview, PrincipalKind, ReadOperation, RegistrationError,
    Registry, Risk, WriteServices, encode,
};

/// Grant to read and change the directory. The built-in admin and owner roles carry it.
pub const MANAGE: &str = "moderation.staff";

/// Staff accounts of the installation, for input checks. The identity service
/// installs it in every context it builds.
pub trait StaffAccounts: Send + Sync + 'static {
    /// Whether this staff account exists.
    fn known(&self, account: AccountId) -> Result<bool, ApiError>;

    /// Login and display name of the account, so that callers can remove them
    /// from text. `None` for an unknown account, such as an erased one. Never
    /// show the result.
    fn names(&self, account: AccountId) -> Result<Option<Vec<String>>, ApiError>;

    /// Whether this account is active and holds both `moderation.read` and
    /// `moderation.sanction` in the network. Handling a case needs the first,
    /// deciding it or its appeal the second.
    fn moderates(&self, network: NetworkId, account: AccountId) -> Result<bool, ApiError>;

    /// Whether this account is active, has no temporary password and holds both
    /// `support.read` and `support.respond` in the network, so that it can own
    /// a conversation.
    fn supports(&self, network: NetworkId, account: AccountId) -> Result<bool, ApiError>;
}

const PERMANENT: &str = "moderation.permanent";

/// Whether the requester has the rights that let an owner take back a decision
/// of their own: over the limits of the staff and over sanctions without an
/// end. Administrators hold only the first.
pub(crate) fn owner(ctx: &Context) -> bool {
    [MANAGE, PERMANENT]
        .iter()
        .all(|grant| ctx.principal.allows(grant))
}

/// The requester of a sanction or appeal decision with their live
/// management grant.
pub(crate) fn requester(ctx: &Context, account: AccountId) -> Actor {
    Actor {
        account,
        manages: ctx.principal.allows(MANAGE),
    }
}

/// Live management grants of both parties inside the commit transaction. The
/// reviewer confirmed on this connection or earlier through `plan.approve`.
pub(crate) fn managers(ctx: &Context, tx: &WriteTx, reviewer: &str) -> Managers {
    let requested = |grant| ctx.principal.authorize(grant, Some(tx)).is_ok();
    let reviewed = |grant| match (&ctx.approval, ctx.committing_plan()) {
        (Some(approval), _) => {
            approval.reviewer.id == reviewer && approval.reviewer.authorize(grant, Some(tx)).is_ok()
        }
        (None, Some((plan, _))) => crate::plans::consent_holds(ctx, tx, plan, grant),
        (None, None) => false,
    };
    let (requester, reviewer) = (requested(MANAGE), reviewed(MANAGE));
    Managers {
        requester,
        reviewer,
        owner: requester && reviewer && requested(PERMANENT) && reviewed(PERMANENT),
    }
}

fn denied() -> ApiError {
    ApiError::new(
        ErrorCode::Forbidden,
        "The moderation staff directory needs a staff session in network scope",
    )
}

fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    ctx.principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(denied)
}

// Directory changes are human decisions: an agent or API token never
// changes who may sanction.
fn actor(ctx: &Context, manages: bool) -> Result<(NetworkId, Actor), ApiError> {
    if ctx.principal.kind() != PrincipalKind::Staff {
        return Err(denied());
    }
    Ok((
        network(ctx)?,
        Actor {
            account: ctx.principal.id.parse().map_err(|_| denied())?,
            manages,
        },
    ))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {}

struct List;

impl Operation for List {
    type Input = ListInput;
    type Output = StaffDirectory;
    const NAME: &'static str = "moderation.staff.list";
    const SUMMARY: &'static str = "List the moderation staff directory of this network";
    const DESCRIPTION: &'static str = "Explicit entries with rank, maximum duration, scopes, kinds and bound characters, plus the limits that apply without an entry: role_default for accounts with moderation.sanction, manager for accounts with moderation.staff.";
    const RISK: Risk = Risk::Read;
    const CAPABILITY: &'static str = MANAGE;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, _: ListInput) -> Result<StaffDirectory, ApiError> {
        let network = network(ctx)?;
        let store = ctx.service::<WriteServices>()?.store.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(decisions::staff(tx, network)?))
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Directory worker stopped"))?
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetInput {
    /// Staff account whose entry to create or replace.
    account_id: AccountId,
    /// New limits. The rank must be below yours and nothing may exceed your own limits,
    /// except address_ranges, which you may grant without holding it.
    limits: RoleLimits,
    /// Directory revision you last read. Omit to accept the current one.
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RemoveInput {
    /// Staff account whose entry to remove.
    account_id: AccountId,
}

/// Result of a directory change.
#[derive(Serialize, JsonSchema)]
struct Changed {
    account_id: AccountId,
    /// Directory revision after the change.
    revision: u64,
}

struct Set;
struct Remove;

impl Operation for Set {
    type Input = SetInput;
    type Output = Changed;
    const NAME: &'static str = "moderation.staff.set";
    const SUMMARY: &'static str = "Create or replace a moderation staff directory entry";
    const DESCRIPTION: &'static str = "Set the rank, maximum timed duration, scopes, kinds and address-range permission of one staff account in this network. Staff with moderation.sanction and no entry use the role default limits. Nobody changes their own entry or grants more than they hold, with one exception: nobody has address ranges by default, managers included, and a manager can grant them to someone else without holding them.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = MANAGE;
    const IDEMPOTENT: bool = true;
}

impl Operation for Remove {
    type Input = RemoveInput;
    type Output = Changed;
    const NAME: &'static str = "moderation.staff.remove";
    const SUMMARY: &'static str = "Remove a moderation staff directory entry";
    const DESCRIPTION: &'static str = "The account keeps the role default limits while a role grants it moderation.sanction; remove the role with role.assign and remove: true to withdraw moderation entirely. Character bindings of the entry are removed too, and the cases the account has claimed go back to the open cases.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = MANAGE;
    const IDEMPOTENT: bool = true;
}

fn check(
    ctx: &Context,
    tx: &impl ReadTransaction,
    account: AccountId,
    limits: Option<&RoleLimits>,
) -> Result<(NetworkId, StaffDirectory), ApiError> {
    let (network, _) = actor(ctx, true)?;
    let directory = decisions::staff(tx, network)?;
    if let Some(limits) = limits
        && limits.rank >= decisions::MANAGER_RANK
    {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "limits.rank must be below the manager rank 1000",
        ));
    }
    if account.to_string() == ctx.principal.id {
        return Err(ApiError::new(
            ErrorCode::Forbidden,
            "Staff directory change refused: nobody changes their own entry. Ask another directory manager",
        ));
    }
    Ok((network, directory))
}

impl Mutation for Set {
    const HUMAN_CONFIRMATION: bool = true;

    fn normalized_input(
        input: &SetInput,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        encode(input)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &SetInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, directory) = check(ctx, tx, input.account_id, Some(&input.limits))?;
        decisions::check_scopes(&input.limits.scopes)?;
        if let Ok(accounts) = ctx.service::<Arc<dyn StaffAccounts>>()
            && !accounts.known(input.account_id)?
        {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "account_id: no staff account with this ID exists. Create one with account.create, or copy the ID from account.list",
            ));
        }
        let before = directory
            .entries
            .iter()
            .find(|entry| entry.account == input.account_id)
            .map(|entry| entry.limits.clone());
        Ok(Preview {
            observed: json!(directory.revision),
            impact: Impact {
                changes: json!({"account_id": input.account_id, "before": before, "after": input.limits}),
                resources: vec![format!("moderation.staff:{}", input.account_id)],
                warnings: vec![
                    "Pending sanction plans in this network must be planned again.".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: SetInput, tx: &mut WriteTx) -> Result<Changed, ApiError> {
        let (network, actor) = actor(ctx, ctx.principal.authorize(MANAGE, Some(tx)).is_ok())?;
        let revision = decisions::set_staff(
            tx,
            network,
            actor,
            input.account_id,
            input.limits,
            input.expected_revision,
        )?;
        Ok(Changed {
            account_id: input.account_id,
            revision,
        })
    }
}

impl Mutation for Remove {
    const HUMAN_CONFIRMATION: bool = true;

    fn normalized_input(
        input: &RemoveInput,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, ApiError> {
        encode(input)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &RemoveInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, directory) = check(ctx, tx, input.account_id, None)?;
        let entry = directory
            .entries
            .iter()
            .find(|entry| entry.account == input.account_id)
            .ok_or_else(|| {
                ApiError::new(
                    ErrorCode::NotFound,
                    "account_id has no entry in this network's staff directory. List entries with moderation.staff.list",
                )
            })?;
        Ok(Preview {
            observed: json!(directory.revision),
            impact: Impact {
                changes: json!({"account_id": input.account_id, "before": entry.limits, "after": directory.role_default}),
                resources: vec![format!("moderation.staff:{}", input.account_id)],
                warnings: vec![
                    "The account keeps the role default limits while it holds moderation.sanction."
                        .into(),
                    "Cases this account has claimed go back to the open cases.".into(),
                ],
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: RemoveInput,
        tx: &mut WriteTx,
    ) -> Result<Changed, ApiError> {
        let (network, actor) = actor(ctx, ctx.principal.authorize(MANAGE, Some(tx)).is_ok())?;
        let revision = decisions::remove_staff(tx, network, actor, input.account_id)?;
        cases::release_claims(
            tx,
            network,
            actor.account,
            input.account_id,
            Timestamp::now(),
        )?;
        Ok(Changed {
            account_id: input.account_id,
            revision,
        })
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_mutation(Set)?;
    registry.register_mutation(Remove)
}
