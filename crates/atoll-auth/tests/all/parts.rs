//! A token proposes an installation. Only the person confirming it can
//! authorize a recipe to receive a verified round result.
#![cfg(test)]

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_auth::Scope;
use atoll_ops::{
    Call, Context, Mode, Plan, PrincipalKind, parts,
    uploads::{UploadKind, Uploads},
};
use atoll_store::Storage;
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, Timestamp};
use serde_json::{Value, json};

use super::registry::{Fixture, apply_call, staff};

fn upload(f: &Fixture, agent: &Context) -> Value {
    let manifest = br#"
        format = 1
        id = "demo.results"
        version = "1.0.0"
        host = "^1"
        rights = ["players.read", "messages.send"]
        [[provide]]
        kind = "recipe"
        id = "demo.greeting"
        file = "greeting.json"
    "#;
    let recipe = br#"{
        "version":1,"on":{"event":"atoll.round.confirmed","version":1},
        "inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"show","uses":"atoll.notify","constants":{"message":"Good round!"}}]
    }"#;
    let bytes = parts::encode_folder(&BTreeMap::from([
        ("part.toml".into(), manifest.to_vec()),
        ("greeting.json".into(), recipe.to_vec()),
    ]))
    .unwrap();
    let receipt = Uploads::default()
        .receive(
            &f.store,
            &agent.principal,
            UploadKind::Part,
            None,
            bytes.as_slice(),
        )
        .unwrap();
    json!({"upload":receipt.upload.unwrap()})
}

