//! A moderation team through registry operations only: a role assignment
//! gives working authority, staff open cases, a second moderator reverses a
//! decision, and managers edit the staff directory.
#![cfg(test)]

use std::time::Duration;

use atoll_auth::{Authenticator, Scope, players::Subject};
use atoll_moderation::{appeals, policy::address_range};
use atoll_ops::{Call, Context, Mode, Plan, PrincipalKind, Registry};
use atoll_store::{Storage, Store};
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

// Plan as `actor`, let `reviewer` confirm in their own session, apply.
async fn reviewed(
    registry: &Registry,
    actor: &Context,
    reviewer: &Context,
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
    let consent = json!({"plan_id":plan.plan_id, "digest":plan.digest});
    confirmed(registry, reviewer, "plan.approve", consent).await?;
    let call = Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    };
    registry.dispatch(&actor.fresh(), operation, call).await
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
    store: Store,
    _dir: tempfile::TempDir,
}

impl Team {
    fn new() -> (Self, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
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
                store,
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
        self.staff(network, handle, &["moderator"]).await
    }

    async fn staff(&self, network: NetworkId, handle: &str, roles: &[&str]) -> Context {
        let password = OperationId::generate().to_string();
        let id = confirmed(
            &self.registry,
            &self.admin,
            "account.create",
            json!({"handle":handle, "display_name":"Staff", "password":password}),
        )
        .await
        .unwrap();
        for role in roles {
            confirmed(
                &self.registry,
                &self.admin,
                "role.assign",
                json!({"account_id":id, "scope":Scope::Network(network), "role":role}),
            )
            .await
            .unwrap();
        }
        self.auth.reset_password(handle, &password).unwrap();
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
        let context = self.auth.player_context(&login).unwrap();
        context.principal.id.parse().unwrap()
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

    let error = read(registry, &first, "moderation.staff.list", json!({}))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let listed = read(registry, &owner, "moderation.staff.list", json!({}))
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
    let nobody = json!({"account_id":atoll_types::AccountId::generate(), "limits":limits});
    let error = confirmed(registry, &owner, "moderation.staff.set", nobody)
        .await
        .unwrap_err();
    refused(&error, ErrorCode::InvalidInput, "account_id");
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

#[tokio::test]
async fn a_reviewer_confirms_through_plan_approve_with_their_own_limits() {
    let (team, _) = Team::new();
    let network = NetworkId::generate();
    let first = team.moderator(network, "first").await;
    let second = team.moderator(network, "second").await;
    let duties = ["moderator", "admin"];
    let manager = team.staff(network, "manager", &duties).await;
    let deputy = team.staff(network, "deputy", &duties).await;
    let subject = team.player(network);
    let registry = &team.registry;
    let case = team.open_case(&manager, subject).await;

    let reviewed = async |actor: &Context, reviewer: &Context, operation: &str, input: Value| {
        reviewed(registry, actor, reviewer, operation, input).await
    };

    // 60 days exceed a moderator's default, so only a manager can confirm.
    let long = ban(subject, case, 0, 60 * 24 * 3600);
    let error = reviewed(&manager, &first, "sanction.issue", long.clone())
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "the confirming reviewer");
    let issued = reviewed(&manager, &deputy, "sanction.issue", long)
        .await
        .unwrap();
    let revoke = json!({"subject":subject, "id":issued["id"], "expected_revision":1,
        "reason":"Review"});
    let error = reviewed(&second, &deputy, "sanction.revoke", revoke)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);

    // The first moderator's own ban falls when the second confirms the plan.
    let other = team.player(network);
    let case = team.open_case(&first, other).await;
    let issued = confirmed(registry, &first, "sanction.issue", ban(other, case, 0, 600))
        .await
        .unwrap();
    let revoke = json!({"subject":other, "id":issued["id"], "expected_revision":1,
        "reason":"Wrong player"});
    let revoked = reviewed(&first, &second, "sanction.revoke", revoke)
        .await
        .unwrap();
    assert_eq!(revoked["revision"], 2);
}

