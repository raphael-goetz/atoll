//! Changing, replacing and expiring passwords. A password that somebody else
//! made is temporary: it signs its owner in for a week, and such a session can
//! only choose a password that nobody else knows.

use std::time::Duration;

use atoll_ops::{
    Context, Preview, PrincipalKind,
    auth::{Change, ChangePassword, EnableAccount, Issued, ResetPassword},
};
use atoll_store::{
    ReadTransaction, Record, Reversibility, Storage, StoreMigration, WriteTransaction, WriteTx,
};
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId, Timestamp};
use serde_json::{Value, json};

use super::{ACCOUNTS, HANDLES, OWNER, PASSWORDS, PreparedPassword, account, may_delegate};
use crate::{
    Account, AccountState, Authenticator, Role, Scope, Service, conflict, credentials, forbidden,
    global_staff, invalid, password, players, preview, record_exchange, roles,
};

const DAYS: u64 = 7;
const WORKS_FOR: Duration = Duration::from_secs(DAYS * 24 * 60 * 60);
/// A clock may be set back by this much before a temporary password stops.
const CLOCK_SLACK: Duration = Duration::from_secs(60 * 60);

/// An older program reads an account without its expiry and its maker, and its
/// next write would make the temporary password permanent. Keep it out of this
/// store.
pub(crate) const FENCE: StoreMigration = StoreMigration {
    id: "auth.temporary-passwords-v1",
    summary: "Remember which passwords are temporary",
    reversibility: Reversibility::RequiresRestore,
    batch: |_, _| Ok(None),
};

fn works_until(now: Timestamp) -> Result<Timestamp, ApiError> {
    now.checked_add(WORKS_FOR)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "Invalid password lifetime"))
}

/// A password that somebody else made, and so knows.
#[derive(Clone, Copy)]
pub(super) struct Temporary {
    pub(super) until: Timestamp,
    pub(super) maker: AccountId,
}

impl Temporary {
    /// One that the caller hands out now.
    pub(super) fn new(ctx: &Context) -> Result<Self, ApiError> {
        Ok(Self {
            until: works_until(Timestamp::now())?,
            maker: global_staff(ctx)?,
        })
    }
}

/// Whether the current password still signs this account in. A clock that was
/// set far back must not revive an old temporary password, so an end that lies
/// further away than any new one could is over as well.
pub(crate) fn usable(account: &Account, now: Timestamp) -> bool {
    account.password_expires_at.is_none_or(|until| {
        until > now
            && now
                .checked_add(WORKS_FOR + CLOCK_SLACK)
                .is_none_or(|latest| until <= latest)
    })
}

/// Put a new password in place. A password that its owner chose has no end.
fn store(
    tx: &mut WriteTx,
    mut row: Record<Account>,
    hash: &str,
    temporary: Option<Temporary>,
) -> Result<(), ApiError> {
    row.value.password_expires_at = temporary.map(|password| password.until);
    row.value.password_made_by = temporary.map(|password| password.maker);
    let id = row.value.id;
    tx.put(PASSWORDS, &id, &hash.to_owned(), None)?;
    super::recipients::save(tx, &row.value, row.version)?;
    Ok(())
}

fn password_version(tx: &impl ReadTransaction, id: AccountId) -> Result<u64, ApiError> {
    Ok(tx.get(PASSWORDS, &id)?.map_or(0, |row| row.version))
}

impl Authenticator {
    /// Replace a password on the machine itself, for somebody who is locked
    /// out. Only the local command should call this API: whoever may open the
    /// store needs no other proof. It ends every session of the account.
    pub fn reset_password(&self, handle: &str, password: &str) -> Result<AccountId, ApiError> {
        let hash = password::hash(password)?;
        self.store
            .write(|tx| {
                let row = local_account(tx, handle)?;
                let id = row.value.id;
                store(tx, row, &hash, None)?;
                credentials::end_sessions(tx, |owner, _| owner == id)?;
                players::unlink_staff(tx, id)?;
                record_exchange(
                    tx,
                    "auth.reset_password",
                    OperationId::generate(),
                    id,
                    PrincipalKind::Local,
                    id,
                )?;
                Ok(id)
            })
            .map_err(Into::into)
    }

