//! Every way in which a password changes hands, at the registry boundary.
#![cfg(test)]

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

/// The session after its own password change.
fn renewed(f: &Fixture, changed: &Value) -> Context {
    let token = changed["token"].as_str().unwrap();
    f.auth.context(
        f.auth
            .authenticate(token, PrincipalKind::Staff, None)
            .unwrap(),
    )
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
    assert_eq!(changed["account_id"], json!(id));
    let chosen = listed(&f, id).await;
    assert!(chosen.password_expires_at.is_none() && chosen.password_made_by.is_none());
    // This session goes on with its rights and a new secret. The other one is
    // over, and so is every copy of the old secret.
    assert_eq!(changed["id"], json!(session.id));
    let ctx = renewed(&f, &changed);
    assert!(!f.auth.must_choose_password(&ctx.principal));
    assert_eq!(code(context(&f, &session)), ErrorCode::Unauthorized);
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
async fn an_ended_invitation_signs_nobody_in_and_a_new_password_replaces_it() {
    let f = Fixture::new();
    let (id, first) = invite(&f, "helper").await;
    let open = f.auth.login("helper", &first, "test").unwrap();
    end_password(&f, id);
    // Nothing tells an ended invitation from a name that does not exist.
    assert_eq!(
        f.auth.login("helper", &first, "one").err().unwrap(),
        f.auth.login("nobody", &first, "one").err().unwrap()
    );
    assert_eq!(code(context(&f, &open)), ErrorCode::Unauthorized);

    let second = secret();
    let input = json!({"account_id":id, "password":second});
    let plan = f
        .plan(&f.owner, "account.password.reset", &input)
        .await
        .unwrap();
    assert!(!json!(plan).to_string().contains(&second));
    f.change(&f.owner, "account.password.reset", input)
        .await
        .unwrap();
    let session = f.auth.login("helper", &second, "test").unwrap();
    let ctx = context(&f, &session).unwrap();
    assert!(f.auth.must_choose_password(&ctx.principal));
    let trail = f
        .read("audit.query", json!({"operation":"account.password.reset"}))
        .await;
    assert!(!trail.to_string().contains(&second));
    let rows: Page<AuditRow> = serde_json::from_value(trail).unwrap();
    assert_eq!(rows.items[0].actor, f.owner.principal.id);
    assert_eq!(rows.items[0].target, id.to_string());
}

#[tokio::test]
async fn a_new_password_ends_sessions_at_once_and_leaves_tokens() {
    let f = Fixture::new();
    let (id, password) = f.account("helper").await;
    assign(&f, id, "admin").await;
    let ctx = staff(&f.auth, "helper", &password, None);
    let script = token(&f, &ctx).await;
    // A change that the old session has planned must not arrive afterwards.
    let own = choose(&password, &secret());
    let planned = f.plan(&ctx, "account.password.change", &own).await.unwrap();
    assert_eq!(planned.impact.changes["active_tokens"], json!(["script"]));
    let warning = &planned.impact.warnings[0];
    assert!(warning.starts_with("1 API token of yours keeps working: script."));
    assert!(warning.contains("Settings, Team"));

    let input = json!({"account_id":id, "password":secret()});
    let plan = f
        .plan(&f.owner, "account.password.reset", &input)
        .await
        .unwrap();
    assert_eq!(plan.impact.changes["active_tokens"], json!(["script"]));
    let [warning] = &plan.impact.warnings[..] else {
        panic!("one warning");
    };
    assert!(warning.starts_with("1 API token of this person keeps working: script."));
    f.change(&f.owner, "account.password.reset", input)
        .await
        .unwrap();

    assert!(!ctx.principal.allows("account.list"));
    assert!(!ctx.principal.allows("auth.password"));
    let approved = ctx.fresh().with_approval(&planned, &ctx.principal);
    let late = f
        .registry
        .dispatch(
            &approved,
            "account.password.change",
            apply_call(&planned, own),
        )
        .await;
    assert_eq!(code(late), ErrorCode::Unauthorized);
    assert!(f.auth.login("helper", &password, "test").is_err());
    f.auth
        .authenticate(&script, PrincipalKind::Api, None)
        .unwrap();
}

#[tokio::test]
async fn nobody_hands_out_a_password_for_rights_they_do_not_hold() {
    let f = Fixture::new();
    let (admin_id, password) = f.account("admin").await;
    assign(&f, admin_id, "admin").await;
    let admin = staff(&f.auth, "admin", &password, None);
    let (moderator, _) = f.account("moderator").await;
    let network = NetworkId::generate();
    let scoped = json!({"account_id":moderator, "role":"moderator", "scope":{"network":network}});
    f.change(&f.owner, "role.assign", scoped).await.unwrap();
    let (viewer, _) = f.account("viewer").await;
    assign(&f, viewer, "viewer").await;
    let owner: AccountId = f.owner.principal.id.parse().unwrap();

    let name = "account.password.reset";
    let input = |id: AccountId| json!({"account_id":id, "password":secret()});
    for (who, id) in [
        ("owner", owner),
        ("moderator", moderator),
        ("self", admin_id),
    ] {
        let error = f.change(&admin, name, input(id)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{who}");
        assert!(error.guidance().is_some(), "{who}");
    }
    let own = f.change(&f.owner, name, input(owner)).await;
    assert_eq!(code(own), ErrorCode::Forbidden);
    f.change(&admin, name, input(viewer)).await.unwrap();
    f.change(&f.owner, name, input(admin_id)).await.unwrap();

    // A second owner holds the same rights as the first one, who still can't
    // lose the network to them. The other way round is fine.
    let (partner_id, password) = f.account("partner").await;
    assign(&f, partner_id, "owner").await;
    let partner = staff(&f.auth, "partner", &password, None);
    let error = f.change(&partner, name, input(owner)).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(
        error
            .guidance()
            .unwrap()
            .contains("atoll auth reset-password")
    );
    f.change(&f.owner, name, input(partner_id)).await.unwrap();

    // The person gets more rights while the review is open.
    let (rising, _) = f.account("rising").await;
    let (second, password) = f.account("second").await;
    assign(&f, second, "admin").await;
    let second = staff(&f.auth, "second", &password, None);
    let change = input(rising);
    let plan = f.plan(&second, name, &change).await.unwrap();
    assign(&f, rising, "owner").await;
    let approved = second.fresh().with_approval(&plan, &second.principal);
    let late = f
        .registry
        .dispatch(&approved, name, apply_call(&plan, change))
        .await;
    assert_eq!(code(late), ErrorCode::Forbidden);

    // No token carries this, whatever its maker may do.
    let script = token(&f, &f.owner).await;
    let api = f.auth.context(
        f.auth
            .authenticate(&script, PrincipalKind::Api, None)
            .unwrap(),
    );
    for name in [name, "account.enable", "account.password.change"] {
        assert!(!f.registry.mcp_allowed(name), "{name}");
        let refused = f.plan(&api, name, &json!({})).await;
        assert_eq!(code(refused), ErrorCode::Forbidden, "{name}");
    }
}

/// Whoever made a temporary password can sign in with it. A role that comes
/// before the person has chosen their own would be theirs as well.
#[tokio::test]
async fn a_role_waits_until_its_giver_made_the_password() {
    let f = Fixture::new();
    let (admin_id, password) = f.account("admin").await;
    assign(&f, admin_id, "admin").await;
    let admin = staff(&f.auth, "admin", &password, None);
    let first = secret();
    let input = json!({"handle":"lena", "display_name":"Lena", "password":first});
    let id = f.change(&admin, "account.create", input).await.unwrap();
    let id: AccountId = serde_json::from_value(id).unwrap();
    assert_eq!(listed(&f, id).await.password_made_by, Some(admin_id));

    // What the admin may give, everybody else who may can give as well.
    assign(&f, id, "viewer").await;
    let moderator = json!({"account_id":id, "role":"moderator"});
    for role in ["moderator", "owner"] {
        let input = json!({"account_id":id, "role":role});
        let refused = f.change(&f.owner, "role.assign", input).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Conflict, "{role}");
        assert_eq!(refused.details["reason"], "password_known");
        assert!(
            refused
                .guidance()
                .unwrap()
                .contains("new password yourself")
        );
    }
    // Taking a role away stays possible.
    let viewer = json!({"account_id":id, "role":"viewer", "remove":true});
    f.change(&f.owner, "role.assign", viewer).await.unwrap();
    // Somebody who lost the rights since then could still use the password.
    let admin_role = |remove: bool| json!({"account_id":admin_id, "role":"admin", "remove":remove});
    f.change(&f.owner, "role.assign", admin_role(true))
        .await
        .unwrap();
    let viewer = json!({"account_id":id, "role":"viewer"});
    let refused = f.change(&f.owner, "role.assign", viewer.clone()).await;
    assert_eq!(code(refused), ErrorCode::Conflict);
    f.change(&f.owner, "role.assign", admin_role(false))
        .await
        .unwrap();
    f.change(&f.owner, "role.assign", viewer).await.unwrap();

    let second = secret();
    let input = json!({"account_id":id, "password":second});
    f.change(&f.owner, "account.password.reset", input)
        .await
        .unwrap();
    f.change(&f.owner, "role.assign", moderator).await.unwrap();
    assert!(f.auth.login("lena", &first, "test").is_err());
    let session = f.auth.login("lena", &second, "test").unwrap();
    let ctx = context(&f, &session).unwrap();
    f.change(&ctx, "account.password.change", choose(&second, &secret()))
        .await
        .unwrap();
    // From now on nobody else knows the password.
    assign(&f, id, "owner").await;
}

#[tokio::test]
async fn of_two_new_passwords_at_once_only_the_first_counts() {
    let f = Fixture::new();
    let (id, _) = f.account("helper").await;
    let (first, second) = (secret(), secret());
    let name = "account.password.reset";
    let input = |password: &str| json!({"account_id":id, "password":password});
    let one = f.plan(&f.owner, name, &input(&first)).await.unwrap();
    let two = f.plan(&f.owner, name, &input(&second)).await.unwrap();
    let apply = async |plan, input| {
        let ctx = f.owner.fresh().with_approval(plan, &f.owner.principal);
        let call = apply_call(plan, input);
        // The answer gets lost, so the same request arrives twice.
        let done = f.registry.dispatch(&ctx, name, call.clone()).await;
        let again = f.registry.dispatch(&ctx, name, call).await;
        assert_eq!(done.is_ok(), again.is_ok());
        done
    };
    apply(&one, input(&first)).await.unwrap();
    // Whoever got the first text can use it. The second person is told.
    let late = apply(&two, input(&second)).await;
    assert_eq!(code(late), ErrorCode::Conflict);
    f.auth.login("helper", &first, "test").unwrap();
}

#[tokio::test]
async fn a_change_replaces_the_session_and_guessing_the_old_password_is_limited() {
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
    let ctx = renewed(&f, &first.unwrap());
    // After a lost answer the same request arrives again, with a session that
    // is over. The person signs in with the new password.
    let again = f.registry.dispatch(&approved, name, call).await;
    assert_eq!(code(again), ErrorCode::Unauthorized);

    // Wrong tries use up the rest. The quota refills while a slow machine
    // derives keys, so count no exact number.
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
    // They count for this account, and never against its sign-in.
    f.auth.login("helper", &own, "another").unwrap();
}

#[tokio::test]
async fn nobody_outside_keeps_a_person_from_changing_their_password() {
    let f = Fixture::new();
    let (_, password) = f.account("helper").await;
    let ctx = staff(&f.auth, "helper", &password, None);
    // Whoever knows the sign-in name can use up its attempts.
    let mut tries = 0;
    while code(f.auth.login("helper", &secret(), "elsewhere")) != ErrorCode::RateLimited {
        tries += 1;
        assert!(tries < 20);
    }
    let own = choose(&password, &secret());
    f.change(&ctx, "account.password.change", own)
        .await
        .unwrap();
}

#[tokio::test]
async fn letting_somebody_back_in_revives_no_old_session_or_token() {
    let f = Fixture::new();
    let (id, password) = f.account("helper").await;
    assign(&f, id, "admin").await;
    let session = f.auth.login("helper", &password, "test").unwrap();
    let script = token(&f, &context(&f, &session).unwrap()).await;
    let fresh = secret();
    let input = json!({"account_id":id, "password":fresh});
    let active = f.change(&f.owner, "account.enable", input.clone()).await;
    assert_eq!(code(active), ErrorCode::Conflict);
    f.change(&f.owner, "account.disable", json!({"account_id":id}))
        .await
        .unwrap();
    let reset = f
        .change(&f.owner, "account.password.reset", input.clone())
        .await;
    assert_eq!(code(reset), ErrorCode::Conflict);
    assert_eq!(
        code(f.auth.reset_password("helper", &fresh)),
        ErrorCode::Conflict
    );

    let (other, password) = f.account("other").await;
    assign(&f, other, "admin").await;
    let plan = f.plan(&f.owner, "account.enable", &input).await.unwrap();
    assert_eq!(plan.impact.changes["assignments"][0]["role"], "admin");
    f.change(&f.owner, "account.enable", input).await.unwrap();
    assert!(context(&f, &session).is_err());
    assert!(
        f.auth
            .authenticate(&script, PrincipalKind::Api, None)
            .is_err()
    );
    let ctx = staff(&f.auth, "helper", &fresh, None);
    assert!(f.auth.must_choose_password(&ctx.principal));

    // The same rule as for a new password: an admin enables no moderator.
    let (moderator, _) = f.account("moderator").await;
    assign(&f, moderator, "moderator").await;
    f.change(&f.owner, "account.disable", json!({"account_id":moderator}))
        .await
        .unwrap();
    let admin = staff(&f.auth, "other", &password, None);
    let input = json!({"account_id":moderator, "password":secret()});
    let refused = f.change(&admin, "account.enable", input).await;
    assert_eq!(code(refused), ErrorCode::Forbidden);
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
    let before = plan
        .iter()
        .position(|m| m.id == "auth.temporary-passwords-v1")
        .unwrap();
    assert!(store.run_migrations(&plan[..before]).is_err());
}
