//! Duty templates and staff identity checks at the operation boundary.
#![cfg(test)]

mod insights;
mod player_list;

use std::{sync::Arc, time::Duration};

use atoll_ai::fake::{FakeProvider, Reply};
use atoll_auth::{
    Authenticator, Issued, Role, Scope,
    players::{PlayerSession, Subject},
    registry,
};
use atoll_moderation::{cases, support};
use atoll_ops::{Call, Context, Mode, Plan, Principal, PrincipalKind, Registry};
use atoll_store::{Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, OperationId, Timestamp,
    players::{Destination, Identity, IdentityHistory, PlayerRef, Profile},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::Notify;

async fn change(registry: &Registry, owner: &Context, name: &str, input: Value) -> Value {
    let mut call = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&owner.fresh(), name, call.clone())
            .await
            .unwrap(),
    )
    .unwrap();
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    registry
        .dispatch(
            &owner.fresh().with_approval(&plan, &owner.principal),
            name,
            call,
        )
        .await
        .unwrap()
}

struct Fixture {
    auth: Authenticator,
    store: Store,
    registry: Registry,
    owner: Issued,
    helper: Issued,
    network: NetworkId,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let registry = registry().unwrap();
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let owner = auth.login("owner", &password, "test").unwrap();
        let global = auth.context(
            auth.authenticate(&owner.token, PrincipalKind::Staff, None)
                .unwrap(),
        );
        // Sharing a visible name with a privileged account confers no authority.
        let password = OperationId::generate().to_string();
        let id = change(
            &registry,
            &global,
            "account.create",
            json!({"handle":"helper", "display_name":"Owner", "password":password}),
        )
        .await;
        let network = NetworkId::generate();
        change(
            &registry,
            &global,
            "role.assign",
            json!({"account_id":id, "scope":Scope::Network(network), "role":"supporter"}),
        )
        .await;
        auth.reset_password("helper", &password).unwrap();
        let helper = auth.login("helper", &password, "test").unwrap();
        Self {
            auth,
            store,
            registry,
            owner,
            helper,
            network,
            _dir: dir,
        }
    }

    fn staff(&self, session: &Issued, network: Option<NetworkId>) -> Context {
        self.auth.context(
            self.auth
                .authenticate(
                    &session.token,
                    PrincipalKind::Staff,
                    network.map(Scope::Network),
                )
                .unwrap(),
        )
    }

    async fn query(&self, ctx: &Context, name: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &ctx.fresh(),
                name,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn read<T: DeserializeOwned>(&self, ctx: &Context, name: &str, input: Value) -> T {
        serde_json::from_value(self.query(ctx, name, input).await.unwrap()).unwrap()
    }

    fn login(&self, subject: Subject, name: &str) -> PlayerSession {
        self.auth
            .player_login(
                subject,
                Profile {
                    name: name.into(),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "lobby".into(),
                },
            )
            .unwrap()
    }
}

#[tokio::test]
async fn duties_are_separately_assignable_and_support_is_network_scoped() {
    let f = Fixture::new().await;
    let owner = f.staff(&f.owner, None);
    assert!(
        !f.registry
            .descriptors(&owner.principal)
            .any(|op| op.name.starts_with("player."))
    );
    let group = f
        .auth
        .authenticate(
            &f.owner.token,
            PrincipalKind::Staff,
            Some(Scope::Group(atoll_types::GroupId::generate())),
        )
        .unwrap();
    assert!(!group.allows("players.identity"));
    let roles: Vec<Role> = f.read(&owner, "role.list", json!({})).await;
    let duties = [
        ("supporter", "support.respond"),
        ("duty.evidence", "moderation.evidence"),
        ("duty.sanctions", "moderation.sanction"),
        ("duty.appeals", "moderation.appeal"),
        ("duty.privacy", "privacy.erase"),
        ("duty.audit", "audit.read"),
        ("duty.identity", "players.identity"),
        ("duty.links", "players.links"),
    ];
    for (name, _) in duties {
        let role = roles.iter().find(|r| r.name == name).unwrap();
        for (other, grant) in duties {
            assert_eq!(role.capabilities.contains(grant), name == other);
        }
    }

    // Reading the audit log covers the content history as well.
    let auditor = roles.iter().find(|r| r.name == "duty.audit").unwrap();
    assert!(auditor.capabilities.contains("cms.audit"));
    for grant in [
        "content.read",
        "content.write",
        "content.publish",
        "cms.write",
        "cms.review",
    ] {
        assert!(!auditor.capabilities.contains(grant), "{grant}");
    }

    let agent = f.staff(&f.helper, Some(f.network)).principal;
    assert!(agent.allows("support.respond"));
    assert!(agent.allows("players.read"));
    assert!(!agent.allows("players.sessions"));
    for (_, grant) in &duties[1..] {
        assert!(!agent.allows(grant));
    }
    let elsewhere = f.staff(&f.helper, Some(NetworkId::generate())).principal;
    assert!(!elsewhere.allows("players.read"));

    // Neither social grants nor a local caller claiming staff capabilities
    // can substitute for the staff session checked by the handler.
    let leader = Principal::new("participant", ["rank.owner", "group.leader"]);
    let impostor = Principal::new(&owner.principal.id, ["auth.admin", "audit.read"]);
    for caller in [agent, leader, impostor] {
        let ctx = f.auth.context(caller);
        for name in ["account.list", "audit.query"] {
            let result = f.query(&ctx, name, json!({})).await;
            assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
        }
    }
}

