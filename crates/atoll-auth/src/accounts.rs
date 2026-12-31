//! Store the directory separately from passwords so reads can never serialize a hash.

pub(crate) mod passwords;
pub(crate) mod privacy;
pub(crate) mod recipients;

use atoll_ops::{
    Context, Preview, PrincipalKind,
    auth::{AssignRole, Change, CreateAccount, DisableAccount, ListAccounts, ListRoles, Query},
};
use atoll_store::{ReadTransaction, Record, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, OperationId, Timestamp};
use serde_json::{Value, json};

use crate::{
    Account, AccountState, Assignment, Authenticator, Role, Scope, Service, conflict, forbidden,
    global_staff, invalid, password, preview, record_exchange, roles,
};

pub(super) const ACCOUNTS: Table<AccountId, Account> = Table::new("auth.accounts", 1);
pub(super) const HANDLES: Table<str, AccountId> = Table::new("auth.handles", 1);
pub(super) const PASSWORDS: Table<AccountId, String> = Table::new("auth.passwords", 1);
const DIRECTORY: Table<(), Vec<AccountId>> = Table::new("auth.directory", 1);
const OWNER: Table<(), AccountId> = Table::new("auth.bootstrap", 1);

pub(super) fn account(
    tx: &impl ReadTransaction,
    id: AccountId,
) -> Result<Record<Account>, ApiError> {
    tx.get(ACCOUNTS, &id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Unknown staff account"))
}

pub(super) fn validate_scope(scope: Option<&Scope>) -> Result<(), ApiError> {
    if let Some(Scope::Namespace(name)) = scope
        && (name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
            }))
    {
        return Err(invalid("Invalid content namespace"));
    }
    Ok(())
}

fn validate(handle: &str, display_name: &str) -> Result<(), ApiError> {
    if handle.is_empty()
        || handle.len() > 64
        || !handle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        || display_name.trim().is_empty()
        || display_name.len() > 128
        || display_name.contains(char::is_control)
    {
        return Err(invalid("Invalid staff handle or display name"));
    }
    Ok(())
}

fn create(
    tx: &mut WriteTx,
    handle: &str,
    display_name: &str,
    hash: &str,
    assignments: Vec<Assignment>,
    temporary: Option<passwords::Temporary>,
) -> Result<AccountId, ApiError> {
    let id = AccountId::generate();
    let account = Account {
        id,
        handle: handle.to_ascii_lowercase(),
        display_name: display_name.to_owned(),
        state: AccountState::Active,
        created_at: Timestamp::now(),
        last_login: None,
        assignments,
        password_expires_at: temporary.map(|password| password.until),
        password_made_by: temporary.map(|password| password.maker),
    };
    tx.put(HANDLES, &account.handle, &id, Some(0))?;
    recipients::save(tx, &account, 0)?;
    tx.put(PASSWORDS, &id, &hash.to_owned(), Some(0))?;
    let mut ids = tx.get(DIRECTORY, &())?.map(|v| v.value).unwrap_or_default();
    ids.push(id);
    tx.put(DIRECTORY, &(), &ids, None)?;
    Ok(id)
}

impl Authenticator {
    /// Return only the authenticated staff member's own sign-in name.
    /// Delegated credentials do not inherit their issuer's identity.
    pub fn session_handle(
        &self,
        principal: &atoll_ops::Principal,
    ) -> Result<Option<String>, ApiError> {
        if principal.kind() != PrincipalKind::Staff {
            return Ok(None);
        }
        let id = principal.id.parse::<AccountId>().map_err(|_| forbidden())?;
        let row = self.store.read(|tx| tx.get(ACCOUNTS, &id))?;
        Ok(row
            .filter(|account| account.value.state == AccountState::Active)
            .map(|account| account.value.handle))
    }

    /// Check the local bootstrap marker without disclosing any account details.
    pub fn owner_exists(&self) -> Result<bool, ApiError> {
        Ok(self.bootstrap_owner()?.is_some())
    }

    /// Resolve the original owner for trusted local installation setup.
    pub fn bootstrap_owner(&self) -> Result<Option<AccountId>, ApiError> {
        Ok(self
            .store
            .read(|tx| tx.get(OWNER, &()))?
            .map(|row| row.value))
    }

    /// Initialize an empty installation once. Only the local setup command
    /// should call this API. There is no remotely callable bootstrap operation.
    pub fn bootstrap(
        &self,
        handle: &str,
        display_name: &str,
        password: &str,
    ) -> Result<AccountId, ApiError> {
        let used = || conflict("Owner already initialized");
        if self.owner_exists()? {
            return Err(used());
        }
        validate(handle, display_name)?;
        let hash = password::hash(password)?;
        self.store
            .write(|tx| {
                if tx.get(OWNER, &())?.is_some() || tx.get(DIRECTORY, &())?.is_some() {
                    return Err(used().into());
                }
                let assignments = vec![Assignment {
                    role: "owner".into(),
                    scope: None,
                }];
                let id = create(tx, handle, display_name, &hash, assignments, None)?;
                tx.put(OWNER, &(), &id, Some(0))?;
                record_exchange(
                    tx,
                    "auth.bootstrap",
                    OperationId::generate(),
                    id,
                    PrincipalKind::Local,
                    id,
                )?;
                Ok(id)
            })
            .map_err(Into::into)
    }
}