#[tokio::test]
async fn a_manager_decides_an_appeal_beyond_the_role_default() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let duties = ["moderator", "admin"];
    let manager = team.staff(network, "manager", &duties).await;
    let moderator = team.moderator(network, "first").await;
    let subject = team.player(network);
    let registry = &team.registry;
    let case = team.open_case(&owner, subject).await;
    let issued = confirmed(
        registry,
        &owner,
        "sanction.issue",
        ban(subject, case, 0, 60 * 24 * 3600),
    )
    .await
    .unwrap();
    let sanction = serde_json::from_value(issued["id"].clone()).unwrap();
    // The writer behind the in-game /appeal command.
    let filed = team
        .store
        .write(|tx| {
            Ok(appeals::file(
                tx,
                network,
                subject,
                sanction,
                "It was my brother",
                appeals::Via::Game,
                Timestamp::now(),
            )?)
        })
        .unwrap();

    let revision = async || {
        let view = read(registry, &owner, "moderation.case.get", json!({"id":case})).await;
        view.unwrap()["case"]["revision"].as_u64().unwrap()
    };
    let shorter = Timestamp::now()
        .checked_add(Duration::from_secs(45 * 24 * 3600))
        .unwrap();
    let decide = |revision: u64| {
        json!({"id":filed.id, "expected_revision":revision,
            "outcome":{"reduce":{"expires_at":shorter}},
            "reason":"First offence", "response":"Shortened to 45 days"})
    };
    let claim = json!({"id":case, "expected_revision":revision().await, "change":"claim"});
    confirmed(registry, &manager, "moderation.case.claim", claim)
        .await
        .unwrap();
    let input = decide(revision().await);
    let error = confirmed(
        registry,
        &moderator,
        "moderation.appeal.decide",
        input.clone(),
    )
    .await
    .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "Claim");
    let decided = confirmed(registry, &manager, "moderation.appeal.decide", input)
        .await
        .unwrap();
    assert_eq!(decided["sanction"]["revision"], 2);
}

#[tokio::test]
async fn evidence_references_need_the_evidence_duty() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    confirmed(
        &team.registry,
        &team.admin,
        "role.create",
        json!({"name":"case-reader", "capabilities":["moderation.read"]}),
    )
    .await
    .unwrap();
    let reader = team.staff(network, "reader", &["case-reader"]).await;
    let case = team.open_case(&owner, team.player(network)).await;
    let input = json!({"id":case});
    let view = read(&team.registry, &reader, "moderation.case.get", input)
        .await
        .unwrap();
    assert_eq!(view["withheld"], true);
    let text = view.to_string();
    assert!(text.contains("Griefing at spawn"), "{text}");
    assert!(!text.contains("screenshot ref 7"), "{text}");
}

impl Team {
    // Withdraw the moderator role as the guide describes.
    async fn dismiss(&self, network: NetworkId, staff: &Context) {
        confirmed(
            &self.registry,
            &self.admin,
            "role.assign",
            json!({"account_id":staff.principal.id, "scope":Scope::Network(network),
                "role":"moderator", "remove":true}),
        )
        .await
        .unwrap();
    }

    async fn case(&self, reader: &Context, id: CaseId) -> Value {
        let input = json!({"id":id});
        let view = read(&self.registry, reader, "moderation.case.get", input).await;
        view.unwrap()["case"].take()
    }

    async fn claim(&self, actor: &Context, reader: &Context, id: CaseId) -> Result<(), ApiError> {
        let revision = self.case(reader, id).await["revision"].clone();
        let input = json!({"id":id, "expected_revision":revision, "change":"claim"});
        confirmed(&self.registry, actor, "moderation.case.claim", input)
            .await
            .map(drop)
    }

    async fn reassign(
        &self,
        actor: &Context,
        reader: &Context,
        id: CaseId,
        to: Option<&Context>,
    ) -> Result<Value, ApiError> {
        let revision = self.case(reader, id).await["revision"].clone();
        let assignee = to.map(|staff| staff.principal.id.clone());
        let input = json!({"id":id, "expected_revision":revision, "assignee":assignee});
        confirmed(&self.registry, actor, "moderation.case.reassign", input).await
    }