#[tokio::test]
async fn a_conversation_only_goes_to_somebody_who_can_answer_it() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    let owner = f.staff(&f.owner, Some(f.network));
    let ticket = f
        .store
        .write(|tx| {
            let (player, key) = (PlayerRef::generate(), OperationId::generate());
            let now = Timestamp::now();
            let sent = support::send(tx, f.network, player, key, "Help", support::Via::Game, now)?;
            Ok(sent.ticket)
        })
        .unwrap();
    let password = OperationId::generate().to_string();
    let newcomer = json!({"handle":"newcomer", "display_name":"Newcomer", "password":password});
    let id = change(&f.registry, &global, "account.create", newcomer).await;
    let role = json!({"account_id":id, "scope":Scope::Network(f.network), "role":"supporter"});
    change(&f.registry, &global, "role.assign", role).await;
    // Until the newcomer has chosen a password, neither the list nor the
    // operation takes the account.
    let offered = async || {
        let people: Vec<Value> = f.read(&owner, "support.responders", json!({})).await;
        people.iter().any(|person| person["id"] == id)
    };
    let assign = json!({"id":ticket, "expected_revision":1, "assignee":id});
    assert!(!offered().await);
    let plan = Call {
        input: assign.clone(),
        mode: Mode::Plan,
        plan_id: None,
    };
    let refused = f
        .registry
        .dispatch(&owner.fresh(), "support.assign", plan)
        .await;
    assert!(matches!(refused, Err(e) if e.code == ErrorCode::InvalidInput));
    f.auth.reset_password("newcomer", &password).unwrap();
    assert!(offered().await);
    let receipt = change(&f.registry, &owner, "support.assign", assign).await;
    assert_eq!(receipt["assignee"], id);
}

#[tokio::test]
async fn whoever_only_issues_sanctions_gets_limits_but_no_cases() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    let owner = f.staff(&f.owner, Some(f.network));
    let subject = Subject {
        network: f.network,
        player: "00000000-0000-4000-8000-000000000007".parse().unwrap(),
    };
    f.login(subject, "Diver");
    let player: PlayerRef = f
        .read(&owner, "player.lookup", json!({"name":"Diver"}))
        .await;
    let open = json!({"subject":player, "reason":"Check the pier"});
    let case = change(&f.registry, &owner, "moderation.case.open", open).await;
    let reassign = |id: &Value| Call {
        input: json!({"id":case["case_id"], "expected_revision":1, "assignee":id}),
        mode: Mode::Plan,
        plan_id: None,
    };
    for (handle, role, cases) in [
        ("warden", "duty.sanctions", false),
        ("watch", "moderator", true),
    ] {
        let password = OperationId::generate().to_string();
        let account = json!({"handle":handle, "display_name":"Staff", "password":password});
        let id = change(&f.registry, &global, "account.create", account).await;
        let grant = json!({"account_id":id, "scope":Scope::Network(f.network), "role":role});
        change(&f.registry, &global, "role.assign", grant).await;
        f.auth.reset_password(handle, &password).unwrap();
        let people: Vec<Value> = f
            .read(&owner, "moderation.staff.candidates", json!({}))
            .await;
        assert!(people.iter().any(|person| person["id"] == id), "{handle}");
        let given = f
            .registry
            .dispatch(&owner.fresh(), "moderation.case.reassign", reassign(&id))
            .await;
        assert_eq!(given.is_ok(), cases, "{handle}");
    }
}