struct PreparedPassword(String);

impl Change<CreateAccount> for Service {
    fn prepare(&self, ctx: &Context, input: &CreateAccount) -> Result<Context, ApiError> {
        global_staff(ctx)?;
        Ok(ctx
            .clone()
            .with_service(PreparedPassword(password::hash(&input.password)?)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &CreateAccount,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        global_staff(ctx)?;
        validate(&input.handle, &input.display_name)?;
        password::validate(&input.password)?;
        let handle = input.handle.to_ascii_lowercase();
        if state.get(HANDLES, &handle)?.is_some() {
            return Err(conflict("Staff handle already in use"));
        }
        Ok(preview(
            "staff",
            Value::Null,
            json!({"handle":handle, "display_name":input.display_name}),
        ))
    }

    fn apply(
        &self,
        ctx: &Context,
        input: CreateAccount,
        tx: &mut WriteTx,
    ) -> Result<AccountId, ApiError> {
        create(
            tx,
            &input.handle,
            &input.display_name,
            &ctx.service::<PreparedPassword>()?.0,
            Vec::new(),
            Some(passwords::Temporary::new(ctx)?),
        )
    }

    fn target(output: &AccountId) -> String {
        output.to_string()
    }
}

impl atoll_ops::moderation_staff::StaffAccounts for crate::Authenticator {
    fn known(&self, account: AccountId) -> Result<bool, ApiError> {
        Ok(self
            .store
            .read(|tx| Ok(tx.get(ACCOUNTS, &account)?.is_some()))?)
    }

    fn names(&self, account: AccountId) -> Result<Option<Vec<String>>, ApiError> {
        let row = self.store.read(|tx| tx.get(ACCOUNTS, &account))?;
        Ok(row.map(|row| vec![row.value.handle, row.value.display_name]))
    }

    fn moderates(&self, network: NetworkId, account: AccountId) -> Result<bool, ApiError> {
        Ok(self.store.read(|tx| {
            let Some(row) = tx.get(ACCOUNTS, &account)? else {
                return Ok(false);
            };
            let scope = Scope::Network(network);
            let grants = roles::grants(tx, &row.value.assignments, Some(&scope))?;
            // A temporary password does not take somebody's cases away.
            Ok(row.value.state == AccountState::Active
                && ["moderation.read", "moderation.sanction"]
                    .iter()
                    .all(|grant| grants.contains(*grant)))
        })?)
    }

    fn supports(&self, network: NetworkId, account: AccountId) -> Result<bool, ApiError> {
        Ok(self.store.read(|tx| {
            Ok(recipients::eligible(tx, network, recipients::Duty::Support, account)?.is_some())
        })?)
    }
}

impl Query<ListAccounts> for Service {
    fn query(&self, ctx: &Context, _: ListAccounts) -> Result<Vec<Account>, ApiError> {
        global_staff(ctx)?;
        self.0
            .store
            .read(|tx| {
                let ids = tx.get(DIRECTORY, &())?.map(|v| v.value).unwrap_or_default();
                ids.into_iter()
                    .map(|id| Ok(account(tx, id)?.value))
                    .collect()
            })
            .map_err(Into::into)
    }
}

impl Change<DisableAccount> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &DisableAccount,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let actor = global_staff(ctx)?;
        let target = account(state, input.account_id)?;
        if actor == input.account_id || is_owner(&target.value) {
            return Err(forbidden());
        }
        Ok(preview(
            input.account_id,
            target.version,
            json!({"before":target.value.state, "after":"disabled"}),
        ))
    }

    fn apply(
        &self,
        _: &Context,
        input: DisableAccount,
        tx: &mut WriteTx,
    ) -> Result<AccountId, ApiError> {
        let mut row = account(tx, input.account_id)?;
        row.value.state = AccountState::Disabled;
        recipients::save(tx, &row.value, row.version)?;
        Ok(input.account_id)
    }

    fn target(output: &AccountId) -> String {
        output.to_string()
    }
}