    // A ban by `issuer` under a new case, appealed in game.
    async fn appealed(&self, network: NetworkId, issuer: &Context) -> (CaseId, Value) {
        let subject = self.player(network);
        let case = self.open_case(issuer, subject).await;
        let issued = confirmed(
            &self.registry,
            issuer,
            "sanction.issue",
            ban(subject, case, 0, 3600),
        )
        .await
        .unwrap();
        let sanction = serde_json::from_value(issued["id"].clone()).unwrap();
        let now = Timestamp::now();
        let filed = self
            .store
            .write(|tx| {
                Ok(appeals::file(
                    tx,
                    network,
                    subject,
                    sanction,
                    "It was my brother",
                    appeals::Via::Game,
                    now,
                )?)
            })
            .unwrap();
        (case, json!(filed.id))
    }

    async fn audited(&self, operation: &str, actor: &Context) -> usize {
        let input = json!({"operation":operation, "actor":actor.principal.id,
            "outcome":"success", "limit":100});
        let page = read(&self.registry, &self.admin, "audit.query", input).await;
        page.unwrap()["items"].as_array().unwrap().len()
    }
}

fn moved(case: &Value, by: &Context, from: Option<&Context>, to: Option<&Context>) {
    let id = |staff: Option<&Context>| staff.map(|staff| staff.principal.id.clone());
    let last = case["timeline"].as_array().unwrap().last().unwrap();
    assert_eq!(
        last["kind"],
        json!({"reassigned":{"by":by.principal.id, "from":id(from), "to":id(to)}})
    );
    assert_eq!(case["assignee"], json!(id(to)));
}

#[tokio::test]
async fn a_case_of_a_departed_moderator_is_claimed_and_its_appeal_decided() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let issuer = team.moderator(network, "issuer").await;
    let leaver = team.moderator(network, "leaver").await;
    let heir = team.moderator(network, "heir").await;
    let (case, appeal) = team.appealed(network, &issuer).await;
    team.claim(&leaver, &owner, case).await.unwrap();

    // A colleague who is still on the team keeps the case.
    let error = team.claim(&heir, &owner, case).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    team.dismiss(network, &leaver).await;
    // The issuer never takes over the appeal against their own sanction.
    let error = team.claim(&issuer, &owner, case).await.unwrap_err();
    refused(&error, ErrorCode::Forbidden, "issuer of a sanction");
    team.claim(&heir, &owner, case).await.unwrap();
    let view = team.case(&owner, case).await;
    moved(&view, &heir, Some(&leaver), Some(&heir));
    assert_eq!(team.audited("moderation.case.claim", &heir).await, 1);

    let input = json!({"id":appeal, "expected_revision":view["revision"], "outcome":"lift",
        "reason":"Shared computer", "response":"The ban is lifted"});
    let decided = confirmed(&team.registry, &heir, "moderation.appeal.decide", input)
        .await
        .unwrap();
    assert_eq!(decided["sanction"]["revision"], 2);
}

