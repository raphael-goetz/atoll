//! A moderation team through registry operations only: a role assignment
//! gives working authority, staff open cases, a second moderator reverses a
//! decision, and managers edit the staff directory.
#![cfg(test)]

use std::time::Duration;

use atoll_auth::{Authenticator, Scope, players::Subject};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::Store;
use atoll_types::{
    ApiError, CaseId, ErrorCode, InstanceId, NetworkId, OperationId, Timestamp,
    moderation::Explanation,
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};

async fn confirmed(
    registry: &Registry,
    actor: &Context,
    operation: &str,
    input: Value,
) -> Result<Value, ApiError> {
    let call = Call {
        mode: Mode::Plan,
        input: input.clone(),
        plan_id: None,
    };
    let plan: Plan =
        serde_json::from_value(registry.dispatch(&actor.fresh(), operation, call).await?).unwrap();
    let approved = actor.fresh().with_approval(&plan, &actor.principal);
    let call = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    };
    registry.dispatch(&approved, operation, call).await
}

async fn read(
    registry: &Registry,
    actor: &Context,
    operation: &str,
    input: Value,
) -> Result<Value, ApiError> {
    let call = Call {
        input,
        ..Call::default()
    };
    registry.dispatch(&actor.fresh(), operation, call).await
}

struct Team {
    registry: Registry,
    auth: Authenticator,
    admin: Context,
    _dir: tempfile::TempDir,
}

impl Team {
    fn new() -> (Self, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store);
        let registry = atoll_auth::registry().unwrap();
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = auth.login("owner", &password, "fixture").unwrap();
        let admin = auth.context(
            auth.authenticate(&session.token, PrincipalKind::Staff, None)
                .unwrap(),
        );
        (
            Self {
                registry,
                auth,
                admin,
                _dir: dir,
            },
            session.token,
        )
    }

    fn session(&self, token: &str, network: NetworkId) -> Context {
        self.auth.context(
            self.auth
                .authenticate(token, PrincipalKind::Staff, Some(Scope::Network(network)))
                .unwrap(),
        )
    }

    async fn moderator(&self, network: NetworkId, handle: &str) -> Context {
        let password = OperationId::generate().to_string();
        let id = confirmed(
            &self.registry,
            &self.admin,
            "account.create",
            json!({"handle":handle, "display_name":"Staff", "password":password}),
        )
        .await
        .unwrap();
        confirmed(
            &self.registry,
            &self.admin,
            "role.assign",
            json!({"account_id":id, "scope":Scope::Network(network), "role":"moderator"}),
        )
        .await
        .unwrap();
        let session = self.auth.login(handle, &password, "fixture").unwrap();
        self.session(&session.token, network)
    }

    fn player(&self, network: NetworkId) -> PlayerRef {
        let raw: u128 = OperationId::generate().into_ulid().into();
        let player = format!("{raw:032x}").parse().unwrap();
        let login = self
            .auth
            .player_login(
                Subject { network, player },
                Profile {
                    name: format!("P{}", raw % 1_000_000_000),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "lobby".into(),
                },
            )
            .unwrap();
        self.auth
            .player_context(&login)
            .unwrap()
            .principal
            .id
            .parse()
            .unwrap()
    }

    async fn open_case(&self, actor: &Context, subject: PlayerRef) -> CaseId {
        let filed = confirmed(
            &self.registry,
            actor,
            "moderation.case.open",
            json!({"subject":subject, "reason":"Griefing at spawn",
                "evidence":["chat log 12:04", "screenshot ref 7"]}),
        )
        .await
        .unwrap();
        serde_json::from_value(filed["case_id"].clone()).unwrap()
    }
}

fn ban(subject: PlayerRef, case: impl serde::Serialize, revision: u64, secs: u64) -> Value {
    let now = Timestamp::now();
    json!({
        "subject":subject, "case_id":case, "expected_revision":revision,
        "kind":"ban", "scope":"network", "reason":"Griefing", "starts_at":now,
        "expires_at":now.checked_add(Duration::from_secs(secs)).unwrap(),
        "explanation":Explanation::plain("Access temporarily suspended")
    })
}

fn refused(error: &ApiError, code: ErrorCode, needle: &str) {
    assert_eq!(error.code, code, "{}", error.message);
    assert!(error.message.contains(needle), "{}", error.message);
}