#[tokio::test]
async fn names_can_move_between_profiles_but_references_cannot() {
    let f = Fixture::new().await;
    let owner = f.staff(&f.owner, Some(f.network));
    let helper = f.staff(&f.helper, Some(f.network));
    let original = Subject {
        network: f.network,
        player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
    };
    let login = f.login(original, "Owner");
    let player = f.auth.player_context(&login).unwrap();
    assert!(f.registry.descriptors(&player.principal).next().is_none());
    let denied = f.query(&player, "account.list", json!({})).await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));

    // The entire restricted payload must be a typed opaque reference.
    let old_name = json!({"name":"OWNER"});
    let reference: PlayerRef = f.read(&helper, "player.lookup", old_name.clone()).await;
    assert_eq!(player.principal.id, reference.to_string());
    let target = json!({"reference":reference});
    for operation in ["player.resolve", "player.history", "player.sessions"] {
        let result = f.query(&helper, operation, target.clone()).await;
        assert!(matches!(result, Err(e) if e.code == ErrorCode::Forbidden));
    }
    let renamed = Profile {
        name: "Renamed".into(),
        skin: None,
    };
    f.auth.update_profile(&login, renamed.clone()).unwrap();
    let absent = f.query(&helper, "player.lookup", old_name.clone()).await;
    assert!(matches!(absent, Err(e) if e.code == ErrorCode::NotFound));
    let before: IdentityHistory = f.read(&owner, "player.history", target.clone()).await;
    assert_eq!(before.names.len(), 2);
    assert_eq!(before.names[0].value, "Owner");
    assert_eq!(before.names[0].valid_from, login.session().started_at);
    assert_eq!(
        before.names[0].valid_until,
        Some(before.names[1].valid_from)
    );
    assert_eq!(before.names[1].value, renamed.name);
    assert!(before.names[1].valid_until.is_none());
    assert_eq!(before.skins.len(), 1);
    assert!(before.skins[0].value.is_none());
    assert!(before.skins[0].valid_until.is_none());

    let changed = Profile {
        skin: Some("skin-marker".into()),
        ..renamed
    };
    f.auth.update_profile(&login, changed.clone()).unwrap();
    let second = Subject {
        player: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
        ..original
    };
    f.login(second, "Owner");
    let reused: Identity = f.read(&owner, "player.resolve", old_name.clone()).await;
    assert_eq!(reused.player, second.player);
    assert_ne!(reused.reference, reference);
    assert_eq!(
        f.query(&helper, "player.lookup", old_name).await.unwrap(),
        json!(reused.reference)
    );
    assert_eq!(
        f.query(&helper, "player.lookup", json!({"name":"renamed"}))
            .await
            .unwrap(),
        json!(reference)
    );
    let current: Identity = f.read(&owner, "player.resolve", target.clone()).await;
    assert_eq!(current.player, original.player);
    assert!(current.profile == changed);
    let after: IdentityHistory = f.read(&owner, "player.history", target.clone()).await;
    assert!(before.names == after.names);
    assert_eq!(after.skins.len(), 2);
    assert_eq!(after.skins[0].valid_from, login.session().started_at);
    assert_eq!(after.skins[0].valid_until, Some(after.skins[1].valid_from));
    assert_eq!(after.skins[1].value, changed.skin);
    assert!(after.skins[1].valid_until.is_none());
    assert_eq!(
        f.query(&owner, "player.sessions", target.clone())
            .await
            .unwrap(),
        json!([login.session()])
    );

    let other = Subject {
        network: NetworkId::generate(),
        ..original
    };
    f.login(other, "Renamed");
    let elsewhere = f.staff(&f.owner, Some(other.network));
    let separate: Identity = f
        .read(
            &elsewhere,
            "player.resolve",
            json!({"player":original.player}),
        )
        .await;
    assert_ne!(separate.reference, reference);
    assert!(separate.profile.skin.is_none());
    for operation in ["player.resolve", "player.history", "player.sessions"] {
        let result = f.query(&elsewhere, operation, target.clone()).await;
        assert!(matches!(result, Err(e) if e.code == ErrorCode::NotFound));
    }
    let global = f.staff(&f.owner, None);
    let audit = f
        .query(
            &global,
            "audit.query",
            json!({"operation":"player.resolve"}),
        )
        .await
        .unwrap();
    let rows = audit["items"].as_array().unwrap();
    let digest = |reference: PlayerRef| atoll_ops::audit::resource_target(&[reference.to_string()]);
    for (outcome, player) in [
        ("success", reference),
        ("success", reused.reference),
        ("success", separate.reference),
        ("denied", reference),
    ] {
        let expected = digest(player);
        assert!(
            rows.iter()
                .any(|row| row["outcome"] == outcome && row["target"] == expected)
        );
    }
    for operation in ["player.lookup", "player.history", "player.sessions"] {
        let audit = f
            .query(&global, "audit.query", json!({"operation":operation}))
            .await
            .unwrap();
        let expected = digest(reference);
        assert!(
            audit["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["target"] == expected && row["outcome"] == "success")
        );
        assert!(!audit.to_string().contains(&reference.to_string()));
    }
    let encoded = audit.to_string();
    for marker in [
        original.player.to_string(),
        reference.to_string(),
        changed.name,
        changed.skin.unwrap(),
    ] {
        assert!(!encoded.contains(&marker));
    }
}