#[tokio::test]
async fn managers_reassign_and_release_cases_of_active_moderators() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let issuer = team.moderator(network, "issuer").await;
    let first = team.moderator(network, "first").await;
    let second = team.moderator(network, "second").await;
    let bystander = team.staff(network, "viewer", &["viewer"]).await;
    let (case, appeal) = team.appealed(network, &issuer).await;
    team.claim(&first, &owner, case).await.unwrap();

    let error = team
        .reassign(&second, &owner, case, Some(&second))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let error = team
        .reassign(&owner, &owner, case, Some(&bystander))
        .await
        .unwrap_err();
    refused(&error, ErrorCode::InvalidInput, "assignee");
    let error = team
        .reassign(&owner, &owner, case, Some(&first))
        .await
        .unwrap_err();
    refused(&error, ErrorCode::InvalidInput, "already handles");
    let error = team
        .reassign(&owner, &owner, case, Some(&issuer))
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "issuer of a sanction");
    let stale = json!({"id":case, "expected_revision":1, "assignee":second.principal.id});
    let error = confirmed(&team.registry, &owner, "moderation.case.reassign", stale)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    // Release it, assign it from the open cases, then move it once more.
    let released = team.reassign(&owner, &owner, case, None).await.unwrap();
    assert_eq!(released["status"], "open");
    assert_eq!(released["assignee"], Value::Null);
    moved(&team.case(&owner, case).await, &owner, Some(&first), None);
    let error = team.reassign(&owner, &owner, case, None).await.unwrap_err();
    refused(&error, ErrorCode::InvalidInput, "cannot be released");
    for (from, to) in [(None, &first), (Some(&first), &second)] {
        team.reassign(&owner, &owner, case, Some(to)).await.unwrap();
        moved(&team.case(&owner, case).await, &owner, from, Some(to));
    }
    assert_eq!(team.audited("moderation.case.reassign", &owner).await, 3);

    // The previous assignee has no say any more; the new one decides.
    let revision = team.case(&owner, case).await["revision"].clone();
    let input = json!({"id":appeal, "expected_revision":revision, "outcome":"uphold",
        "reason":"Clear evidence", "response":"The ban stays"});
    let error = confirmed(
        &team.registry,
        &first,
        "moderation.appeal.decide",
        input.clone(),
    )
    .await
    .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "Claim");
    confirmed(&team.registry, &second, "moderation.appeal.decide", input)
        .await
        .unwrap();
    let error = team
        .reassign(&owner, &owner, case, Some(&first))
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Conflict, "resolved");
}

#[tokio::test]
async fn removing_a_directory_entry_releases_the_claims_of_that_account() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let first = team.moderator(network, "first").await;
    let second = team.moderator(network, "second").await;
    let theirs = team.open_case(&second, team.player(network)).await;
    let other = team.open_case(&second, team.player(network)).await;
    team.claim(&first, &owner, theirs).await.unwrap();
    team.claim(&second, &owner, other).await.unwrap();
    let account = first.principal.id.clone();
    let limits = json!({"rank":5, "max_duration_secs":600, "scopes":["network"],
        "address_ranges":false});
    let set = json!({"account_id":account, "limits":limits});
    confirmed(&team.registry, &owner, "moderation.staff.set", set)
        .await
        .unwrap();
    assert_eq!(team.case(&owner, theirs).await["status"], "claimed");
    let remove = json!({"account_id":account});
    confirmed(&team.registry, &owner, "moderation.staff.remove", remove)
        .await
        .unwrap();

    let released = team.case(&owner, theirs).await;
    assert_eq!(released["status"], "open");
    moved(&released, &owner, Some(&first), None);
    assert_eq!(team.audited("moderation.staff.remove", &owner).await, 1);
    // Claims of other moderators stay.
    let kept = team.case(&owner, other).await;
    assert_eq!(kept["assignee"], json!(second.principal.id));
    team.claim(&second, &owner, theirs).await.unwrap();
}

#[tokio::test]
async fn a_sanction_planned_under_an_open_case_is_refused_once_it_is_resolved() {
    let (team, _) = Team::new();
    let network = NetworkId::generate();
    let first = team.moderator(network, "first").await;
    let subject = team.player(network);
    let case = team.open_case(&first, subject).await;
    let input = ban(subject, case, 0, 3600);
    let call = Call {
        mode: Mode::Plan,
        input: input.clone(),
        plan_id: None,
    };
    let plan = team
        .registry
        .dispatch(&first.fresh(), "sanction.issue", call)
        .await
        .unwrap();
    let plan: Plan = serde_json::from_value(plan).unwrap();

    team.claim(&first, &first, case).await.unwrap();
    let revision = team.case(&first, case).await["revision"].clone();
    let resolve = json!({"id":case, "expected_revision":revision,
        "change":{"resolve":{"resolution":"no_action", "note":"Mistaken report"}}});
    confirmed(&team.registry, &first, "moderation.case.resolve", resolve)
        .await
        .unwrap();

    let approved = first.fresh().with_approval(&plan, &first.principal);
    let call = Call {
        mode: Mode::Apply,
        input: input.clone(),
        plan_id: Some(plan.plan_id),
    };
    let late = team
        .registry
        .dispatch(&approved, "sanction.issue", call)
        .await
        .unwrap_err();
    let fresh = confirmed(&team.registry, &first, "sanction.issue", input)
        .await
        .unwrap_err();
    for error in [late, fresh] {
        refused(&error, ErrorCode::Conflict, &case.to_string());
        refused(&error, ErrorCode::Conflict, "moderation.case.open");
    }
    let query = json!({"subject":subject});
    let listed = read(&team.registry, &first, "sanction.list", query).await;
    assert_eq!(listed.unwrap()["items"], json!([]));
}