    /// Check a sign-in name before the local command asks for a password.
    pub fn check_reset(&self, handle: &str) -> Result<(), ApiError> {
        self.store.read(|tx| Ok(local_account(tx, handle)?))?;
        Ok(())
    }
}

fn local_account(tx: &impl ReadTransaction, handle: &str) -> Result<Record<Account>, ApiError> {
    let id = tx
        .get(HANDLES, &handle.to_ascii_lowercase())?
        .ok_or_else(|| {
            ApiError::new(ErrorCode::NotFound, "Nobody signs in here with this name")
                .with_guidance(
                    "Check the name and the data directory. The first owner is called owner unless you chose another name.",
                )
        })?
        .value;
    let row = account(tx, id)?;
    if row.value.state != AccountState::Active {
        return Err(conflict("This sign-in is disabled")
            .with_guidance("Somebody who runs this network can enable it in Studio under Team."));
    }
    Ok(row)
}

/// The outcome of checking the old password. A wrong one is only refused
/// inside the commit, after the session was checked: when an answer got lost,
/// the same request arrives again. By then the old password is wrong, but the
/// person has to learn that their session has a new secret.
struct Checked {
    revision: Option<u64>,
    hash: String,
}

fn own_session(ctx: &Context) -> Result<AccountId, ApiError> {
    if ctx.agent_surface().is_some() {
        return Err(forbidden());
    }
    global_staff(ctx)
}

impl Change<ChangePassword> for Service {
    fn prepare(&self, ctx: &Context, input: &ChangePassword) -> Result<Context, ApiError> {
        let id = own_session(ctx)?;
        password::validate(&input.new_password)?;
        let stored = self
            .0
            .store
            .read(|tx| tx.get(PASSWORDS, &id))?
            .ok_or_else(forbidden)?;
        // As strict as signing in, so that a stolen session is no faster way
        // to guess the password. Sign-ins with this name do not count here:
        // whoever knows the name could keep the person from changing it.
        let key = id.to_string();
        self.0.changes.check(&key, &key)?;
        let revision = match password::verify(&input.current_password, Some(&stored.value)) {
            Ok(()) => Some(stored.version),
            Err(error) if error.code == ErrorCode::Unauthorized => None,
            Err(error) => return Err(error),
        };
        Ok(ctx.clone().with_service(Checked {
            revision,
            hash: password::hash(&input.new_password)?,
        }))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ChangePassword,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let id = own_session(ctx)?;
        password::validate(&input.new_password)?;
        if input.new_password == input.current_password {
            return Err(invalid("Choose a password that differs from the old one"));
        }
        let tokens = credentials::active_tokens(state, id)?;
        let mut plan = preview(
            id,
            password_version(state, id)?,
            json!({"password":"yours", "ends_other_sessions":true, "active_tokens":&tokens}),
        );
        if !tokens.is_empty() {
            plan.impact.warnings.push(format!(
                "{} You can end them in Studio under Settings, Team.",
                still_work(&tokens, "of yours")
            ));
        }
        if players::has_character(state, id)? {
            plan.impact.warnings.push(
                "The Minecraft account that is linked to yours can still act for you in the game. If it is not your own, ask for a new password. That ends the link.".into(),
            );
        }
        Ok(plan)
    }

    fn apply(
        &self,
        ctx: &Context,
        _: ChangePassword,
        tx: &mut WriteTx,
    ) -> Result<Issued, ApiError> {
        let id = own_session(ctx)?;
        let session = credentials::live_session(tx, &ctx.principal, id)?;
        let checked = ctx.service::<Checked>()?;
        let Some(revision) = checked.revision else {
            return Err(
                ApiError::new(ErrorCode::Forbidden, "The old password is not right")
                    .with_guidance("Enter the password you signed in with."),
            );
        };
        if password_version(tx, id)? != revision {
            return Err(conflict("Your password was changed in the meantime"));
        }
        let row = account(tx, id)?;
        store(tx, row, &checked.hash, None)?;
        credentials::end_sessions(tx, |owner, other| owner == id && other != session)?;
        // Somebody may have a copy of this session, which is a good reason to
        // change the password.
        credentials::renew_session(tx, session)
    }

    fn target(output: &Issued) -> String {
        output.account_id.to_string()
    }
}

