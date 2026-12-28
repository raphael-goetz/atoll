//! Every way in which a password changes hands, at the registry boundary.
use super::registry::{Fixture, apply_call, staff};
use atoll_ops::{
    Call, Context, PrincipalKind,
    audit::AuditRow,
    auth::{Account, Issued, Scope},
};
use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, OperationId, Page, Timestamp};
use serde_json::{Value, json};
use std::time::Duration;

const ACCOUNTS: Table<AccountId, Account> = Table::new("auth.accounts", 1);

fn secret() -> String {
    OperationId::generate().to_string()
}

async fn invite(f: &Fixture, handle: &str) -> (AccountId, String) {
    let password = secret();
    let input = json!({"handle":handle, "display_name":"Staff", "password":password});
    let id = f.change(&f.owner, "account.create", input).await.unwrap();
    (serde_json::from_value(id).unwrap(), password)
}

async fn assign(f: &Fixture, id: AccountId, role: &str) {
    let input = json!({"account_id":id, "role":role});
    f.change(&f.owner, "role.assign", input).await.unwrap();
}

async fn listed(f: &Fixture, id: AccountId) -> Account {
    let all: Vec<Account> =
        serde_json::from_value(f.read("account.list", json!({})).await).unwrap();
    all.into_iter().find(|account| account.id == id).unwrap()
}

fn choose(old: &str, new: &str) -> Value {
    json!({"current_password":old, "new_password":new})
}

fn context(f: &Fixture, session: &Issued) -> Result<Context, ApiError> {
    Ok(f.auth.context(
        f.auth
            .authenticate(&session.token, PrincipalKind::Staff, None)?,
    ))
}

fn code<T>(result: Result<T, ApiError>) -> ErrorCode {
    result.err().expect("the call must be refused").code
}

/// Move the end of a temporary password, as if time had passed.
fn end_password(f: &Fixture, id: AccountId) {
    f.store
        .write(|tx| {
            let mut row = tx.get(ACCOUNTS, &id)?.unwrap();
            assert!(row.value.password_expires_at.is_some());
            row.value.password_expires_at = Timestamp::now().checked_sub(Duration::from_secs(1));
            tx.put(ACCOUNTS, &id, &row.value, Some(row.version))
        })
        .unwrap();
}

async fn token(f: &Fixture, ctx: &Context) -> String {
    let expires = Timestamp::now()
        .checked_add(Duration::from_secs(3600))
        .unwrap();
    let input = json!({"kind":"api", "label":"script", "capabilities":["system.read"], "expires_at":expires});
    let issued = f.change(ctx, "token.create", input).await.unwrap();
    issued["token"].as_str().unwrap().into()
}

#[tokio::test]
async fn an_invitation_opens_one_page_until_its_owner_chooses_a_password() {
    let f = Fixture::new();
    let (id, first) = invite(&f, "helper").await;
    assign(&f, id, "admin").await;
    let until = listed(&f, id).await.password_expires_at.unwrap();
    let week = Timestamp::now()
        .checked_add(Duration::from_secs(7 * 24 * 60 * 60))
        .unwrap();
    assert!(until <= week && until > week.checked_sub(Duration::from_secs(600)).unwrap());

    let session = f.auth.login("helper", &first, "test").unwrap();
    let ctx = context(&f, &session).unwrap();
    assert!(f.auth.must_choose_password(&ctx.principal));
    let visible: Vec<_> = f
        .registry
        .descriptors(&ctx.principal)
        .map(|op| op.name)
        .collect();
    assert_eq!(visible, ["account.password.change", "auth.logout"]);
    for name in ["system.info", "account.list", "token.list", "audit.query"] {
        let ctx = ctx.fresh();
        let refused = f.registry.dispatch(&ctx, name, Call::default()).await;
        assert_eq!(code(refused), ErrorCode::Forbidden, "{name}");
    }
    // In a network it can do even less, and it proves no identity elsewhere.
    let network = NetworkId::generate();
    let scoped = f
        .auth
        .authenticate(
            &session.token,
            PrincipalKind::Staff,
            Some(Scope::Network(network)),
        )
        .unwrap();
    assert!(f.auth.must_choose_password(&scoped));
    assert_eq!(f.registry.descriptors(&scoped).count(), 1);
    assert!(
        f.auth
            .verify_external(network, "atoll", &session.token)
            .is_err()
    );

    let elsewhere = f.auth.login("helper", &first, "test").unwrap();
    // The person who made the first password must not keep knowing it.
    let name = "account.password.change";
    let same = f.change(&ctx, name, choose(&first, &first)).await;
    assert_eq!(code(same), ErrorCode::InvalidInput);
    let short = f.change(&ctx, name, choose(&first, "short")).await;
    assert_eq!(code(short), ErrorCode::InvalidInput);
    let own = secret();
    let wrong = f.change(&ctx, name, choose(&secret(), &own)).await;
    assert_eq!(code(wrong), ErrorCode::Forbidden);
    assert!(f.auth.must_choose_password(&ctx.principal));

    let changed = f.change(&ctx, name, choose(&first, &own)).await.unwrap();
    assert_eq!(changed, json!(id));
    assert!(listed(&f, id).await.password_expires_at.is_none());
    // This session goes on, now with its rights. The other one is over.
    let ctx = context(&f, &session).unwrap();
    assert!(!f.auth.must_choose_password(&ctx.principal));
    f.registry
        .dispatch(&ctx, "account.list", Call::default())
        .await
        .unwrap();
    assert_eq!(code(context(&f, &elsewhere)), ErrorCode::Unauthorized);
    assert_eq!(
        code(f.auth.login("helper", &first, "test")),
        ErrorCode::Unauthorized
    );
    f.auth.login("helper", &own, "test").unwrap();

    let trail = f.read("audit.query", json!({"operation":name})).await;
    for password in [&first, &own] {
        assert!(!trail.to_string().contains(password));
    }
    let rows: Page<AuditRow> = serde_json::from_value(trail).unwrap();
    let done = rows.items.iter().find(|r| r.target == id.to_string());
    assert_eq!(done.unwrap().actor, id.to_string());
}