#[tokio::test]
async fn nobody_acts_on_address_ranges_until_an_entry_grants_it() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let duties = ["moderator", "admin"];
    let manager = team.staff(network, "manager", &duties).await;
    let subject = team.player(network);
    let registry = &team.registry;
    let case = team.open_case(&owner, subject).await;
    let peer = std::net::Ipv4Addr::LOCALHOST.into();
    let mut input = ban(subject, case, 0, 3600);
    input["address"] = json!(address_range(&[0; 32], network, peer, 24).unwrap());

    let listed = read(registry, &owner, "moderation.staff.list", json!({})).await;
    let listed = listed.unwrap();
    for default in ["manager", "role_default"] {
        assert_eq!(listed[default]["address_ranges"], false, "{default}");
    }
    for actor in [&owner, &manager] {
        let error = confirmed(registry, actor, "sanction.issue", input.clone())
            .await
            .unwrap_err();
        refused(&error, ErrorCode::Forbidden, "address");
    }

    // The entry opts the manager in without narrowing the manager limits.
    let set = json!({"account_id":manager.principal.id, "limits":{"rank":5,
        "max_duration_secs":600, "scopes":["network"], "address_ranges":true}});
    confirmed(registry, &owner, "moderation.staff.set", set)
        .await
        .unwrap();
    let error = confirmed(registry, &owner, "sanction.issue", input.clone())
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "address");
    confirmed(registry, &manager, "sanction.issue", input)
        .await
        .unwrap();
}

#[tokio::test]
async fn scope_lists_are_bounded_unique_and_well_formed() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let first = team.moderator(network, "first").await;
    let entry = |scopes: Vec<Value>| {
        json!({"account_id":first.principal.id, "limits":{"rank":5,
            "max_duration_secs":600, "scopes":scopes, "address_ranges":false}})
    };
    let set = async |scopes: Vec<Value>| {
        confirmed(
            &team.registry,
            &owner,
            "moderation.staff.set",
            entry(scopes),
        )
        .await
    };
    let channels = |count: usize| -> Vec<Value> {
        (0..count)
            .map(|n| json!({"channel":format!("team-{n}")}))
            .collect()
    };
    for (scopes, needle) in [
        (channels(65), "at most 64"),
        (vec![json!("network"), json!("network")], "only once"),
        (vec![json!({"channel":"Team Chat"})], "channel name"),
        (vec![json!({"channel":""})], "channel name"),
    ] {
        // Already the plan is refused, so nobody reviews it.
        let call = Call {
            mode: Mode::Plan,
            input: entry(scopes),
            plan_id: None,
        };
        let planned = team
            .registry
            .dispatch(&owner.fresh(), "moderation.staff.set", call)
            .await;
        refused(&planned.unwrap_err(), ErrorCode::InvalidInput, needle);
    }
    let listed = read(&team.registry, &owner, "moderation.staff.list", json!({})).await;
    assert_eq!(listed.unwrap()["entries"], json!([]));
    set(channels(64)).await.unwrap();
}