/// "2 API tokens of yours keep working: backup, map."
fn still_work(tokens: &[String], whose: &str) -> String {
    let labels = tokens.join(", ");
    match tokens.len() {
        1 => format!("1 API token {whose} keeps working: {labels}."),
        count => format!("{count} API tokens {whose} keep working: {labels}."),
    }
}

/// Until its owner has replaced a temporary password, whoever made it can sign
/// in with it. So its maker needs every right that the account receives until
/// then, just like somebody who makes one for a person with these rights.
pub(super) fn check_maker(
    state: &impl ReadTransaction,
    target: &Account,
    role: &Role,
    scope: Option<&Scope>,
) -> Result<(), ApiError> {
    if target.password_expires_at.is_none() {
        return Ok(());
    }
    if let Some(maker) = target.password_made_by
        && let Some(row) = state.get(ACCOUNTS, &maker)?
        && row.value.state == AccountState::Active
        && may_delegate(state, maker, role, scope).is_ok()
    {
        return Ok(());
    }
    let mut refused = conflict("Somebody without this role still knows the password")
        .with_guidance("Give this person a new password yourself first, then the role.");
    refused.details["reason"] = "password_known".into();
    Err(refused)
}

/// Whoever hands out a password can sign in with it. So they need every right
/// of that person already, as if they had assigned each of the roles.
fn may_replace(
    state: &impl ReadTransaction,
    actor: AccountId,
    target: &Account,
) -> Result<(), ApiError> {
    if actor == target.id {
        return Err(
            forbidden().with_guidance("Change your own password with account.password.change.")
        );
    }
    // As for disabling and erasing: nobody takes the network from its owner.
    if state
        .get(OWNER, &())?
        .is_some_and(|id| id.value == target.id)
    {
        let mut refused = forbidden().with_guidance(
            "The first owner chooses a new password on the computer that runs Atoll, with atoll auth reset-password.",
        );
        refused.details["reason"] = "first_owner".into();
        return Err(refused);
    }
    for assignment in &target.assignments {
        let scope = assignment.scope.as_ref();
        let role = roles::role_in_scope(state, &assignment.role, scope)?;
        may_delegate(state, actor, &role, scope).map_err(|error| {
            if error.code == ErrorCode::Forbidden {
                error.with_guidance(
                    "This person may do things that you may not. Ask somebody who holds at least the same rights, such as an owner.",
                )
            } else {
                error
            }
        })?;
    }
    Ok(())
}

fn replacement(
    state: &impl ReadTransaction,
    actor: AccountId,
    id: AccountId,
    password: &str,
    expected: AccountState,
) -> Result<(Account, Value), ApiError> {
    let target = account(state, id)?.value;
    may_replace(state, actor, &target)?;
    password::validate(password)?;
    if target.state != expected {
        return Err(match target.state {
            AccountState::Disabled => conflict("This sign-in is disabled")
                .with_guidance("Let the person back in with account.enable."),
            AccountState::Active => conflict("This sign-in is not disabled")
                .with_guidance("Give the person a new password with account.password.reset."),
        });
    }
    // A sign-in in between changes only the last login. It must not turn an
    // open review into a conflict, but another password or role must.
    let observed = json!({
        "password": password_version(state, id)?,
        "state": target.state,
        "assignments": target.assignments,
    });
    Ok((target, observed))
}

/// Whoever got into the account may have linked a character of their own.
fn warn_unlink(
    state: &impl ReadTransaction,
    id: AccountId,
    plan: &mut Preview,
) -> Result<(), ApiError> {
    if players::has_character(state, id)? {
        plan.impact.warnings.push(
            "The Minecraft account of this person is unlinked. Until they link it again, they count as a stranger in the game.".into(),
        );
    }
    Ok(())
}