#[tokio::test]
async fn built_in_roles_reach_the_moderation_assist_and_support_summary() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    let password = OperationId::generate().to_string();
    let id = change(
        &f.registry,
        &global,
        "account.create",
        json!({"handle":"watcher", "display_name":"Watcher", "password":password}),
    )
    .await;
    change(
        &f.registry,
        &global,
        "role.assign",
        json!({"account_id":id, "scope":Scope::Network(f.network), "role":"viewer"}),
    )
    .await;
    f.auth.reset_password("watcher", &password).unwrap();
    let viewer = f.auth.login("watcher", &password, "test").unwrap();

    let owner = f.staff(&f.owner, Some(f.network));
    let status = f
        .query(&owner, "moderation.assist.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["off_reason"], "disabled");
    let summary = f
        .query(&owner, "moderation.support.summary", json!({}))
        .await
        .unwrap();
    assert_eq!(summary["open"], 0);
    f.login(
        Subject {
            network: f.network,
            player: "00000000-0000-4000-8000-000000000009".parse().unwrap(),
        },
        "Counted",
    );
    let players = f.query(&owner, "player.summary", json!({})).await.unwrap();
    assert_eq!(players["known"], 1);
    assert_eq!(players["online"], 1);
    assert_eq!(players["sessions_24h"], 1);
    assert_eq!(players["hourly_starts"][23], 1);
    assert!(!players.to_string().contains("Counted"));
    for grant in [
        "discord.manage",
        "moderation.assist",
        "moderation.assist.manage",
    ] {
        assert!(owner.principal.allows(grant), "{grant}");
    }

    for session in [&viewer, &f.helper] {
        let ctx = f.staff(session, Some(f.network));
        for name in ["moderation.assist.status", "moderation.support.summary"] {
            let result = f.query(&ctx, name, json!({})).await;
            assert!(
                matches!(result, Err(e) if e.code == ErrorCode::Forbidden),
                "{name}"
            );
        }
        assert!(!ctx.principal.allows("moderation.assist"));
    }
}

#[tokio::test]
async fn the_evidence_duty_alone_opens_no_assessment() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    let password = OperationId::generate().to_string();
    let id = change(
        &f.registry,
        &global,
        "account.create",
        json!({"handle":"evidence", "display_name":"Evidence", "password":password}),
    )
    .await;
    f.auth.reset_password("evidence", &password).unwrap();
    let assign = async |role: &str| {
        let input = json!({"account_id":id, "scope":Scope::Network(f.network), "role":role});
        change(&f.registry, &global, "role.assign", input).await;
        // Sign in again, so that the new role counts.
        let session = f.auth.login("evidence", &password, "test").unwrap();
        f.staff(&session, Some(f.network))
    };
    let case = json!({"id": atoll_types::CaseId::generate()});
    let get = "moderation.assist.get";

    let duty = assign("duty.evidence").await;
    assert!(duty.principal.allows("moderation.assist"));
    let review = json!({"id": case["id"], "accepted": true});
    for (name, input) in [
        (get, &case),
        ("moderation.assist.review", &review),
        ("moderation.assist.triage", &case),
    ] {
        let error = f.query(&duty, name, input.clone()).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden, "{name}");
        let next = error.details["guidance"].as_str().unwrap();
        assert!(next.contains("moderation.read"), "{name}: {next}");
    }
    // The base role carries the right to read cases.
    let moderator = assign("moderator").await;
    let seen = f.query(&moderator, get, case.clone()).await.unwrap();
    assert_eq!(seen["annotations"], json!([]));
}