#[tokio::test]
async fn two_moderators_open_issue_and_reverse_without_store_access() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let other = NetworkId::generate();
    let first = team.moderator(network, "first").await;
    let second = team.moderator(network, "second").await;
    let owner_elsewhere = team.session(&token, other);
    let subject = team.player(network);
    let stranger = team.player(other);
    let registry = &team.registry;

    // Staff open a case with a reason and evidence references.
    let case = team.open_case(&first, subject).await;
    let view = read(registry, &first, "moderation.case.get", json!({"id":case}))
        .await
        .unwrap();
    let timeline = view["case"]["timeline"].to_string();
    assert!(timeline.contains("Griefing at spawn"), "{timeline}");
    assert!(timeline.contains("screenshot ref 7"), "{timeline}");

    // Input checks name the field and the next step.
    let foreign = team.open_case(&owner_elsewhere, stranger).await;
    let other_subject = team.player(network);
    for (input, field) in [
        (ban(subject, CaseId::generate(), 0, 3600), "case_id"),
        (ban(subject, foreign, 0, 3600), "case_id"),
        (ban(other_subject, case, 0, 3600), "case_id"),
        (ban(stranger, case, 0, 3600), "subject"),
    ] {
        let error = confirmed(registry, &first, "sanction.issue", input)
            .await
            .unwrap_err();
        refused(&error, ErrorCode::InvalidInput, field);
    }

    // A role assignment alone gives working authority.
    let issued = confirmed(
        registry,
        &first,
        "sanction.issue",
        ban(subject, case, 0, 3600),
    )
    .await
    .unwrap();
    let id = issued["id"].clone();
    let revoke = json!({"subject":subject, "id":id, "expected_revision":1, "reason":"Review"});
    let error = confirmed(registry, &first, "sanction.revoke", revoke.clone())
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "plan.approve");
    let revoked = confirmed(registry, &second, "sanction.revoke", revoke)
        .await
        .unwrap();
    assert_eq!(revoked["revision"], 2);

    // The owner moderates in any network it holds the grants in.
    confirmed(
        registry,
        &owner_elsewhere,
        "sanction.issue",
        ban(stranger, foreign, 0, 90 * 24 * 3600),
    )
    .await
    .unwrap();
    // Staff with the role default cannot exceed 30 days.
    let error = confirmed(
        registry,
        &first,
        "sanction.issue",
        ban(subject, case, 2, 60 * 24 * 3600),
    )
    .await
    .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "moderation.staff.set");
}

#[tokio::test]
async fn managers_edit_the_directory_and_nobody_grants_themselves_more() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let first = team.moderator(network, "first").await;
    let owner = team.session(&token, network);
    let subject = team.player(network);
    let registry = &team.registry;
    let case = team.open_case(&first, subject).await;

    let listed = read(registry, &first, "moderation.staff.list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["entries"], json!([]));
    assert_eq!(listed["role_default"]["rank"], 1);

    let limits = json!({"rank":5, "max_duration_secs":600, "scopes":["network"],
        "address_ranges":false, "kinds":["warn","mute"]});
    let account = first.principal.id.clone();
    let set = json!({"account_id":account, "limits":limits});
    let error = confirmed(registry, &first, "moderation.staff.set", set.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let own = json!({"account_id":owner.principal.id, "limits":limits});
    let error = confirmed(registry, &owner, "moderation.staff.set", own)
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "own entry");
    let mut above = set.clone();
    above["limits"]["rank"] = json!(1000);
    let error = confirmed(registry, &owner, "moderation.staff.set", above)
        .await
        .unwrap_err();
    refused(&error, ErrorCode::InvalidInput, "limits.rank");

    let changed = confirmed(registry, &owner, "moderation.staff.set", set)
        .await
        .unwrap();
    assert_eq!(changed["revision"], 1);
    let listed = read(registry, &owner, "moderation.staff.list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["entries"][0]["account"], json!(account));
    assert_eq!(
        listed["entries"][0]["limits"]["kinds"],
        json!(["warn", "mute"])
    );
    let error = confirmed(
        registry,
        &first,
        "sanction.issue",
        ban(subject, case, 0, 300),
    )
    .await
    .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "may not issue a ban");

    let remove = json!({"account_id":account});
    confirmed(registry, &owner, "moderation.staff.remove", remove.clone())
        .await
        .unwrap();
    let error = confirmed(registry, &owner, "moderation.staff.remove", remove)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    // Back on the role default.
    confirmed(
        registry,
        &first,
        "sanction.issue",
        ban(subject, case, 0, 300),
    )
    .await
    .unwrap();
}