async fn confirm(f: &Fixture, agent: &Context, reviewer: &Context) -> (Context, Call) {
    let input = upload(f, agent);
    let proposal = f
        .registry
        .dispatch(
            &agent.fresh(),
            "part.install",
            Call {
                input: input.clone(),
                mode: Mode::Plan,
                plan_id: None,
            },
        )
        .await
        .unwrap();
    let apply = agent
        .fresh()
        .with_approval_token(proposal["approval_token"].as_str().unwrap());
    let plan: Plan = serde_json::from_value(proposal).unwrap();
    let approve = json!({"plan_id": plan.plan_id, "digest": plan.digest});
    assert_eq!(
        f.plan(agent, "plan.approve", &approve)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    f.change(reviewer, "plan.approve", approve).await.unwrap();
    (apply, apply_call(&plan, input))
}

#[tokio::test]
async fn agent_installs_only_with_live_staff_grants_and_cannot_keep_a_revoked_right() {
    let f = Fixture::new();
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let (reviewer_id, password) = f.account("installer").await;
    let role = |role: &str, remove: bool| json!({"account_id":reviewer_id,"role":role,"scope":scope,"remove":remove});
    for grant in ["admin", "owner"] {
        f.change(&f.owner, "role.assign", role(grant, false))
            .await
            .unwrap();
    }
    let reviewer = staff(&f.auth, "installer", &password, Some(scope.clone()));
    let issued = f
        .change(
            &f.owner,
            "token.create",
            json!({
                "kind":"agent","label":"workflow","scope":scope,
                "capabilities":["parts.read","parts.manage","plans.read","messages.send"],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
            }),
        )
        .await
        .unwrap();
    let agent = f
        .auth
        .context(
            f.auth
                .authenticate_agent(issued["token"].as_str().unwrap(), scope.clone())
                .unwrap(),
        )
        .with_agent_surface("mcp");
    assert!(!agent.principal.allows("players.read"));
    let (apply, call) = confirm(&f, &agent, &reviewer).await;
    f.change(&f.owner, "role.assign", role("owner", true))
        .await
        .unwrap();
    assert!(reviewer.principal.allows("parts.manage"));
    assert!(!reviewer.principal.allows("players.read"));
    let error = f
        .registry
        .dispatch(&apply, "part.install", call)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let list = f
        .registry
        .dispatch(&agent.fresh(), "part.list", Call::default())
        .await
        .unwrap();
    assert_eq!(list["items"], json!([]));

    f.change(&f.owner, "role.assign", role("owner", false))
        .await
        .unwrap();
    let (apply, call) = confirm(&f, &agent, &reviewer).await;
    f.registry
        .dispatch(&apply, "part.install", call)
        .await
        .unwrap();
    let list = f
        .registry
        .dispatch(&agent.fresh(), "part.list", Call::default())
        .await
        .unwrap();
    assert_eq!(list["items"][0]["id"], "demo.results");
    let generation = list["generation"].as_u64().unwrap();
    let allowed = |right: &str| {
        f.store
            .write(|tx| {
                Ok(
                    parts::authorize(&agent, tx, network, generation, "demo.results", right)
                        .is_ok(),
                )
            })
            .unwrap()
    };
    assert!(allowed("players.read"));
    assert!(!agent.principal.allows("players.read"));
    assert!(!allowed("events.publish"));
    f.change(&reviewer, "auth.logout", json!({})).await.unwrap();
    assert!(allowed("players.read"));
    f.change(&f.owner, "role.assign", role("owner", true))
        .await
        .unwrap();
    assert!(!allowed("players.read"));
    assert!(allowed("messages.send"));

    // A different operator can switch the part off, but cannot take over
    // the installation's grants through a routine toggle.
    let (operator_id, password) = f.account("operator").await;
    f.change(
        &f.owner,
        "role.assign",
        json!({
            "account_id":operator_id,"role":"owner","scope":scope
        }),
    )
    .await
    .unwrap();
    let operator = staff(&f.auth, "operator", &password, Some(scope));
    let target = json!({"id":"demo.results"});
    f.change(&operator, "part.disable", target.clone())
        .await
        .unwrap();
    assert_eq!(
        f.change(&operator, "part.enable", target)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert!(
        parts::active(&f.store, network)
            .unwrap()
            .part("demo.results")
            .is_none()
    );
}

const READ: &str = "trail.progress.read";
const EDIT: &str = "trail.progress.edit";

/// One event is enough to introduce a right. Nothing here has to run.
fn folder(id: &str, version: &str, rights: &[&str]) -> BTreeMap<String, Vec<u8>> {
    let event = br#"{"version":1,"json_schema":{"type":"object","properties":{},"additionalProperties":false}}"#;
    let mut manifest = format!(
        "format = 1\nid = \"{id}\"\nversion = \"{version}\"\nhost = \"^1\"\nrights = {rights:?}\n"
    );
    let mut files = BTreeMap::new();
    for (i, right) in rights.iter().enumerate() {
        manifest.push_str(&format!(
            "[[provide]]\nkind = \"event\"\nid = \"{id}.event{i}\"\nfile = \"event{i}.json\"\nright = \"{right}\"\n"
        ));
        files.insert(format!("event{i}.json"), event.to_vec());
    }
    files.insert("part.toml".into(), manifest.into_bytes());
    files
}

fn stage(f: &Fixture, staff: &Context, files: &BTreeMap<String, Vec<u8>>) -> Value {
    let bytes = parts::encode_folder(files).unwrap();
    let receipt = Uploads::default()
        .receive(
            &f.store,
            &staff.principal,
            UploadKind::Part,
            None,
            bytes.as_slice(),
        )
        .unwrap();
    json!(receipt.upload.unwrap())
}

async fn install(
    f: &Fixture,
    staff: &Context,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<Value, ApiError> {
    let input = json!({"upload":stage(f, staff, files)});
    f.change(staff, "part.install", input).await
}

/// The next request of somebody who stays signed in. The host resolves the
/// session each time as well.
fn request(f: &Fixture, session: &str, scope: &Scope) -> Context {
    let kind = PrincipalKind::Staff;
    let principal = f.auth.authenticate(session, kind, Some(scope.clone()));
    f.auth.context(principal.unwrap())
}

async fn give(f: &Fixture, id: AccountId, role: &str, scope: &Scope) {
    let input = json!({"account_id":id,"role":role,"scope":scope});
    f.change(&f.owner, "role.assign", input).await.unwrap();
}

fn token(kind: &str, scope: Option<&Scope>) -> Value {
    json!({
        "kind":kind, "label":"tracker", "scope":scope, "capabilities":[READ],
        "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
    })
}

#[tokio::test]
async fn owners_and_administrators_hold_the_rights_of_a_part_and_hand_them_on() {
    let f = Fixture::new();
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let (id, password) = f.account("chief").await;
    give(&f, id, "owner", &scope).await;
    let session = f.auth.login("chief", &password, "test").unwrap();
    let chief = || request(&f, &session.token, &scope);
    let role = json!({"name":"guide","capabilities":[READ]});
    let early = f.change(&f.owner, "role.create", role.clone()).await;
    assert_eq!(early.unwrap_err().code, ErrorCode::Forbidden);

    // The review names what the part introduces beside what it asks for.
    let files = folder("trail.quests", "1.0.0", &[READ, EDIT]);
    let install = chief();
    let input = json!({"upload":stage(&f, &install, &files)});
    let plan = f.plan(&install, "part.install", &input).await.unwrap();
    let changes = &plan.impact.changes;
    assert_eq!(changes["rights"], json!([EDIT, READ]));
    assert_eq!(changes["defines"], json!([EDIT, READ]));
    assert_eq!(changes["blocked"], json!([]));
    assert!(!install.principal.allows(READ));
    f.change(&install, "part.install", input).await.unwrap();
    // A request keeps to what it began with. The next one of the same
    // session has the right, so nobody needs to sign in again.
    assert!(!install.principal.allows(READ));
    assert!(chief().principal.allows(READ));
    // A session without a network reads the records of none.
    assert!(!f.owner.principal.allows(READ));

    let holders = async || {
        let input = json!({"assignable":{"network":network}});
        let roles = f.read("role.list", input).await;
        roles
            .as_array()
            .unwrap()
            .iter()
            .filter(|role| {
                let grants = role["capabilities"].as_array().unwrap();
                grants.contains(&json!(READ))
            })
            .map(|role| role["name"].as_str().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let names = |names: &[&str]| -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    };
    assert_eq!(holders().await, names(&["admin", "owner"]));
    f.change(&f.owner, "role.create", role).await.unwrap();
    assert_eq!(holders().await, names(&["admin", "guide", "owner"]));
    let (id, password) = f.account("mira").await;
    give(&f, id, "guide", &scope).await;
    let mira = staff(&f.auth, "mira", &password, Some(scope.clone()));
    assert!(mira.principal.allows(READ));
    assert!(!mira.principal.allows(EDIT));

    // A token for every network would hold the right where nobody gave it.
    let wide = f.change(&f.owner, "token.create", token("api", None)).await;
    assert_eq!(wide.unwrap_err().code, ErrorCode::InvalidInput);
    for kind in ["api", "agent"] {
        let issued = f
            .change(&f.owner, "token.create", token(kind, Some(&scope)))
            .await
            .unwrap();
        let secret = issued["token"].as_str().unwrap();
        let program = if kind == "api" {
            f.auth
                .authenticate(secret, PrincipalKind::Api, Some(scope.clone()))
        } else {
            f.auth.authenticate_agent(secret, scope.clone())
        }
        .unwrap();
        assert!(program.allows(READ), "{kind}");
        assert!(!program.allows(EDIT), "{kind}");
    }
}

#[tokio::test]
async fn the_rights_of_a_part_end_with_it_and_a_namesake_inherits_nothing() {
    let f = Fixture::new();
    let scopes = [NetworkId::generate(), NetworkId::generate()].map(Scope::Network);
    let (chief_id, chief_password) = f.account("chief").await;
    let (mira_id, mira_password) = f.account("mira").await;
    let session = f.auth.login("chief", &chief_password, "test").unwrap();
    let chief = |network: usize| request(&f, &session.token, &scopes[network]);
    let files = folder("trail.quests", "1.0.0", &[READ, EDIT]);
    for (i, scope) in scopes.iter().enumerate() {
        give(&f, chief_id, "owner", scope).await;
        install(&f, &chief(i), &files).await.unwrap();
    }
    let role = json!({"name":"guide","capabilities":[READ,"content.read"]});
    f.change(&f.owner, "role.create", role).await.unwrap();
    // Requests that began with the right lose it all the same.
    let mut guides = Vec::new();
    let mut programs = Vec::new();
    for scope in &scopes {
        give(&f, mira_id, "guide", scope).await;
        let mira = staff(&f.auth, "mira", &mira_password, Some(scope.clone()));
        assert!(mira.principal.allows(READ));
        guides.push(mira);
        let issued = f
            .change(&f.owner, "token.create", token("api", Some(scope)))
            .await
            .unwrap();
        programs.push(
            f.auth
                .authenticate(
                    issued["token"].as_str().unwrap(),
                    PrincipalKind::Api,
                    Some(scope.clone()),
                )
                .unwrap(),
        );
    }
    let policies = [Some(&scopes[0]), None];
    for scope in policies {
        let rules = json!({"scope":scope,"rules":{"allow":[READ, EDIT, "content.read"]}});
        f.change(&f.owner, "agent.policy.set", rules).await.unwrap();
    }
    let allowed = async |scope: Option<&Scope>| {
        let policy = f.read("agent.policy.get", json!({"scope":scope})).await;
        policy["rules"]["allow"].clone()
    };

    // An update that no longer names a right ends it in this network only.
    let next = folder("trail.quests", "1.1.0", &[EDIT]);
    let input = json!({"id":"trail.quests","upload":stage(&f, &chief(0), &next)});
    let plan = f.plan(&chief(0), "part.update", &input).await.unwrap();
    let notice = format!("Roles and tokens lose the right {READ}");
    let affected = plan.impact.changes["affected"].as_array().unwrap();
    assert!(affected.contains(&json!(notice)), "{affected:?}");
    f.change(&chief(0), "part.update", input).await.unwrap();
    assert!(!chief(0).principal.allows(READ));
    assert!(chief(0).principal.allows(EDIT));
    assert!(!guides[0].principal.allows(READ));
    assert!(guides[0].principal.allows("content.read"));
    assert!(!programs[0].allows(READ));
    assert_eq!(allowed(policies[0]).await, json!(["content.read", EDIT]));
    assert!(chief(1).principal.allows(READ));
    assert!(guides[1].principal.allows(READ));
    assert!(programs[1].allows(READ));
    assert_eq!(allowed(None).await, json!(["content.read", EDIT, READ]));

    let remove = json!({"id":"trail.quests","data":"keep"});
    for i in 0..scopes.len() {
        f.change(&chief(i), "part.remove", remove.clone())
            .await
            .unwrap();
        assert!(!chief(i).principal.allows(EDIT));
    }
    assert!(!guides[1].principal.allows(READ));
    assert!(!programs[1].allows(READ));
    for scope in policies {
        assert_eq!(allowed(scope).await, json!(["content.read"]));
    }
    let roles = f.read("role.list", json!({})).await;
    let mut roles = roles.as_array().unwrap().iter();
    let guide = roles.find(|role| role["name"] == "guide").unwrap();
    assert_eq!(guide["capabilities"], json!(["content.read"]));

    // Whoever held the right of the old part holds nothing of this one.
    let camp = folder("camp.paths", "1.0.0", &[READ]);
    install(&f, &chief(0), &camp).await.unwrap();
    assert!(chief(0).principal.allows(READ));
    assert!(!guides[0].principal.allows(READ));
    assert!(!programs[0].allows(READ));
    // The same holds for the old part itself, once it comes back.
    install(&f, &chief(1), &files).await.unwrap();
    assert!(chief(1).principal.allows(READ));
    assert!(!guides[1].principal.allows(READ));
    assert!(!programs[1].allows(READ));
}

#[test]
fn old_stores_and_backups_protect_references_before_the_first_edit()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{Kraken, ListFilter, Schema};
    use atoll_store::{
        ReadTransaction, Store, Table, WriteTransaction,
        backup::{BackupOptions, RecoveryKey, Repository},
    };
    use atoll_types::ContentId;

    let root = tempfile::tempdir()?;
    let original = root.path().join("original");
    let store = Store::open(&original)?;
    let plan = atoll_auth::STORE_MIGRATIONS;
    let before = plan
        .iter()
        .position(|m| m.id == "kraken.reverse-references-v1")
        .unwrap();
    store.run_migrations(&plan[..before])?;
    let network = NetworkId::generate();
    let cms = Kraken::new(store.clone(), network);
    let mut schema = Schema::new("card", 1, json!({"type":"object"}));
    schema.references.insert("/link".into(), "card".into());
    cms.register_schema(schema)?;
    let target = cms.create("test:target".parse()?, "card", 1, json!({}))?;
    let mut users = Vec::new();
    for i in 0..101 {
        let row = cms.create(
            format!("test:card{i}").parse()?,
            "card",
            1,
            json!({"link":target.id}),
        )?;
        users.push(row.id);
    }
    let retired = users.pop().unwrap();
    cms.delete(retired, 1)?;
    // Reproduce the previous disk layout. It has immutable edges, schema
    // and namespace lists, but no headers or members for reverse links.
    const MEMBERS: Table<(NetworkId, ListFilter, Option<ContentId>), Value> =
        Table::new("kraken.members", 1);
    store.write(|tx| {
        for (key, _) in tx.scan(MEMBERS)? {
            if matches!(key.1, ListFilter::References(_)) {
                tx.delete(MEMBERS, &key, None)?;
            }
        }
        Ok(())
    })?;
    drop(cms);
    let key = RecoveryKey::generate()?;
    let repo = Repository::init(root.path().join("repo"), &key.recipient())?;
    let backup = store.backup(
        &repo,
        &BackupOptions {
            dedup_key: [7; 32].into(),
            max_bytes: None,
            created_at: None,
        },
    )?;
    drop(store);
    let restored = root.path().join("restored");
    repo.restore(Some(&backup.id), &key, &restored)?;
    for directory in [original, restored] {
        let store = Store::open(directory)?;
        store.run_migrations(plan)?;
        assert!(store.run_migrations(plan)?.is_empty());
        assert!(store.run_migrations(&plan[..before]).is_err());
        let cms = Kraken::new(store, network);
        let filter = ListFilter::References(target.id);
        let found = cms.list(&filter, 100, None)?;
        assert_eq!(found.items.len(), users.len());
        assert!(found.next_cursor.is_none());
        assert!(found.items.iter().all(|row| row.id != retired));
        assert_eq!(
            cms.delete(target.id, 1).unwrap_err().code,
            ErrorCode::Conflict
        );
        cms.update(users[0], 1, 1, json!({}))?;
        assert_eq!(cms.list(&filter, 100, None)?.items.len(), 99);
    }
    Ok(())
}