#[tokio::test]
async fn delegated_credentials_never_change_the_staff_directory() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let scope = Scope::Network(network);
    let owner = team.session(&token, network);
    let first = team.moderator(network, "first").await;
    let account = first.principal.id.clone();
    let set = json!({"account_id":account, "limits":{"rank":5, "max_duration_secs":600,
        "scopes":["network"], "address_ranges":false}});
    confirmed(&team.registry, &owner, "moderation.staff.set", set.clone())
        .await
        .unwrap();
    for (name, kind) in [("api", PrincipalKind::Api), ("agent", PrincipalKind::Agent)] {
        let issued = confirmed(
            &team.registry,
            &team.admin,
            "token.create",
            json!({"kind":name, "label":name, "scope":scope,
                "capabilities":["moderation.staff"],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()}),
        )
        .await
        .unwrap();
        let secret = issued["token"].as_str().unwrap();
        let principal = team.auth.authenticate(secret, kind, Some(scope.clone()));
        let delegate = team.auth.context(principal.unwrap());
        // It holds the grant, so only its kind stands in the way.
        assert!(delegate.principal.allows("moderation.staff"), "{name}");
        for (operation, input) in [
            ("moderation.staff.set", set.clone()),
            ("moderation.staff.remove", json!({"account_id":account})),
        ] {
            let error = confirmed(&team.registry, &delegate, operation, input)
                .await
                .unwrap_err();
            refused(&error, ErrorCode::Forbidden, "staff session");
        }
    }
    let listed = read(&team.registry, &owner, "moderation.staff.list", json!({})).await;
    assert_eq!(listed.unwrap()["revision"], 1);
}

#[tokio::test]
async fn a_stale_directory_revision_is_a_conflict() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let first = team.moderator(network, "first").await;
    let set = async |revision: u64, rank: u16| {
        let input = json!({"account_id":first.principal.id, "expected_revision":revision,
            "limits":{"rank":rank, "max_duration_secs":600, "scopes":["network"],
                "address_ranges":false}});
        confirmed(&team.registry, &owner, "moderation.staff.set", input).await
    };
    assert_eq!(set(0, 5).await.unwrap()["revision"], 1);
    refused(
        &set(0, 6).await.unwrap_err(),
        ErrorCode::Conflict,
        "moderation.staff.list",
    );
    let listed = read(&team.registry, &owner, "moderation.staff.list", json!({})).await;
    assert_eq!(listed.unwrap()["entries"][0]["limits"]["rank"], 5);
    assert_eq!(set(1, 6).await.unwrap()["revision"], 2);
}

#[tokio::test]
async fn a_holder_of_the_sanction_duty_alone_neither_keeps_nor_gets_a_case() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let moved_on = team.moderator(network, "moved").await;
    let heir = team.moderator(network, "heir").await;
    let case = team.open_case(&heir, team.player(network)).await;
    team.claim(&moved_on, &owner, case).await.unwrap();

    // duty.sanctions grants moderation.sanction without moderation.read.
    confirmed(
        &team.registry,
        &team.admin,
        "role.assign",
        json!({"account_id":moved_on.principal.id, "scope":Scope::Network(network),
            "role":"duty.sanctions"}),
    )
    .await
    .unwrap();
    let error = team.claim(&heir, &owner, case).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    team.dismiss(network, &moved_on).await;
    team.claim(&heir, &owner, case).await.unwrap();
    let view = team.case(&owner, case).await;
    moved(&view, &heir, Some(&moved_on), Some(&heir));

    let error = team
        .reassign(&owner, &owner, case, Some(&moved_on))
        .await
        .unwrap_err();
    refused(&error, ErrorCode::InvalidInput, "moderation.read");
    refused(&error, ErrorCode::InvalidInput, "moderation.sanction");
}

impl Team {
    // A ban of a new player for one hour, confirmed by the same person.
    async fn banned(&self, network: NetworkId, issuer: &Context) -> (PlayerRef, Value) {
        let subject = self.player(network);
        let case = self.open_case(issuer, subject).await;
        let input = ban(subject, case, 0, 3600);
        let issued = confirmed(&self.registry, issuer, "sanction.issue", input).await;
        (subject, issued.unwrap()["id"].take())
    }

