//! Duty templates and staff identity checks at the operation boundary.
#![cfg(test)]

use atoll_auth::{
    Authenticator, Issued, Role, Scope,
    players::{PlayerSession, Subject},
    registry,
};
use atoll_ops::{Call, Context, Mode, Plan, Principal, PrincipalKind, Registry};
use atoll_store::{Storage, Store};
use atoll_types::{
    ApiError, ErrorCode, InstanceId, NetworkId, OperationId,
    players::{Destination, Identity, IdentityHistory, PlayerRef, Profile},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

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
    assert!(rows.iter().any(|row| row["outcome"] == "success"));
    assert!(rows.iter().any(|row| row["outcome"] == "denied"));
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
        "discord.link",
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
async fn only_the_integration_credential_confirms_a_discord_link() {
    const CONFIRM: &str = "discord.link.confirm";
    const DISCORD: &str = "123456789012345678";
    let f = Fixture::new().await;
    let global = f.staff(&f.owner, None);
    let mut sessions = Vec::new();
    // The integration's account is assigned installation-wide, because only a
    // global session can issue its token. The token itself names one network.
    for (handle, role, scope) in [
        ("watch", "moderator", Some(Scope::Network(f.network))),
        ("bridge", "integration.discord", None),
    ] {
        let password = OperationId::generate().to_string();
        let id = change(
            &f.registry,
            &global,
            "account.create",
            json!({"handle":handle, "display_name":handle, "password":password}),
        )
        .await;
        change(
            &f.registry,
            &global,
            "role.assign",
            json!({"account_id":id, "scope":scope, "role":role}),
        )
        .await;
        sessions.push(f.auth.login(handle, &password, "test").unwrap());
    }
    let [moderator, bridge] = &sessions[..] else {
        panic!("two sessions");
    };

    let player = PlayerRef::generate();
    let code = f
        .store
        .write(|tx| {
            Ok(atoll_ops::discord::issue(
                tx,
                f.network,
                player,
                atoll_types::Timestamp::now(),
            )?)
        })
        .unwrap()
        .code;
    let input = json!({"code":code, "player":player, "discord_user":DISCORD});

    // Staff who hold a valid code still cannot plan the link.
    for (role, session) in [("supporter", &f.helper), ("moderator", moderator)] {
        let ctx = f.staff(session, Some(f.network));
        assert!(!ctx.principal.allows("discord.link"), "{role}");
        assert!(
            !f.registry
                .descriptors(&ctx.principal)
                .any(|op| op.name == CONFIRM),
            "{role}"
        );
        let refused = f
            .registry
            .dispatch(
                &ctx,
                CONFIRM,
                Call {
                    input: input.clone(),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await;
        assert!(
            matches!(refused, Err(e) if e.code == ErrorCode::Forbidden),
            "{role}"
        );
    }

    // A session that holds the grant is told to use a token: the owner's, and
    // that of somebody who was given the integration's role.
    for (who, session) in [("owner", &f.owner), ("integration.discord", bridge)] {
        let ctx = f.staff(session, Some(f.network));
        assert!(ctx.principal.allows("discord.link"), "{who}");
        let refused = f
            .registry
            .dispatch(
                &ctx,
                CONFIRM,
                Call {
                    input: input.clone(),
                    mode: Mode::Plan,
                    plan_id: None,
                },
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Forbidden, "{who}");
        assert!(refused.message.contains("token.create"), "{who}");
    }

    let expires_at = atoll_types::Timestamp::now()
        .checked_add(std::time::Duration::from_secs(3600))
        .unwrap();
    let issued = change(
        &f.registry,
        &f.staff(bridge, None),
        "token.create",
        json!({
            "kind":"api", "label":"Discord integration", "capabilities":["discord.link"],
            "scope":Scope::Network(f.network), "expires_at":expires_at,
        }),
    )
    .await;
    let token = issued["token"].as_str().unwrap();
    let integration = f.auth.context(
        f.auth
            .authenticate(token, PrincipalKind::Api, Some(Scope::Network(f.network)))
            .unwrap(),
    );
    for grant in ["players.read", "plans.approve", "auth.tokens"] {
        assert!(!integration.principal.allows(grant), "{grant}");
    }
    // The code the staff sessions were refused with is the one that works.
    let link = change(&f.registry, &integration, CONFIRM, input).await;
    assert_eq!(link["discord_user"], DISCORD);
    let stored = f
        .store
        .read(|tx| Ok(atoll_ops::discord::link(tx, f.network, player)?))
        .unwrap();
    assert_eq!(stored.unwrap().discord_user, DISCORD);

    // The token never outlives the role of the account behind it.
    change(
        &f.registry,
        &global,
        "role.assign",
        json!({
            "account_id":bridge.account_id, "scope":null,
            "role":"integration.discord", "remove":true,
        }),
    )
    .await;
    assert!(!integration.principal.allows("discord.link"));
}

#[tokio::test]
async fn assigning_the_integration_role_warns_that_it_is_not_for_staff() {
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
            .any(|warning| warning.contains("not for staff"));
        assert_eq!(found, warned, "{role}");
    }
}