impl Change<ResetPassword> for Service {
    fn prepare(&self, ctx: &Context, input: &ResetPassword) -> Result<Context, ApiError> {
        global_staff(ctx)?;
        Ok(ctx
            .clone()
            .with_service(PreparedPassword(password::hash(&input.password)?)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &ResetPassword,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let actor = global_staff(ctx)?;
        let id = input.account_id;
        let (_, observed) = replacement(state, actor, id, &input.password, AccountState::Active)?;
        let tokens = credentials::active_tokens(state, id)?;
        let mut plan = preview(
            id,
            observed,
            json!({"password":"temporary", "works_for_days":DAYS, "ends_sessions":true, "active_tokens":&tokens}),
        );
        if !tokens.is_empty() {
            plan.impact.warnings.push(format!(
                "{} This person can end them in Studio under Settings, Team. Disabling the sign-in ends them too, but an owner cannot be disabled.",
                still_work(&tokens, "of this person")
            ));
        }
        warn_unlink(state, id, &mut plan)?;
        Ok(plan)
    }

    fn apply(
        &self,
        ctx: &Context,
        input: ResetPassword,
        tx: &mut WriteTx,
    ) -> Result<AccountId, ApiError> {
        let id = input.account_id;
        let row = account(tx, id)?;
        let hash = &ctx.service::<PreparedPassword>()?.0;
        store(tx, row, hash, Some(Temporary::new(ctx)?))?;
        credentials::end_sessions(tx, |owner, _| owner == id)?;
        players::unlink_staff(tx, id)?;
        Ok(id)
    }

    fn target(output: &AccountId) -> String {
        output.to_string()
    }
}

impl Change<EnableAccount> for Service {
    fn prepare(&self, ctx: &Context, input: &EnableAccount) -> Result<Context, ApiError> {
        global_staff(ctx)?;
        Ok(ctx
            .clone()
            .with_service(PreparedPassword(password::hash(&input.password)?)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &EnableAccount,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let actor = global_staff(ctx)?;
        let id = input.account_id;
        let (target, observed) =
            replacement(state, actor, id, &input.password, AccountState::Disabled)?;
        let mut plan = preview(
            id,
            observed,
            json!({
                "before":target.state, "after":AccountState::Active, "assignments":target.assignments,
                "password":"temporary", "works_for_days":DAYS,
            }),
        );
        plan.impact.warnings.push(
            "Tokens this person made before they were disabled stay ended. Programs need new ones."
                .into(),
        );
        warn_unlink(state, id, &mut plan)?;
        Ok(plan)
    }

    fn apply(
        &self,
        ctx: &Context,
        input: EnableAccount,
        tx: &mut WriteTx,
    ) -> Result<AccountId, ApiError> {
        let id = input.account_id;
        let mut row = account(tx, id)?;
        row.value.state = AccountState::Active;
        let hash = &ctx.service::<PreparedPassword>()?.0;
        store(tx, row, hash, Some(Temporary::new(ctx)?))?;
        // Disabling only blocked them. Without this, a session, a token or a
        // character that somebody else plays would come back to life together
        // with the account.
        credentials::end_sessions(tx, |owner, _| owner == id)?;
        credentials::end_tokens(tx, id)?;
        players::unlink_staff(tx, id)?;
        Ok(id)
    }

    fn target(output: &AccountId) -> String {
        output.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_password_ends_after_a_week_even_if_the_clock_jumps() {
        let now = Timestamp::now();
        let after = |seconds: u64| now.checked_add(Duration::from_secs(seconds)).unwrap();
        let mut account = Account {
            id: AccountId::generate(),
            handle: "helper".into(),
            display_name: "Helper".into(),
            state: AccountState::Active,
            created_at: now,
            last_login: None,
            assignments: vec![],
            password_expires_at: Some(works_until(now).unwrap()),
            password_made_by: Some(AccountId::generate()),
        };
        let week = WORKS_FOR.as_secs();
        assert!(usable(&account, now));
        assert!(usable(&account, after(week - 1)));
        assert!(!usable(&account, after(week)));
        // Corrected by a minute after the invitation: still fine. Set back by
        // a year: an ended invitation must not work again.
        assert!(usable(
            &account,
            now.checked_sub(Duration::from_secs(60)).unwrap()
        ));
        let year = Duration::from_secs(365 * 24 * 60 * 60);
        assert!(!usable(&account, now.checked_sub(year).unwrap()));
        account.password_expires_at = None;
        assert!(usable(&account, after(week * 100)));
    }

    #[test]
    fn accounts_stored_before_have_no_expiry_and_keep_their_shape() {
        let old = json!({
            "id": AccountId::generate(), "handle": "helper", "display_name": "Helper",
            "state": "active", "created_at": Timestamp::now(), "last_login": null,
            "assignments": [],
        });
        let account: Account = serde_json::from_value(old.clone()).unwrap();
        assert!(account.password_expires_at.is_none() && account.password_made_by.is_none());
        assert_eq!(json!(account), old);
    }
}