    async fn adjustment(&self, reader: &Context, subject: PlayerRef) -> Value {
        let input = json!({"subject":subject});
        let page = read(&self.registry, reader, "sanction.list", input).await;
        page.unwrap()["items"][0]["adjustments"][0].take()
    }

    // What the audit log says about the latest change of this kind.
    async fn latest(&self, operation: &str) -> Value {
        let input = json!({"operation":operation, "outcome":"success", "limit":100});
        let page = read(&self.registry, &self.admin, "audit.query", input).await;
        let items = page.unwrap()["items"].take();
        let newest = |row: &&Value| row["timestamp"].as_str().unwrap().parse::<Timestamp>();
        let mut rows: Vec<_> = items.as_array().unwrap().iter().collect();
        rows.sort_by_key(|row| newest(row).unwrap());
        rows.last().unwrap()["metadata"].clone()
    }
}

fn withdrawal(subject: PlayerRef, id: &Value) -> Value {
    json!({"subject":subject, "id":id, "expected_revision":1, "reason":"My mistake"})
}

#[tokio::test]
async fn an_owner_takes_back_their_own_decision_and_the_records_say_so() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let registry = &team.registry;

    let (subject, id) = team.banned(network, &owner).await;
    let input = withdrawal(subject, &id);
    let call = Call {
        mode: Mode::DryRun,
        input: input.clone(),
        plan_id: None,
    };
    let impact = registry
        .dispatch(&owner.fresh(), "sanction.revoke", call)
        .await
        .unwrap();
    let warnings = impact["warnings"].to_string();
    assert!(warnings.contains("a decision of your own"), "{warnings}");
    confirmed(registry, &owner, "sanction.revoke", input)
        .await
        .unwrap();
    let change = team.adjustment(&owner, subject).await;
    assert_eq!(change["own_decision"], true, "{change}");
    assert_eq!(change["decision"]["confirmed_by"], owner.principal.id);
    assert_eq!(team.latest("sanction.revoke").await["own_decision"], true);

    // The same holds for a shorter time.
    let (subject, id) = team.banned(network, &owner).await;
    let mut input = withdrawal(subject, &id);
    input["duration_seconds"] = json!(60);
    confirmed(registry, &owner, "sanction.reduce", input)
        .await
        .unwrap();
    let change = team.adjustment(&owner, subject).await;
    assert_eq!(change["own_decision"], true);
    assert_eq!(team.latest("sanction.reduce").await["own_decision"], true);

    // A decision of somebody else, and one that somebody else confirms, stay
    // ordinary decisions.
    let first = team.moderator(network, "first").await;
    let (subject, id) = team.banned(network, &first).await;
    confirmed(
        registry,
        &owner,
        "sanction.revoke",
        withdrawal(subject, &id),
    )
    .await
    .unwrap();
    assert_eq!(
        team.adjustment(&owner, subject).await["own_decision"],
        Value::Null
    );
    let (subject, id) = team.banned(network, &owner).await;
    let input = withdrawal(subject, &id);
    reviewed(registry, &owner, &first, "sanction.revoke", input)
        .await
        .unwrap();
    assert_eq!(
        team.adjustment(&owner, subject).await["own_decision"],
        Value::Null
    );
    let audit = team.latest("sanction.revoke").await;
    assert_eq!(audit["own_decision"], Value::Null, "{audit}");
}