#[tokio::test]
async fn a_repeated_change_after_a_lost_answer_succeeds_and_guessing_is_limited() {
    let f = Fixture::new();
    let (_, password) = f.account("helper").await;
    let ctx = staff(&f.auth, "helper", &password, None);
    let own = secret();
    let input = choose(&password, &own);
    let name = "account.password.change";
    let plan = f.plan(&ctx, name, &input).await.unwrap();
    let approved = ctx.fresh().with_approval(&plan, &ctx.principal);
    let call = apply_call(&plan, input);
    let first = f.registry.dispatch(&approved, name, call.clone()).await;
    let again = f.registry.dispatch(&approved, name, call).await;
    assert_eq!(first.unwrap(), again.unwrap());

    // The sign-in and both tries count, and wrong ones use up the rest. The
    // quota refills while a slow machine derives keys, so count no exact number.
    let mut wrong = 0;
    loop {
        let refused = f.change(&ctx, name, choose(&secret(), &secret())).await;
        match code(refused) {
            ErrorCode::Forbidden => wrong += 1,
            other => {
                assert_eq!(other, ErrorCode::RateLimited);
                break;
            }
        }
        assert!(wrong < 20);
    }
    assert_eq!(
        code(f.auth.login("helper", &own, "another")),
        ErrorCode::RateLimited
    );
}

#[tokio::test]
async fn the_machine_itself_opens_the_door_again() {
    let f = Fixture::new();
    let owner: AccountId = f.owner.principal.id.parse().unwrap();
    assert_eq!(
        code(f.auth.reset_password("nobody", &secret())),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(f.auth.reset_password("owner", "short")),
        ErrorCode::InvalidInput
    );
    let password = secret();
    assert_eq!(f.auth.reset_password("OWNER", &password).unwrap(), owner);
    assert!(!f.owner.principal.allows("auth.admin"));
    let ctx = staff(&f.auth, "owner", &password, None);
    assert!(!f.auth.must_choose_password(&ctx.principal));
    let trail = f
        .registry
        .dispatch(
            &ctx,
            "audit.query",
            Call {
                input: json!({"operation":"auth.reset_password"}),
                ..Call::default()
            },
        )
        .await
        .unwrap();
    let rows: Page<AuditRow> = serde_json::from_value(trail).unwrap();
    assert_eq!(rows.items.len(), 1);
    assert_eq!(rows.items[0].kind, PrincipalKind::Local);
    assert_eq!(rows.items[0].target, owner.to_string());
}

#[test]
fn a_program_that_knows_no_temporary_passwords_cannot_open_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = atoll_store::Store::open(dir.path()).unwrap();
    let plan = atoll_auth::STORE_MIGRATIONS;
    store.run_migrations(plan).unwrap();
    assert_eq!(plan.last().unwrap().id, "auth.temporary-passwords-v1");
    assert!(store.run_migrations(&plan[..plan.len() - 1]).is_err());
}