#[tokio::test]
async fn only_admins_and_owners_name_the_discord_application() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    let mut sessions = Vec::new();
    for (role, allowed) in [("moderator", false), ("admin", true)] {
        let password = OperationId::generate().to_string();
        let id = change(
            &f.registry,
            &global,
            "account.create",
            json!({"handle":role, "display_name":role, "password":password}),
        )
        .await;
        change(
            &f.registry,
            &global,
            "role.assign",
            json!({"account_id":id, "scope":Scope::Network(f.network), "role":role}),
        )
        .await;
        f.auth.reset_password(role, &password).unwrap();
        sessions.push((
            role,
            allowed,
            f.auth.login(role, &password, "test").unwrap(),
        ));
    }
    for (role, allowed, session) in &sessions {
        let ctx = f.staff(session, Some(f.network));
        let plan = f
            .registry
            .dispatch(
                &ctx.fresh(),
                "discord.configure",
                Call {
                    input: json!({"public_key": "0123456789abcdef".repeat(4)}),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await;
        assert_eq!(plan.is_ok(), *allowed, "{role}");
        let read = f.query(&ctx, "discord.get", json!({})).await;
        assert_eq!(read.is_ok(), *allowed, "{role}");
        // The operations that took an account ID on trust are gone.
        assert!(
            !f.registry
                .descriptors(&ctx.principal)
                .any(|op| op.name.starts_with("discord.link.")),
            "{role}"
        );
    }
}

#[tokio::test]
async fn assigning_the_retired_integration_role_warns() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    for (role, warned) in [("integration.discord", true), ("moderator", false)] {
        let call = Call {
            input: json!({"account_id":f.helper.account_id, "scope":null, "role":role}),
            mode: Mode::Plan,
            plan_id: None,
        };
        let raw = f
            .registry
            .dispatch(&global.fresh(), "role.assign", call)
            .await
            .unwrap();
        let plan: Plan = serde_json::from_value(raw).unwrap();
        let found = plan
            .impact
            .warnings
            .iter()
            .any(|warning| warning.contains("retired"));
        assert_eq!(found, warned, "{role}");
    }
}

/// Triage turned on with a scripted provider, one case and one moderator.
struct Assist {
    f: Fixture,
    fake: FakeProvider,
    /// The owner, who watches from another session.
    reader: Context,
    case: Value,
    moderator: Issued,
    password: String,
}

impl Assist {
    async fn new() -> Self {
        let f = Fixture::new().await;
        let reader = f.staff(&f.owner, Some(f.network));
        let fake = FakeProvider::start([]).await.unwrap();
        let provider = json!({"kind":"local", "endpoint":fake.endpoint(), "model":"fake-local"});
        let provider = json!({"provider": provider});
        change(&f.registry, &reader, "assistant.configure", provider).await;
        let enable = json!({"enabled": true});
        change(&f.registry, &reader, "moderation.assist.configure", enable).await;

        let player = Subject {
            network: f.network,
            player: "00000000-0000-4000-8000-000000000007".parse().unwrap(),
        };
        f.login(player, "Reported");
        let name = json!({"name": "Reported"});
        let subject: PlayerRef = f.read(&reader, "player.lookup", name).await;
        let (staff, reason) = (f.owner.account_id, "Insults everybody".to_owned());
        let filed = f
            .store
            .write(|tx| {
                let now = Timestamp::now();
                Ok(cases::open(
                    tx,
                    f.network,
                    staff,
                    subject,
                    reason,
                    &[],
                    now,
                )?)
            })
            .unwrap();

        let global = f.staff(&f.owner, None);
        let password = OperationId::generate().to_string();
        let account = json!({"handle":"asker", "display_name":"Asker", "password":password});
        let id = change(&f.registry, &global, "account.create", account).await;
        let role = json!({"account_id":id, "scope":Scope::Network(f.network), "role":"moderator"});
        change(&f.registry, &global, "role.assign", role).await;
        f.auth.reset_password("asker", &password).unwrap();
        let moderator = f.auth.login("asker", &password, "test").unwrap();
        Self {
            fake,
            reader,
            case: json!({"id": filed.case_id}),
            moderator,
            password,
            f,
        }
    }