#[tokio::test]
async fn only_an_owner_takes_back_their_own_decision_and_never_an_appealed_one() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let moderator = team.moderator(network, "first").await;
    let manager = team
        .staff(network, "manager", &["moderator", "admin"])
        .await;
    let registry = &team.registry;

    // The directory grant of an administrator is not enough.
    for issuer in [&moderator, &manager] {
        let (subject, id) = team.banned(network, issuer).await;
        let input = withdrawal(subject, &id);
        let error = confirmed(registry, issuer, "sanction.revoke", input.clone())
            .await
            .unwrap_err();
        refused(&error, ErrorCode::Forbidden, "Independent reviewer");
        let mut shorter = input;
        shorter["duration_seconds"] = json!(60);
        let error = confirmed(registry, issuer, "sanction.reduce", shorter)
            .await
            .unwrap_err();
        refused(&error, ErrorCode::Forbidden, "Independent reviewer");
    }

    // An owner cannot confirm the plan of somebody else about their decision.
    let (subject, id) = team.banned(network, &owner).await;
    let input = withdrawal(subject, &id);
    let error = reviewed(registry, &moderator, &owner, "sanction.revoke", input)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden, "{}", error.message);

    // An appeal always goes to somebody else, also around its own decision.
    let (case, appeal) = team.appealed(network, &owner).await;
    let view = team.case(&owner, case).await;
    let subject = serde_json::from_value(view["subject"].clone()).unwrap();
    let listed = read(
        registry,
        &owner,
        "sanction.list",
        json!({"subject":subject}),
    )
    .await
    .unwrap();
    let input = withdrawal(subject, &listed["items"][0]["original"]["id"]);
    let error = confirmed(registry, &owner, "sanction.revoke", input)
        .await
        .unwrap_err();
    refused(&error, ErrorCode::Forbidden, "Independent reviewer");
    let error = team.claim(&owner, &owner, case).await.unwrap_err();
    refused(&error, ErrorCode::Forbidden, "issuer of a sanction");
    team.claim(&moderator, &owner, case).await.unwrap();
    let revision = team.case(&owner, case).await["revision"].clone();
    let decision = json!({"id":appeal, "expected_revision":revision, "outcome":"lift",
        "reason":"Shared computer", "response":"The ban is lifted"});
    confirmed(registry, &moderator, "moderation.appeal.decide", decision)
        .await
        .unwrap();
    assert_eq!(
        team.adjustment(&owner, subject).await["own_decision"],
        Value::Null
    );
}

#[tokio::test]
async fn everybody_reads_their_own_limits_beside_the_decisions() {
    let (team, token) = Team::new();
    let network = NetworkId::generate();
    let owner = team.session(&token, network);
    let moderator = team.moderator(network, "first").await;
    let registry = &team.registry;
    confirmed(
        registry,
        &team.admin,
        "role.create",
        json!({"name":"reader", "capabilities":["moderation.read"]}),
    )
    .await
    .unwrap();
    let reader = team.staff(network, "reader", &["reader"]).await;
    let subject = team.player(network);
    let limits = async |who: &Context, operation: &str| {
        let input = if operation == "sanction.list" {
            json!({"subject":subject})
        } else {
            json!({})
        };
        read(registry, who, operation, input).await.unwrap()["limits"].clone()
    };
    let every = json!(["warn", "kick", "mute", "ban", "confine"]);
    for operation in ["sanction.list", "sanction.search"] {
        assert_eq!(
            limits(&owner, operation).await,
            json!({"account":owner.principal.id, "actions":every, "permanent":true,
                "max_duration_seconds":u64::MAX, "own_decisions":true})
        );
        assert_eq!(
            limits(&moderator, operation).await,
            json!({"account":moderator.principal.id, "actions":every, "permanent":false,
                "max_duration_seconds":30 * 24 * 60 * 60, "own_decisions":false})
        );
        // Who reads but never decides gets none.
        assert_eq!(limits(&reader, operation).await, Value::Null);
    }

    let entry = async |scopes: Value| {
        let limits = json!({"rank":5, "max_duration_secs":600, "scopes":scopes,
            "address_ranges":false, "kinds":["warn","mute"]});
        let input = json!({"account_id":moderator.principal.id, "limits":limits});
        confirmed(registry, &owner, "moderation.staff.set", input)
            .await
            .unwrap();
    };
    entry(json!(["network"])).await;
    let own = limits(&moderator, "sanction.list").await;
    assert_eq!(own["actions"], json!(["warn", "mute"]));
    assert_eq!(own["max_duration_seconds"], 600);
    // An entry for one chat allows nothing in the whole network.
    entry(json!([{"channel":"public"}])).await;
    let own = limits(&moderator, "sanction.list").await;
    assert_eq!(own["actions"], json!([]));
}