impl Query<ListRoles> for Service {
    fn query(&self, ctx: &Context, input: ListRoles) -> Result<Vec<Role>, ApiError> {
        let actor = global_staff(ctx)?;
        self.0
            .store
            .read(|tx| {
                let all = roles::roles(tx)?;
                let Some(selection) = input.assignable else {
                    return Ok(all);
                };
                let scope = selection.network.map(Scope::Network);
                let grants =
                    roles::grants(tx, &account(tx, actor)?.value.assignments, scope.as_ref())?;
                let target = selection.account_id.map(|id| account(tx, id)).transpose()?;
                let mut available = Vec::new();
                for role in all {
                    let mut role = roles::at_scope(tx, role, scope.as_ref())?;
                    if !role.capabilities.is_subset(&grants) {
                        continue;
                    }
                    if let Some(person) = &target {
                        let person = &person.value;
                        if person.state != AccountState::Active
                            || person
                                .assignments
                                .iter()
                                .any(|a| a.scope == scope && a.role == role.name)
                        {
                            continue;
                        }
                        // A temporary password is also known to its maker.
                        // Use the same restriction as the actual assignment.
                        if let Err(error) =
                            passwords::check_maker(tx, person, &role, scope.as_ref())
                        {
                            if error.code == ErrorCode::Conflict {
                                continue;
                            }
                            return Err(error.into());
                        }
                    }
                    // Show the rights that the role gives there. Those about
                    // the team or the audit log need the whole installation.
                    let given = Assignment {
                        role: role.name.clone(),
                        scope: scope.clone(),
                    };
                    role.capabilities = roles::grants(tx, &[given], scope.as_ref())?;
                    available.push(role);
                }
                Ok(available)
            })
            .map_err(Into::into)
    }
}

fn is_owner(account: &Account) -> bool {
    account
        .assignments
        .iter()
        .any(|a| a.role == "owner" && a.scope.is_none())
}

fn may_delegate(
    state: &impl ReadTransaction,
    actor: AccountId,
    role: &Role,
    scope: Option<&Scope>,
) -> Result<(), ApiError> {
    let source = account(state, actor)?.value;
    let grants = roles::grants(state, &source.assignments, scope)?;
    if !role.capabilities.is_subset(&grants) {
        return Err(forbidden());
    }
    Ok(())
}

impl Change<Role> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &Role,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let actor = global_staff(ctx)?;
        roles::validate_new(state, input)?;
        may_delegate(state, actor, input, None)?;
        Ok(preview(&input.name, Value::Null, json!(input)))
    }

    fn apply(&self, ctx: &Context, input: Role, tx: &mut WriteTx) -> Result<String, ApiError> {
        let maker = account(tx, global_staff(ctx)?)?.value;
        roles::insert(tx, &input)?;
        roles::hand_on(tx, &input, &maker.assignments)?;
        Ok(input.name)
    }

    fn target(output: &String) -> String {
        blake3::hash(output.as_bytes()).to_hex().to_string()
    }
}

fn assignment(input: &AssignRole) -> Assignment {
    Assignment {
        role: input.role.clone(),
        scope: input.scope.clone(),
    }
}

impl Change<AssignRole> for Service {
    fn preview(
        &self,
        ctx: &Context,
        input: &AssignRole,
        state: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let actor = global_staff(ctx)?;
        validate_scope(input.scope.as_ref())?;
        let role = roles::role_in_scope(state, &input.role, input.scope.as_ref())?;
        may_delegate(state, actor, &role, input.scope.as_ref())?;
        let target = account(state, input.account_id)?;
        if target.value.state != AccountState::Active {
            return Err(conflict("Staff account disabled"));
        }
        if input.remove
            && input.role == "owner"
            && input.scope.is_none()
            && state
                .get(OWNER, &())?
                .is_some_and(|id| id.value == input.account_id)
        {
            return Err(forbidden());
        }
        let grant = assignment(input);
        if target.value.assignments.contains(&grant) != input.remove {
            return Err(conflict("Assignment already in requested state"));
        }
        if !input.remove {
            passwords::check_maker(state, &target.value, &role, input.scope.as_ref())?;
        }
        let mut result = preview(
            input.account_id,
            target.version,
            json!({"assignment":grant, "capabilities":role.capabilities, "remove":input.remove}),
        );
        if input.role == roles::DISCORD_INTEGRATION && !input.remove {
            result.impact.warnings.push(
                "integration.discord is retired and holds no Discord grant. Players link with a signed interaction, set up with discord.configure.".into(),
            );
        }
        Ok(result)
    }

    fn apply(
        &self,
        _: &Context,
        input: AssignRole,
        tx: &mut WriteTx,
    ) -> Result<AccountId, ApiError> {
        let mut row = account(tx, input.account_id)?;
        let grant = assignment(&input);
        if input.remove {
            row.value.assignments.retain(|a| a != &grant);
        } else {
            row.value.assignments.push(grant);
        }
        recipients::save(tx, &row.value, row.version)?;
        Ok(input.account_id)
    }

    fn target(output: &AccountId) -> String {
        output.to_string()
    }
}