    fn step(&self, registry: &Registry) {
        registry
            .run_job_step(&self.f.store, |owner| self.f.auth.job_context(owner))
            .unwrap();
    }

    /// Ask as the moderator and wait until the provider holds the request.
    async fn ask(&self) -> (Value, Arc<Notify>) {
        let ctx = self.f.staff(&self.moderator, Some(self.f.network));
        self.ask_as(&ctx).await
    }

    async fn ask_as(&self, ctx: &Context) -> (Value, Arc<Notify>) {
        let release = Arc::new(Notify::new());
        let answer = json!({"score":64, "labels":["harassment"], "uncertainty":"medium",
            "summary":"Player A insults others.", "sources":[0]});
        let held = Reply::Held(release.clone(), answer.to_string());
        self.fake.push(held);
        let before = self.fake.requests().len();
        let triage = "moderation.assist.triage";
        let job = change(&self.f.registry, ctx, triage, self.case.clone()).await;
        tokio::time::timeout(Duration::from_secs(60), async {
            while self.fake.requests().len() == before {
                self.step(&self.f.registry);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("the request was never sent");
        (job, release)
    }

    async fn sign_out(&self) {
        let ctx = self.f.staff(&self.moderator, None);
        change(&self.f.registry, &ctx, "auth.logout", json!({})).await;
        let (token, kind) = (&self.moderator.token, PrincipalKind::Staff);
        assert!(self.f.auth.authenticate(token, kind, None).is_err());
    }

    async fn change_account(&self, name: &str, mut input: Value) {
        input["account_id"] = json!(self.moderator.account_id);
        let global = self.f.staff(&self.f.owner, None);
        change(&self.f.registry, &global, name, input).await;
    }

    /// Run the job to its end and read the case as the owner.
    async fn ended(&self, registry: &Registry) -> Value {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                self.step(registry);
                let get = "moderation.assist.get";
                let seen = self.f.query(&self.reader, get, self.case.clone()).await;
                let seen = seen.unwrap();
                let state = seen["request"]["state"].as_str().unwrap();
                if !matches!(state, "queued" | "running") {
                    return seen;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .expect("the job never ended")
    }

    /// Tokens charged and tokens held by open requests.
    async fn tokens(&self) -> (u64, u64) {
        let status: Value = self
            .f
            .read(&self.reader, "assistant.status", json!({}))
            .await;
        let count = |field: &str| status["usage"][field].as_u64().unwrap();
        (count("tokens_used"), count("tokens_reserved"))
    }

    /// Wait until no request is open and return the tokens charged.
    async fn charged(&self) -> u64 {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let (used, reserved) = self.tokens().await;
                if reserved == 0 {
                    return used;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the request was never settled")
    }
}

#[tokio::test]
async fn an_assessment_goes_on_when_its_requester_signs_out() {
    let a = Assist::new().await;
    let (job, release) = a.ask().await;
    let (_, reserved) = a.tokens().await;
    a.sign_out().await;
    // Several looks at the job without a session, then the answer.
    for _ in 0..3 {
        a.step(&a.f.registry);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    release.notify_one();
    let seen = a.ended(&a.f.registry).await;
    assert_eq!(seen["request"]["state"], "committed", "{seen}");
    let annotation = &seen["annotations"][0];
    assert_eq!(annotation["assessment"]["score"], 64);
    assert_eq!(annotation["requested_by"], json!(a.moderator.account_id));
    let used = a.charged().await;
    assert!(0 < used && used < reserved, "{used} of {reserved}");

    // The moderator signs in again and finds the finished job.
    let again = a.f.auth.login("asker", &a.password, "test").unwrap();
    let again = a.f.staff(&again, Some(a.f.network));
    let found = a.f.query(&again, "job.get", job).await.unwrap();
    assert_eq!(found["state"], "committed");
}

#[tokio::test]
async fn a_restart_after_the_sign_out_records_an_interrupted_attempt() {
    let a = Assist::new().await;
    a.ask().await;
    a.sign_out().await;
    // Another process knows the job but not its request.
    let restarted = registry().unwrap();
    let seen = a.ended(&restarted).await;
    assert_eq!(seen["request"]["state"], "committed", "{seen}");
    assert_eq!(seen["failures"][0]["reason"], "interrupted");
    assert_eq!(a.fake.requests().len(), 1);
}

#[tokio::test]
async fn an_assessment_ends_with_the_account_or_role_of_its_requester() {
    for (name, code) in [
        ("account.disable", "unauthorized"),
        ("role.assign", "forbidden"),
    ] {
        let a = Assist::new().await;
        let (_, release) = a.ask().await;
        // Without a session, so that only the account can stop it.
        a.sign_out().await;
        let input = if name == "role.assign" {
            json!({"scope":Scope::Network(a.f.network), "role":"moderator", "remove":true})
        } else {
            json!({})
        };
        a.change_account(name, input).await;
        release.notify_one();
        let seen = a.ended(&a.f.registry).await;
        assert_eq!(seen["request"]["state"], "failed", "{name}: {seen}");
        assert_eq!(seen["request"]["refused"], code, "{name}");
        assert_eq!(seen["annotations"], json!([]), "{name}");
        a.charged().await;
        assert_eq!(a.fake.requests().len(), 1, "{name}");
    }
}

#[tokio::test]
async fn an_assessment_ends_with_the_token_that_asked() {
    let a = Assist::new().await;
    let global = a.f.staff(&a.f.owner, None);
    let scope = Scope::Network(a.f.network);
    let expires = Timestamp::now().checked_add(Duration::from_secs(3600));
    let token = json!({"kind":"api", "label":"triage", "scope":scope,
        "capabilities":["moderation.assist", "moderation.read"], "expires_at":expires.unwrap()});
    let token = change(&a.f.registry, &global, "token.create", token).await;
    let secret = token["token"].as_str().unwrap();
    let api =
        a.f.auth
            .authenticate(secret, PrincipalKind::Api, Some(scope));
    let (_, release) = a.ask_as(&a.f.auth.context(api.unwrap())).await;
    let revoke = json!({"token_id": token["id"]});
    change(&a.f.registry, &global, "token.revoke", revoke).await;
    release.notify_one();
    let seen = a.ended(&a.f.registry).await;
    assert_eq!(seen["request"]["state"], "failed", "{seen}");
    assert_eq!(seen["request"]["refused"], "unauthorized");
    assert_eq!(seen["annotations"], json!([]));
}

#[tokio::test]
async fn an_answer_that_is_thrown_away_costs_its_real_usage() {
    let a = Assist::new().await;
    let (_, release) = a.ask().await;
    let (_, reserved) = a.tokens().await;
    release.notify_one();
    // The answer arrives, but no job step stores it yet.
    let used = a.charged().await;
    assert!(0 < used && used < reserved, "{used} of {reserved}");
    a.change_account("account.disable", json!({})).await;
    let seen = a.ended(&a.f.registry).await;
    assert_eq!(seen["request"]["refused"], "unauthorized", "{seen}");
    assert_eq!(seen["annotations"], json!([]));
    assert_eq!(a.tokens().await, (used, 0));
}

#[tokio::test]
async fn a_custom_role_with_a_retired_grant_can_be_assigned_and_removed() {
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    // As a version stored it that still had the grant.
    let role = json!({"name":"links-and-bans",
        "capabilities":["discord.link", "moderation.sanction"]});
    f.store
        .write(|tx| {
            const ROLES: Table<str, Value> = Table::new("auth.roles", 1);
            const NAMES: Table<(), Value> = Table::new("auth.role_names", 1);
            tx.put(ROLES, "links-and-bans", &role, None)?;
            tx.put(NAMES, &(), &json!(["links-and-bans"]), None)?;
            Ok(())
        })
        .unwrap();
    let roles = f.query(&global, "role.list", json!({})).await.unwrap();
    let listed = roles.as_array().unwrap().iter();
    let found = listed.filter(|role| role["name"] == "links-and-bans");
    let grants: Vec<_> = found.map(|role| &role["capabilities"]).collect();
    assert_eq!(grants, [&json!(["moderation.sanction"])]);

    let mut input = json!({"account_id":f.helper.account_id,
        "scope":Scope::Network(f.network), "role":"links-and-bans"});
    change(&f.registry, &global, "role.assign", input.clone()).await;
    let helper = || f.staff(&f.helper, Some(f.network)).principal;
    assert!(helper().allows("moderation.sanction"));
    assert!(!helper().allows("discord.link"));
    input["remove"] = json!(true);
    change(&f.registry, &global, "role.assign", input).await;
    assert!(!helper().allows("moderation.sanction"));
}
