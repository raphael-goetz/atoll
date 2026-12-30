//! Exercise privacy operations through real staff and verified linked sessions.
//! Reopen the store and rebuild the registry at each handler boundary.
#![cfg(test)]

use std::{
    io::{Cursor, Read},
    time::Duration,
};

use atoll_auth::{
    AuditLog, Authenticator, Issued, Scope,
    players::{PlayerSession, Subject},
    registry,
};
use atoll_chat::{Audience, Enforcement, Pipeline, Preference};
use atoll_control::{GamePlacement, GameRecord, GameStat, RoundEnd, StoredResult};
use atoll_kraken::{DraftId, Kraken, ReviewDecision};
use atoll_moderation::decisions::{NetworkPolicy, RoleLimits, configure};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, PlanId, Principal, PrincipalKind,
    Registry, Risk,
    jobs::{Job, JobId, JobRef, State},
    moderation_staff::StaffAccounts,
    social::PlayerReferences,
};
use atoll_store::{BlobId, EventStream, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, CaseId, ErrorCode, GroupId, InstanceId, NetworkId, OperationId, Timestamp,
    chat::{Configuration, Message, MessageId, Origin, Route},
    moderation::{Check, CheckContext, Explanation},
    players::{Destination, PlayerRef, Profile},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use zip::ZipArchive;

struct Host {
    auth: Authenticator,
    registry: Registry,
    store: Store,
}

impl Host {
    fn open(dir: &tempfile::TempDir) -> Self {
        let store = Store::open(dir.path()).unwrap();
        Self {
            auth: Authenticator::new(store.clone()),
            registry: registry().unwrap(),
            store,
        }
    }

    fn staff(&self, session: &Issued, network: Option<NetworkId>) -> Context {
        let principal = self
            .auth
            .authenticate(
                &session.token,
                PrincipalKind::Staff,
                network.map(Scope::Network),
            )
            .unwrap();
        self.auth.context(principal)
    }

    fn linked(&self, session: &Issued, network: NetworkId) -> Context {
        let proof = self
            .auth
            .verify_external(network, "atoll", &session.token)
            .unwrap();
        let link = self.auth.linked_session(&proof).unwrap();
        self.auth.linked_context(&link).unwrap()
    }

    async fn read(&self, ctx: &Context, op: &str, input: Value) -> Result<Value, ApiError> {
        self.registry
            .dispatch(
                &ctx.fresh(),
                op,
                Call {
                    input,
                    ..Call::default()
                },
            )
            .await
    }

    async fn plan(&self, ctx: &Context, op: &str, input: &Value) -> Result<Plan, ApiError> {
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        let value = self.registry.dispatch(&ctx.fresh(), op, call).await?;
        Ok(serde_json::from_value(value).unwrap())
    }

    async fn change(&self, ctx: &Context, op: &str, input: Value) -> Value {
        let plan = self.plan(ctx, op, &input).await.unwrap();
        let request = ctx.fresh().with_approval(&plan, &ctx.principal);
        self.registry
            .dispatch(&request, op, apply(&plan, input))
            .await
            .unwrap()
    }

    async fn link(
        &self,
        staff: &Context,
        game: &PlayerSession,
        user: &Issued,
        name: &str,
    ) -> PlayerRef {
        let lookup = self
            .read(staff, "player.lookup", json!({"name":name}))
            .await
            .unwrap();
        let reference: PlayerRef = serde_json::from_value(lookup).unwrap();
        let proof = self
            .auth
            .verify_external(game.subject().network, "atoll", &user.token)
            .unwrap();
        let start = staff.fresh().with_service(proof);
        let challenge = self
            .change(
                &start,
                "player.link.start",
                json!({
                    "reference":reference, "provider":"atoll"
                }),
            )
            .await;
        let code = challenge["confirmation"].as_str().unwrap();
        let confirm = staff.fresh().with_service(game.link_decision(code, true));
        self.change(
            &confirm,
            "player.link.confirm",
            json!({
                "reference":reference, "confirmation":code, "accept":true
            }),
        )
        .await;
        reference
    }

    fn step(&self) -> bool {
        self.registry
            .run_job_step(&self.store, |owner| self.auth.job_context(owner))
            .unwrap()
    }

    async fn status(&self, actor: &Context, job: JobRef) -> Job {
        let value = self.read(actor, "job.get", json!(job)).await.unwrap();
        serde_json::from_value(value).unwrap()
    }

    async fn finish(&self, actor: &Context, job: JobRef) {
        let mut status = self.status(actor, job).await;
        while status.state != State::Committed {
            assert!(
                matches!(status.state, State::Queued | State::Running),
                "{status:?}"
            );
            let before = status.progress;
            assert!(self.step());
            status = self.status(actor, job).await;
            assert!(status.progress > before, "{status:?}");
        }
        assert_eq!(status.progress, 100);
        assert!(status.result_ref.is_none());
        assert!(!self.step());
    }
}

fn apply(plan: &Plan, input: Value) -> Call {
    Call {
        mode: Mode::Apply,
        input,
        plan_id: Some(plan.plan_id),
    }
}

fn unpack(bytes: &[u8]) -> (Value, String) {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(zip.len(), 2);
    let data = serde_json::from_reader(zip.by_name("data.json").unwrap()).unwrap();
    let mut readme = String::new();
    zip.by_name("README.txt")
        .unwrap()
        .read_to_string(&mut readme)
        .unwrap();
    assert!(!readme.trim().is_empty());
    (data, readme)
}

struct Fixture {
    owner: Issued,
    owner_password: String,
    account: Issued,
    agent: String,
    game: PlayerSession,
    reference: PlayerRef,
    other: PlayerRef,
    draft: DraftId,
}

impl Fixture {
    async fn seed(host: &Host) -> Self {
        let owner_password = OperationId::generate().to_string();
        host.auth
            .bootstrap("operator", "OtherPerson", &owner_password)
            .unwrap();
        let owner = host
            .auth
            .login("operator", &owner_password, "fixture")
            .unwrap();
        let admin = host.staff(&owner, None);
        let password = OperationId::generate().to_string();
        let id = host
            .change(
                &admin,
                "account.create",
                json!({
                    "handle":"sample", "display_name":"OwnAccount", "password":password
                }),
            )
            .await;
        host.change(
            &admin,
            "role.assign",
            json!({"account_id":id, "role":"viewer"}),
        )
        .await;
        host.auth.reset_password("sample", &password).unwrap();
        let account = host.auth.login("sample", &password, "fixture").unwrap();
        // An expired row awaiting its first policy sweep must never be copied
        // into a new export, even though its actor matches the subject.
        host.store
            .write(|tx| {
                AuditLog.record(
                    tx,
                    &AuditEvent {
                        actor: &account.account_id.to_string(),
                        kind: PrincipalKind::Staff,
                        delegation: None,
                        target: "staff".into(),
                        approved_by: None,
                        own_decision: false,
                        scope: "local",
                        request_id: OperationId::generate(),
                        operation: "fixture.expired",
                        risk: Risk::Write,
                        plan_id: PlanId::generate(),
                        digest: "fixture",
                        timestamp: "1970-01-01T00:00:00Z".parse().unwrap(),
                        request: None,
                    },
                )?;
                Ok(())
            })
            .unwrap();
        let user = host.staff(&account, None);
        let token = json!({
            "kind":"agent", "capabilities":["system.read"], "label":"sensitive-label",
            "expires_at":Timestamp::now().checked_add(Duration::from_secs(3600)).unwrap()
        });
        let issued = host.change(&user, "token.create", token.clone()).await;
        let agent = issued["token"].as_str().unwrap().to_string();
        let revoked = host.change(&user, "token.create", token).await;
        host.change(&user, "token.revoke", json!({"token_id":revoked["id"]}))
            .await;

        let network = NetworkId::generate();
        let staff = host.staff(&owner, Some(network));
        let login = |name: &str, player: &str| {
            host.auth
                .player_login(
                    Subject {
                        network,
                        player: player.parse().unwrap(),
                    },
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
        };
        let game = login("OwnProfile", "00000000-0000-4000-8000-000000000001");
        let bystander = login("OtherProfile", "00000000-0000-4000-8000-000000000002");
        let reference = host.link(&staff, &game, &account, "OwnProfile").await;
        let other = host.link(&staff, &bystander, &owner, "OtherProfile").await;

        let cms = Kraken::new(host.store.clone(), network);
        let draft = cms
            .create_draft("dev", "hidden-title", account.account_id)
            .unwrap()
            .id;
        let candidate = cms.submit_draft(draft, 0).unwrap();
        cms.review(
            draft,
            candidate.digest,
            owner.account_id,
            ReviewDecision::Comment("hidden-discussion".into()),
        )
        .unwrap();
        Self {
            owner,
            owner_password,
            account,
            agent,
            game,
            reference,
            other,
            draft,
        }
    }

    async fn archive(&self, host: &Host, actor: &Context, job: JobRef, locale: &str) -> String {
        let download = host
            .read(actor, "privacy.download", json!(job))
            .await
            .unwrap();
        let expires: Timestamp = serde_json::from_value(download["expires_at"].clone()).unwrap();
        assert!(expires > Timestamp::now());
        let bytes = STANDARD
            .decode(download["archive_base64"].as_str().unwrap())
            .unwrap();
        let id = BlobId::digest(&bytes);
        let blobs = host.store.blobs();
        blobs.private_exports().unwrap().verify(id).unwrap();
        assert!(blobs.get(id).is_err());
        let (data, readme) = unpack(&bytes);
        assert_eq!(data["locale"], locale);
        let sections = &data["sections"];
        assert!(
            sections["operations"]
                .to_string()
                .contains("privacy.export")
        );
        assert!(sections["players"].to_string().contains("OwnProfile"));
        assert!(sections["players"].to_string().contains("lobby"));
        assert_eq!(sections["accounts"]["display_name"], "OwnAccount");
        assert_eq!(
            sections["accounts"]["sessions"].as_array().unwrap().len(),
            1
        );
        let delegations = sections["delegations"].as_array().unwrap();
        assert_eq!(delegations.len(), 1);
        assert_eq!(delegations[0]["kind"], "agent");
        assert!(sections["audit"].to_string().contains("auth.login"));
        if locale == "en" {
            // The earlier German export is itself a registered private source.
            let exports = sections["exports"].as_array().unwrap();
            assert_eq!(exports.len(), 1);
            assert!(exports[0]["expires_at"].is_string());
        }
        assert!(
            sections["kraken"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["draft"] == json!(self.draft) && entry["role"] == "author")
        );
        let mutations: Vec<_> = sections["kraken"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["role"] == "mutation_actor")
            .collect();
        // Only creation and submission belong to the subject. The review
        // came from a different account and must not enter this archive.
        assert_eq!(mutations.len(), 2);
        for event in mutations {
            assert!(event["at"].is_string());
            assert_eq!(event.as_object().unwrap().len(), 2);
        }
        let encoded = data.to_string();
        for marker in [
            "OtherPerson",
            "OtherProfile",
            "hidden-title",
            "hidden-discussion",
            "fixture.expired",
            "sensitive-label",
            "verifier",
            "argon2",
            &self.owner.account_id.to_string(),
            &self.other.to_string(),
            &self.account.token,
            &self.agent,
            &self.game.session().epoch.to_string(),
        ] {
            assert!(!encoded.contains(marker) && !readme.contains(marker));
        }
        readme
    }
}

#[tokio::test]
async fn erasure_preserves_an_active_ban_across_login_until_its_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let staff = host.staff(&f.owner, Some(network));
    let admin = host.staff(&f.owner, None);
    let player = host.linked(&f.account, network);
    let policy = NetworkPolicy {
        staff: [(f.owner.account_id, RoleLimits::network(2, 3600))].into(),
        bindings: [(f.other, f.owner.account_id)].into(),
    };
    host.store
        .write(|tx| Ok(configure(tx, network, &policy, 0)?))
        .unwrap();
    // sanction.issue needs a known player and a case about them.
    let unrelated: PlayerRef = {
        let login = host
            .auth
            .player_login(
                Subject {
                    network,
                    player: "00000000-0000-4000-8000-000000000003".parse().unwrap(),
                },
                Profile {
                    name: "Unrelated".into(),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "lobby".into(),
                },
            )
            .unwrap();
        host.auth
            .player_context(&login)
            .unwrap()
            .principal
            .id
            .parse()
            .unwrap()
    };
    let open = |subject: PlayerRef| -> CaseId {
        host.store
            .write(|tx| {
                Ok(atoll_moderation::cases::open(
                    tx,
                    network,
                    f.owner.account_id,
                    subject,
                    "Staff report".into(),
                    &[],
                    Timestamp::now(),
                )?)
            })
            .unwrap()
            .case_id
    };
    let case = open(f.reference);
    let unrelated_case = open(unrelated);
    let start = Timestamp::now();
    let end = start.checked_add(Duration::from_secs(600)).unwrap();
    for (subject, kind, case_id, expires_at) in [
        (f.reference, "ban", case, Some(end)),
        (unrelated, "warn", unrelated_case, None),
    ] {
        host.change(
            &staff,
            "sanction.issue",
            json!({
                "subject": subject, "expected_revision": 0, "kind": kind, "scope": "network",
                "case_id": case_id, "starts_at": start, "expires_at": expires_at,
                "explanation": Explanation::plain("private-explanation"),
                "reason": "staff-rationale"
            }),
        )
        .await;
    }
    let other = json!({"subject": unrelated});
    let original = host
        .read(&staff, "sanction.list", other.clone())
        .await
        .unwrap();
    assert_eq!(original["items"][0]["original"]["kind"], "warn");
    let job: JobRef =
        serde_json::from_value(host.change(&player, "privacy.export", json!({})).await).unwrap();
    host.finish(&player, job).await;
    let download = host
        .read(&player, "privacy.download", json!(job))
        .await
        .unwrap();
    let bytes = STANDARD
        .decode(download["archive_base64"].as_str().unwrap())
        .unwrap();
    let (data, readme) = unpack(&bytes);
    let rows = data["sections"]["sanctions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "ban");
    for field in [
        "issuer",
        "requested_by",
        "confirmed_by",
        "reason",
        "explanation",
        "case_id",
        "address",
        "address_exemptions",
    ] {
        assert!(rows[0].get(field).is_none());
    }
    let encoded = data.to_string();
    for marker in [
        "private-explanation",
        "staff-rationale",
        &case.to_string(),
        &unrelated.to_string(),
        &f.owner.account_id.to_string(),
    ] {
        assert!(!encoded.contains(marker) && !readme.contains(marker));
    }

    let request = json!({"reference": f.reference, "reason": "subject_request"});
    let erase: JobRef =
        serde_json::from_value(host.change(&staff, "privacy.erase", request).await).unwrap();
    let names = PlayerReferences::names(&host.auth, network, f.reference)
        .unwrap()
        .unwrap();
    assert!(names.contains(&"OwnProfile".into()), "{names:?}");
    host.finish(&staff, erase).await;
    assert!(host.auth.player_context(&f.game).is_err());
    // The enforcement hold retains an opaque reference. It must not recreate
    // a player in the staff directory or leave a hole in the page.
    let visible = host
        .read(&staff, "player.list", json!({"limit":2}))
        .await
        .unwrap();
    let names = visible["items"].as_array().unwrap();
    assert_eq!(names.len(), 2);
    assert!(
        names
            .iter()
            .all(|row| row["reference"] != json!(f.reference))
    );
    assert!(visible["next_cursor"].is_null());
    assert!(
        host.read(&staff, "player.lookup", json!({"name":"OwnProfile"}))
            .await
            .is_err()
    );
    let report = host
        .read(&admin, "privacy.retention.preview", json!({}))
        .await
        .unwrap();
    let holds: Vec<_> = report["protected"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|hold| hold["source"] == "sanctions")
        .collect();
    assert_eq!(holds.len(), 1);
    assert_eq!(holds[0]["reason"], "active_case");
    assert_eq!(holds[0]["until"], json!(end));
    let review: Timestamp = serde_json::from_value(holds[0]["review_at"].clone()).unwrap();
    assert!(Timestamp::now() < review && review <= end);
    let release =
        json!({"release": {"id": holds[0]["id"], "expected_revision":holds[0]["revision"]}});
    assert!(matches!(
        host.plan(&admin, "privacy.retention.change", &release).await,
        Err(error) if error.code == ErrorCode::InvalidInput
    ));

    let before_expiry = end.checked_sub(Duration::from_secs(120)).unwrap();
    host.registry
        .run_maintenance(&host.store, before_expiry)
        .unwrap();
    // A network by invitation refuses the player before there is a new profile.
    // It still finds the ban, and asking does not use the identity up.
    let access = "network.access.set";
    host.change(&staff, access, json!({"access": "invited"}))
        .await;
    for _ in 0..2 {
        let refusal = host
            .auth
            .door_refusal(f.game.subject(), "Returning")
            .unwrap()
            .unwrap();
        assert_eq!(refusal.known, Some(f.reference));
    }
    host.change(&staff, access, json!({"access": "everyone"}))
        .await;
    // A verified return under a new name must still resolve to the protected
    // enforcement identity, even after the former profile and links are gone.
    host.auth
        .player_login(
            f.game.subject(),
            Profile {
                name: "Returning".into(),
                skin: None,
            },
            f.game.session().destination.clone(),
        )
        .unwrap();
    let returned = host
        .read(&staff, "player.lookup", json!({"name":"Returning"}))
        .await
        .unwrap();
    assert_eq!(returned, json!(f.reference));
    // The open case may still use the erased name, which nobody knows now.
    assert!(PlayerReferences::known(&host.auth, network, f.reference).unwrap());
    assert_eq!(
        PlayerReferences::names(&host.auth, network, f.reference).unwrap(),
        None
    );
    host.change(
        &staff,
        "assistant.configure",
        json!({"provider": {"kind": "local", "endpoint": "http://127.0.0.1:9", "model": "none"}}),
    )
    .await;
    let enable = json!({"enabled": true});
    host.change(&staff, "moderation.assist.configure", enable)
        .await;
    let triage = json!({"id": case});
    match host.plan(&staff, "moderation.assist.triage", &triage).await {
        Err(error) => assert!(error.message.contains("no longer known"), "{error:?}"),
        Ok(_) => panic!("the case of an erased player would be sent"),
    }
    let check = json!({"context": CheckContext::new(f.reference, Check::Login)});
    let denial = host
        .read(&staff, "sanction.preview", check.clone())
        .await
        .unwrap();
    assert_eq!(denial["allowed"], false);
    assert_eq!(denial["effects"][0]["kind"], "ban");
    let subject = json!({"subject": f.reference});
    let held = host
        .read(&staff, "sanction.list", subject.clone())
        .await
        .unwrap();
    assert_eq!(held["items"][0]["original"]["kind"], "ban");

    host.registry.run_maintenance(&host.store, end).unwrap();
    let after = host.read(&staff, "sanction.list", subject).await.unwrap();
    assert_eq!(after["items"], json!([]));
    assert_eq!(
        host.read(&staff, "player.lookup", json!({"name":"Returning"}))
            .await
            .unwrap(),
        returned
    );
    assert_eq!(
        host.read(&staff, "sanction.preview", check).await.unwrap()["allowed"],
        true
    );
    assert_eq!(
        host.read(&staff, "sanction.list", other).await.unwrap(),
        original
    );
    let report = host
        .read(&admin, "privacy.retention.preview", json!({}))
        .await
        .unwrap();
    assert!(
        !report["protected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hold| hold["source"] == "sanctions")
    );
}

#[tokio::test]
async fn erasure_discloses_installation_losses_and_rejects_changed_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let admin = host.staff(&f.owner, Some(network));
    let player = host.linked(&f.account, network);
    Kraken::new(host.store.clone(), NetworkId::generate())
        .create_draft("dev", "Another draft", f.account.account_id)
        .unwrap();
    let request = json!({"reference": f.reference, "reason":"subject_request"});
    let plan = host.plan(&admin, "privacy.erase", &request).await.unwrap();
    let impact = &plan.impact.changes["all_networks"];
    assert_eq!(impact["delete_installation_account"], true);
    assert_eq!(impact["remove_role_assignments"], 1);
    assert_eq!(impact["delete_sessions"], 1);
    assert_eq!(impact["delete_delegated_credentials"], 2);
    assert_eq!(impact["delete_jobs"], 0);
    assert_eq!(impact["discard_unfinished_drafts"], 2);
    host.change(&player, "privacy.export", json!({})).await;
    let approved = admin.fresh().with_approval(&plan, &admin.principal);
    let error = host
        .registry
        .dispatch(&approved, "privacy.erase", apply(&plan, request.clone()))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let revised = host.plan(&admin, "privacy.erase", &request).await.unwrap();
    assert_eq!(revised.impact.changes["all_networks"]["delete_jobs"], 1);
    assert!(host.auth.player_context(&f.game).is_ok());
}

mod checkpoints;
#[cfg(unix)]
mod mounted;

#[tokio::test]
async fn every_handler_checkpoint_survives_restart_before_publication() {
    const JOBS: Table<JobId, Value> = Table::new("ops.jobs", 1);
    const STAGING: Table<JobId, Value> = Table::new("ops.jobs.staging", 1);
    const FILES: Table<JobId, Value> = Table::new("privacy.files", 1);
    let dir = tempfile::tempdir().unwrap();
    let (f, records) = {
        let host = Host::open(&dir);
        let f = Fixture::seed(&host).await;
        let records = checkpoints::Records::seed(&host, &f).await;
        (f, records)
    };
    let network = f.game.subject().network;
    let input = json!({"reference": f.reference, "reason": "subject_request"});
    let mut download = None;
    for operation in ["privacy.export", "privacy.erase"] {
        let (job, sources) = {
            let host = Host::open(&dir);
            let staff = host.staff(&f.owner, Some(network));
            let linked = host.linked(&f.account, network);
            let other = json!({"reference": f.other});
            assert_eq!(
                host.plan(&linked, operation, &other)
                    .await
                    .unwrap_err()
                    .code,
                ErrorCode::Forbidden
            );
            let plan = host.plan(&staff, operation, &input).await.unwrap();
            let sources = plan.impact.changes["sources"].as_array().unwrap().clone();
            assert!(!sources.is_empty());
            let request = staff.fresh().with_approval(&plan, &staff.principal);
            let receipt = host
                .registry
                .dispatch(&request, operation, apply(&plan, input.clone()))
                .await
                .unwrap();
            (serde_json::from_value::<JobRef>(receipt).unwrap(), sources)
        };
        let mut progress = 0;
        for source in &sources {
            let host = Host::open(&dir);
            let staff = host.staff(&f.owner, Some(network));
            assert_eq!(
                host.status(&staff, job).await.progress,
                progress,
                "{source}"
            );
            let (before, cursor) = host
                .store
                .read(|tx| {
                    Ok((
                        tx.get(JOBS, &job.job_id)?.unwrap().value,
                        tx.get(STAGING, &job.job_id)?.unwrap().value,
                    ))
                })
                .unwrap();
            assert!(host.step(), "{source}");
            let after = host.status(&staff, job).await;
            assert!(
                after.progress > progress && after.progress < 100,
                "{source}"
            );
            progress = after.progress;
            // Model a crash after a source committed but before the generic
            // job runner committed its cursor. Keep every domain write.
            let staged = host
                .store
                .write(|tx| {
                    tx.put(JOBS, &job.job_id, &before, None)?;
                    tx.put(STAGING, &job.job_id, &cursor, None)?;
                    Ok(tx.get(FILES, &job.job_id)?.map(|row| row.version))
                })
                .unwrap();
            assert_eq!(staged.is_some(), operation == "privacy.export");
            drop(staff);
            drop(host);
            let host = Host::open(&dir);
            let staff = host.staff(&f.owner, Some(network));
            assert!(host.step(), "{source}");
            assert_eq!(host.status(&staff, job).await.progress, progress);
            let replayed = host
                .store
                .read(|tx| Ok(tx.get(FILES, &job.job_id)?.map(|row| row.version)))
                .unwrap();
            assert_eq!(
                staged, replayed,
                "a completed section was replaced for {source}"
            );
            // No partial result may escape, even to the authorized requester.
            assert!(
                host.read(&staff, "privacy.download", json!(job))
                    .await
                    .is_err()
            );
            assert!(host.auth.player_context(&f.game).is_ok());
        }
        {
            let host = Host::open(&dir);
            let staff = host.staff(&f.owner, Some(network));
            assert_eq!(host.status(&staff, job).await.progress, progress);
            assert!(host.step());
        }
        let host = Host::open(&dir);
        assert!(!host.step());
        let staff = host.staff(&f.owner, Some(network));
        if operation == "privacy.erase" {
            // The store committed and revoked access. The managed world
            // has not yet acknowledged the handoff after this restart.
            let pending = host.status(&staff, job).await;
            assert_eq!(pending.state, State::Running);
            assert_eq!(pending.progress, 99);
            assert!(host.auth.player_context(&f.game).is_err());
            records.check_committed_store(&host, &f);
            host.registry
                .run_maintenance(&host.store, Timestamp::now())
                .unwrap();
        }
        let status = host.status(&staff, job).await;
        assert_eq!(status.state, State::Committed);
        assert_eq!(status.progress, 100);
        let filter = json!({"operation":"job.publish", "target":job.job_id, "outcome":"success"});
        let receipt = host
            .read(&host.staff(&f.owner, None), "audit.query", filter)
            .await
            .unwrap();
        assert_eq!(receipt["items"].as_array().unwrap().len(), 1);
        if let Some(previous) = download {
            records.check_erased_world();
            assert!(host.auth.player_context(&f.game).is_err());
            assert!(
                host.read(&staff, "privacy.download", json!(previous))
                    .await
                    .is_err()
            );
        } else {
            let archive = host
                .read(&staff, "privacy.download", json!(job))
                .await
                .unwrap();
            let bytes = STANDARD
                .decode(archive["archive_base64"].as_str().unwrap())
                .unwrap();
            records.check_archive(&bytes, &sources);
            download = Some(job);
        }
    }
}

#[tokio::test]
async fn verified_privacy_jobs_resume_once_redact_downloads_and_erase_sources() {
    let dir = tempfile::tempdir().unwrap();
    let (f, job, progress) = {
        let host = Host::open(&dir);
        let f = Fixture::seed(&host).await;
        let network = f.game.subject().network;
        let player = host.linked(&f.account, network);
        let staff = host.staff(&f.owner, Some(network));
        let input = json!({"reference":f.reference, "locale":"de"});
        let other = json!({"reference":f.other, "locale":"de"});
        let unlinked = host.auth.player_context(&f.game).unwrap();
        for (actor, request) in [(&staff, &input), (&unlinked, &input), (&player, &other)] {
            let error = host
                .plan(actor, "privacy.export", request)
                .await
                .unwrap_err();
            assert!(matches!(
                error.code,
                ErrorCode::Forbidden | ErrorCode::InvalidInput
            ));
            assert!(!json!(error).to_string().contains(&f.other.to_string()));
        }
        let plan = host.plan(&player, "privacy.export", &input).await.unwrap();
        let call = apply(&plan, input);
        let submit = player.fresh();
        let receipt = host
            .registry
            .dispatch(&submit, "privacy.export", call.clone())
            .await
            .unwrap();
        assert_eq!(
            host.registry
                .dispatch(&submit, "privacy.export", call)
                .await
                .unwrap(),
            receipt
        );
        let job: JobRef = serde_json::from_value(receipt).unwrap();
        assert!(host.step());
        let progress = host.status(&player, job).await.progress;
        assert!((1..100).contains(&progress));
        (f, job, progress)
    };

    let host = Host::open(&dir);
    let network = f.game.subject().network;
    let staff = host.staff(&f.owner, Some(network));
    let player = host.linked(&f.account, network);
    let unrelated = host.linked(&f.owner, network);
    assert_eq!(host.status(&player, job).await.progress, progress);
    host.finish(&player, job).await;
    assert!(
        host.read(&unrelated, "privacy.download", json!(job))
            .await
            .is_err()
    );
    let de = f.archive(&host, &player, job, "de").await;
    let admin = host.staff(&f.owner, None);
    let publication = host
        .read(
            &admin,
            "audit.query",
            json!({
                "operation":"job.publish", "target":job.job_id, "outcome":"success"
            }),
        )
        .await
        .unwrap();
    assert_eq!(publication["items"].as_array().unwrap().len(), 1);
    assert_eq!(publication["items"][0]["actor"], "player");
    assert!(publication["items"][0]["delegation"].is_null());

    let request = json!({"reference":f.reference, "reason":"subject_request"});
    let mut english = request.clone();
    english["locale"] = json!("en");
    let staff_job: JobRef =
        serde_json::from_value(host.change(&staff, "privacy.export", english).await).unwrap();
    host.finish(&staff, staff_job).await;
    let en = f.archive(&host, &staff, staff_job, "en").await;
    assert_ne!(en, de);

    let plan = host.plan(&staff, "privacy.erase", &request).await.unwrap();
    let call = apply(&plan, request);
    let error = host
        .registry
        .dispatch(&staff.fresh(), "privacy.erase", call.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert!(host.auth.player_context(&f.game).is_ok());
    let approved = staff.fresh().with_approval(&plan, &staff.principal);
    let erasure: JobRef = serde_json::from_value(
        host.registry
            .dispatch(&approved, "privacy.erase", call)
            .await
            .unwrap(),
    )
    .unwrap();
    let cursor = host.store.read(|tx| tx.outbox_tail()).unwrap();
    // Afterwards nobody can look for the names, which is not "no names".
    let names = || {
        let player = PlayerReferences::names(&host.auth, network, f.reference).unwrap();
        let account = StaffAccounts::names(&host.auth, f.account.account_id).unwrap();
        (player, account)
    };
    let (player_names, account_names) = names();
    assert!(player_names.is_some_and(|names| names.contains(&"OwnProfile".to_owned())));
    assert!(account_names.is_some_and(|names| names.contains(&"OwnAccount".to_owned())));
    host.finish(&staff, erasure).await;
    assert_eq!(names(), (None, None));
    let mut events = host.store.subscribe_from(cursor);
    let end = host.store.read(|tx| tx.outbox_tail()).unwrap();
    let mut scheduled = 0;
    for _ in cursor..end {
        let event = events.recv().await.unwrap().unwrap();
        if event.topic == "privacy.backup.expire" {
            scheduled += 1;
            assert_eq!(event.payload[0], json!(erasure.job_id));
            let erased: Timestamp = serde_json::from_value(event.payload[1].clone()).unwrap();
            let deadline: Timestamp = serde_json::from_value(event.payload[2].clone()).unwrap();
            assert_eq!(
                deadline.duration_since(erased),
                Some(Duration::from_secs(30 * 86_400))
            );
        }
        let text = event.payload.to_string();
        assert!(!text.contains(&f.reference.to_string()));
        assert!(!text.contains(&f.account.account_id.to_string()));
    }
    assert_eq!(scheduled, 1);
    drop(events);
    assert!(host.auth.player_context(&f.game).is_err());
    for (secret, kind) in [
        (&f.account.token, PrincipalKind::Staff),
        (&f.agent, PrincipalKind::Agent),
    ] {
        assert!(host.auth.authenticate(secret, kind, None).is_err());
    }
    assert!(
        host.read(&player, "privacy.download", json!(job))
            .await
            .is_err()
    );
    assert!(
        host.read(&staff, "privacy.download", json!(staff_job))
            .await
            .is_err()
    );
    assert!(
        host.read(&staff, "player.lookup", json!({"name":"OwnProfile"}))
            .await
            .is_err()
    );
    assert_eq!(
        host.read(&staff, "player.lookup", json!({"name":"OtherProfile"}))
            .await
            .unwrap(),
        json!(f.other)
    );
    assert!(
        !host
            .store
            .read(|tx| atoll_kraken::privacy::discover(tx, f.account.account_id))
            .unwrap()
    );
    assert!(
        host.store
            .read(|tx| atoll_kraken::privacy::discover(tx, f.owner.account_id))
            .unwrap()
    );
    let directory = host.read(&admin, "account.list", json!({})).await.unwrap();
    assert!(!directory.to_string().contains("OwnAccount"));
    let report = host
        .read(&admin, "privacy.retention.preview", json!({}))
        .await
        .unwrap();
    let hold = report["protected"]
        .as_array()
        .unwrap()
        .iter()
        .find(|hold| hold["source"] == "audit" && hold["reason"] == "security_audit")
        .unwrap();
    let review: Timestamp = serde_json::from_value(hold["review_at"].clone()).unwrap();
    let until: Timestamp = serde_json::from_value(hold["until"].clone()).unwrap();
    assert!(Timestamp::now() < review && review <= until);
    assert!(hold["id"].is_string());

    // Export the surviving account. Its expiry is independent of the first
    // account's erasure and must remove the actual private file as well.
    let surviving: JobRef = serde_json::from_value(
        host.change(
            &staff,
            "privacy.export",
            json!({"reference":f.other, "reason":"subject_request"}),
        )
        .await,
    )
    .unwrap();
    host.finish(&staff, surviving).await;
    let download = host
        .read(&staff, "privacy.download", json!(surviving))
        .await
        .unwrap();
    let expires: Timestamp = serde_json::from_value(download["expires_at"].clone()).unwrap();
    let id = BlobId::digest(
        &STANDARD
            .decode(download["archive_base64"].as_str().unwrap())
            .unwrap(),
    );
    let private = host.store.blobs().private_exports().unwrap();
    private.verify(id).unwrap();
    host.registry.run_maintenance(&host.store, expires).unwrap();
    assert!(private.get(id).is_err());
    // Advancing the scheduler also expires staff sessions. Reauthenticate to
    // show that the result itself is gone for the correct, authorized person.
    let login = host
        .auth
        .login("operator", &f.owner_password, "fixture")
        .unwrap();
    let fresh = host.staff(&login, Some(network));
    assert!(fresh.principal.allows("privacy.export"));
    assert!(
        host.read(&fresh, "privacy.download", json!(surviving))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn linked_player_cannot_approve_erasure_and_staff_consent_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (f, job) = {
        let host = Host::open(&dir);
        let f = Fixture::seed(&host).await;
        let network = f.game.subject().network;
        let node = host.store.data_dir().join("node");
        let instance = f.game.session().destination.backend;
        std::fs::create_dir_all(node.join(format!("dev/instances/{instance}/data/world"))).unwrap();
        std::fs::write(
            node.join("identity.json"),
            serde_json::to_vec(&("local", network, atoll_types::NodeId::generate(), "dev"))
                .unwrap(),
        )
        .unwrap();
        let player = host.linked(&f.account, network);
        let staff = host.staff(&f.owner, Some(network));
        let plan = host
            .plan(&player, "privacy.erase", &json!({}))
            .await
            .unwrap();
        let call = apply(&plan, json!({}));
        let self_approved = player.fresh().with_approval(&plan, &player.principal);
        let error = host
            .registry
            .dispatch(&self_approved, "privacy.erase", call.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        let review = json!({"plan_id":plan.plan_id, "digest":plan.digest});
        assert!(host.plan(&player, "plan.approve", &review).await.is_err());
        host.change(&staff, "plan.approve", review).await;
        let job: JobRef = serde_json::from_value(
            host.registry
                .dispatch(&player.fresh(), "privacy.erase", call)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(host.step());
        assert!((1..100).contains(&host.status(&player, job).await.progress));
        assert!(host.auth.player_context(&f.game).is_ok());
        (f, job)
    };

    let host = Host::open(&dir);
    // Erasure invalidates the linked requester. Its audit receipt remains
    // inspectable by authorized staff even after the player session is gone.
    while host.step() {}
    assert!(!host.step());
    assert!(host.auth.player_context(&f.game).is_err());
    let admin = host.staff(&f.owner, None);
    let staff = host.staff(&f.owner, Some(f.game.subject().network));
    let other = host.staff(&f.owner, Some(NetworkId::generate()));
    assert_eq!(
        host.read(&other, "job.get", json!(job))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let status = host.status(&staff, job).await;
    assert_eq!((status.state, status.progress), (State::Running, 99));
    assert!(!json!(status).to_string().contains(&f.reference.to_string()));
    assert!(
        !host
            .read(&staff, "job.list", json!({}))
            .await
            .unwrap()
            .to_string()
            .contains(&job.job_id.to_string())
    );
    assert!(host.plan(&staff, "job.cancel", &json!(job)).await.is_err());
    let completed = json!({"operation":"privacy.erasure.completed", "target":job.job_id});
    assert_eq!(
        host.read(&admin, "audit.query", completed.clone())
            .await
            .unwrap()["items"],
        json!([])
    );
    host.registry
        .run_maintenance(&host.store, Timestamp::now())
        .unwrap();
    let status = host.status(&staff, job).await;
    assert_eq!((status.state, status.progress), (State::Committed, 100));
    let events = host.read(&admin, "audit.query", completed).await.unwrap();
    assert_eq!(events["items"].as_array().unwrap().len(), 1);
    assert!(!events.to_string().contains(&f.reference.to_string()));
    let receipt = host
        .read(
            &admin,
            "audit.query",
            json!({
                "operation":"job.publish", "target":job.job_id, "outcome":"success"
            }),
        )
        .await
        .unwrap();
    let rows = receipt["items"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["actor"], "player");
    assert_eq!(
        rows[0]["metadata"]["approved_by"],
        json!(f.owner.account_id)
    );
    assert!(!receipt.to_string().contains(&f.reference.to_string()));
}

/// Everyone hears everyone.
struct Room([PlayerRef; 2]);

impl Audience for Room {
    fn candidates(&self, _: &Route) -> &[PlayerRef] {
        &self.0
    }
    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        None
    }
    fn member(&self, _: PlayerRef, _: &Route) -> bool {
        true
    }
    fn muted(&self, _: PlayerRef, _: &Route) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, _: PlayerRef, _: PlayerRef) -> bool {
        true
    }
    fn preference(&self, _: PlayerRef, _: &Route) -> Preference {
        Preference::Receive
    }
}

#[tokio::test]
async fn an_erasure_reaches_the_chat_buffer() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let mut pipeline = Pipeline::new(network, Configuration::default()).unwrap();
    let room = Room([f.reference, f.other]);
    let mut send = |sender: PlayerRef, raw: &str| -> MessageId {
        let message = Message {
            sender,
            route: Route::Public,
            raw: raw.into(),
            origin: Origin::Unsigned,
            client_timestamp: None,
        };
        let check = Check::Chat {
            channel: message.route.channel().into(),
        };
        let sent = pipeline.dispatch(
            &message,
            &CheckContext::new(sender, check),
            Enforcement::Snapshot(&[]),
            &room,
            Timestamp::now(),
            |_| true,
        );
        assert!(sent.record.delivered > 0);
        sent.record.id
    };
    let theirs = send(f.reference, "synthetic one");
    let kept = send(f.other, "synthetic two");
    let staff = host
        .staff(&f.owner, Some(network))
        .with_service(pipeline.history());
    let lookup = async |id: MessageId| {
        host.read(&staff, "chat.evidence.public", json!({"id":id}))
            .await
    };
    let found = lookup(theirs).await.unwrap().to_string();
    assert!(found.contains("synthetic one"));
    let shown = lookup(kept).await.unwrap().to_string();
    assert!(shown.contains(&f.reference.to_string()));
    let page = json!({"limit":10});
    let stream = host.read(&staff, "chat.stream", page.clone()).await;
    assert!(stream.unwrap().to_string().contains("synthetic one"));

    let request = json!({"reference":f.reference, "reason":"subject_request"});
    let erase: JobRef =
        serde_json::from_value(host.change(&staff, "privacy.erase", request).await).unwrap();
    host.finish(&staff, erase).await;

    // The first read after the erasure, so no other operation helped.
    let stream = host.read(&staff, "chat.stream", page).await.unwrap();
    let messages = stream["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["id"], json!(kept));
    assert_eq!(lookup(theirs).await.unwrap_err().code, ErrorCode::NotFound);
    let shown = lookup(kept).await.unwrap().to_string();
    assert!(shown.contains("synthetic two"));
    assert!(shown.contains(&f.other.to_string()));
    assert!(!shown.contains(&f.reference.to_string()));
}

/// The result store as control declares it.
const RESULTS: Table<(NetworkId, String), StoredResult> = Table::new("control.game_results", 1);

/// A stored round with places and `best_ticks` in the order of `players`.
fn round(number: u32, winner: &str, players: &[(&str, i64)]) -> StoredResult {
    let instance_id = InstanceId::generate();
    let digest = "ab".repeat(32);
    StoredResult {
        development: false,
        group_id: GroupId::generate(),
        instance_id,
        generation: 1,
        recorded_at: Timestamp::now(),
        record: GameRecord {
            key: GameRecord::key_of(instance_id, 1, "parkour", &digest, 1, number),
            match_id: 1,
            game: "parkour".into(),
            version: "1".into(),
            digest,
            round: number,
            outcome: RoundEnd::Finished,
            winner: Some(winner.into()),
            winner_player: None,
            result_at: None,
            sealed_at: None,
            summary: format!("{winner} was fastest"),
            placements: (1..)
                .zip(players)
                .map(|(rank, (player, _))| GamePlacement {
                    player: (*player).into(),
                    rank,
                    score: 0,
                })
                .collect(),
            stats: players
                .iter()
                .map(|(player, delta)| GameStat {
                    since: None,
                    player: (*player).into(),
                    stat: "best_ticks".into(),
                    delta: *delta,
                })
                .collect(),
        },
        concealed: 0,
    }
}

/// Grants that stay as they are.
struct Granted;

impl Authority for Granted {
    fn check(
        &self,
        _: &Principal,
        _: &str,
        _: Option<&atoll_store::WriteTx>,
    ) -> Result<(), ApiError> {
        Ok(())
    }
}

#[tokio::test]
async fn a_public_message_names_no_hidden_recipient_to_readers_who_may_not_act() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let mut pipeline = Pipeline::new(network, Configuration::default()).unwrap();
    let message = Message {
        sender: f.other,
        route: Route::Public,
        raw: "synthetic".into(),
        origin: Origin::Unsigned,
        client_timestamp: None,
    };
    let check = Check::Chat {
        channel: message.route.channel().into(),
    };
    let sent = pipeline.dispatch(
        &message,
        &CheckContext::new(f.other, check),
        Enforcement::Snapshot(&[]),
        &Room([f.reference, f.other]),
        Timestamp::now(),
        |_| true,
    );
    let input = json!({"id":sent.record.id});
    let staff = host
        .staff(&f.owner, Some(network))
        .with_service(pipeline.history());
    let reader = Principal::new(
        atoll_types::AccountId::generate().to_string(),
        ["moderation.evidence"],
    );
    let mut reader = reader.authenticated(
        PrincipalKind::Staff,
        atoll_types::TokenId::generate(),
        Granted,
    );
    reader.scope = format!("network:{network}");
    let reader = host.auth.context(reader).with_service(pipeline.history());
    let read = async |ctx| {
        host.read(ctx, "chat.evidence.public", input.clone())
            .await
            .unwrap()
    };
    let shown = read(&reader).await;
    assert!(shown.to_string().contains(&f.reference.to_string()));
    let hide = json!({"target":f.reference, "hidden":true});
    host.change(&staff, "social.hide", hide).await;
    let hidden = read(&reader).await;
    assert!(!hidden.to_string().contains(&f.reference.to_string()));
    assert!(hidden.to_string().contains(&f.other.to_string()));
    assert_eq!(hidden["dispatch"]["record"], shown["dispatch"]["record"]);
    assert_eq!(read(&staff).await, shown);
}

#[tokio::test]
async fn game_results_leave_hidden_people_out_for_readers_who_may_not_act() {
    const OWN: &str = "00000000-0000-4000-8000-000000000001";
    const OTHER: &str = "00000000-0000-4000-8000-000000000002";
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let staff = host.staff(&f.owner, Some(network));
    let rounds = [
        round(1, "OwnProfile", &[(OWN, 70), (OTHER, 90)]),
        round(2, "OtherProfile", &[(OTHER, 80)]),
        round(3, "ownprofile", &[]),
    ];
    host.store
        .write(|tx| {
            for row in rounds {
                tx.put(RESULTS, &(network, row.record.key.clone()), &row, None)?;
            }
            Ok(())
        })
        .unwrap();
    let hide = json!({"target":f.reference, "hidden":true});
    host.change(&staff, "social.hide", hide).await;
    let mut supporter = Principal::new(
        atoll_types::AccountId::generate().to_string(),
        ["players.read"],
    )
    .authenticated(
        PrincipalKind::Staff,
        atoll_types::TokenId::generate(),
        Granted,
    );
    supporter.scope = format!("network:{network}");
    let supporter = host.auth.context(supporter);

    let list = json!({"network_id":network});
    let best = json!({"network_id":network, "game":"parkour", "stat":"best_ticks"});
    let all = host
        .read(&staff, "game.results.list", list.clone())
        .await
        .unwrap();
    assert!(all.to_string().contains(OWN) && all.to_string().contains("OwnProfile"));
    let seen = host
        .read(&supporter, "game.results.list", list)
        .await
        .unwrap();
    let text = seen.to_string().to_ascii_lowercase();
    assert!(
        !text.contains(OWN) && !text.contains("ownprofile"),
        "{text}"
    );
    for (number, winner, placed, concealed) in [
        (1, "Hidden player", 1, json!(1)),
        (2, "OtherProfile", 1, Value::Null),
        (3, "Hidden player", 0, json!(1)),
    ] {
        let rows = seen.as_array().unwrap();
        let row = rows
            .iter()
            .find(|row| row["record"]["round"] == number)
            .unwrap();
        assert_eq!(row["record"]["winner"], winner);
        assert_eq!(
            row["record"]["placements"].as_array().unwrap().len(),
            placed
        );
        assert_eq!(row["concealed"], concealed);
    }
    let ranked = host
        .read(&staff, "game.results.best", best.clone())
        .await
        .unwrap();
    assert_eq!(ranked[0]["player"], OWN);
    let ranked = host
        .read(&supporter, "game.results.best", best)
        .await
        .unwrap();
    assert_eq!(ranked.as_array().unwrap().len(), 1);
    assert_eq!(ranked[0]["player"], OTHER);
}

#[tokio::test]
async fn game_results_are_exported_and_forget_an_erased_player() {
    const OWN: &str = "00000000-0000-4000-8000-000000000001";
    const OTHER: &str = "00000000-0000-4000-8000-000000000002";
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::seed(&host).await;
    let network = f.game.subject().network;
    let staff = host.staff(&f.owner, Some(network));
    let put = |network: NetworkId, row: StoredResult| {
        host.store
            .write(|tx| {
                tx.put(RESULTS, &(network, row.record.key.clone()), &row, None)?;
                Ok(())
            })
            .unwrap();
    };
    put(network, round(1, "OwnProfile", &[(OWN, 70), (OTHER, 90)]));
    put(network, round(2, "OtherProfile", &[(OTHER, 80)]));
    // A game may name the winner without a place.
    put(network, round(3, "ownprofile", &[]));
    // Another network's player is another subject.
    let elsewhere = NetworkId::generate();
    put(elsewhere, round(1, "OwnProfile", &[(OWN, 60)]));

    let list = json!({"network_id":network});
    let best = json!({"network_id":network, "game":"parkour", "stat":"best_ticks"});
    let before = host
        .read(&staff, "game.results.list", list.clone())
        .await
        .unwrap();
    assert!(before.to_string().contains(OWN) && before.to_string().contains("OwnProfile"));
    let ranked = host
        .read(&staff, "game.results.best", best.clone())
        .await
        .unwrap();
    assert_eq!(ranked[0]["player"], OWN);

    // The export holds the subject's rounds and nobody else.
    let request = json!({"reference":f.reference, "reason":"subject_request"});
    let export = host.change(&staff, "privacy.export", request.clone()).await;
    let export: JobRef = serde_json::from_value(export).unwrap();
    host.finish(&staff, export).await;
    let download = host
        .read(&staff, "privacy.download", json!(export))
        .await
        .unwrap();
    let bytes = STANDARD
        .decode(download["archive_base64"].as_str().unwrap())
        .unwrap();
    let (data, _) = unpack(&bytes);
    let rounds = data["sections"]["game_results"].as_array().unwrap();
    assert_eq!(rounds.len(), 2);
    let placed = rounds.iter().find(|round| round["rank"] == 1).unwrap();
    assert_eq!(placed["stats"], json!([{"stat":"best_ticks", "delta":70}]));
    assert_eq!(placed["named_winner"], true);
    assert!(!json!(rounds).to_string().contains(OTHER));
    assert!(!json!(rounds).to_string().contains("OtherProfile"));

    let erasure = host.change(&staff, "privacy.erase", request).await;
    let erasure: JobRef = serde_json::from_value(erasure).unwrap();
    host.finish(&staff, erasure).await;
    let after = host.read(&staff, "game.results.list", list).await.unwrap();
    let rows = after.as_array().unwrap();
    assert_eq!(rows.len(), 3, "the rounds stay");
    let text = after.to_string().to_ascii_lowercase();
    assert!(
        !text.contains(OWN) && !text.contains("ownprofile"),
        "{text}"
    );
    let untouched = rows.iter().find(|row| row["record"]["round"] == 2).unwrap();
    assert_eq!(untouched["record"]["winner"], "OtherProfile");
    let ranked = host.read(&staff, "game.results.best", best).await.unwrap();
    assert_eq!(ranked.as_array().unwrap().len(), 1);
    assert_eq!(ranked[0]["player"], OTHER);
    assert_eq!(ranked[0]["value"], 80);
    let other = host
        .store
        .read(|tx| tx.scan(RESULTS))
        .unwrap()
        .into_iter()
        .find(|((network, _), _)| *network == elsewhere)
        .unwrap();
    assert_eq!(other.1.value.record.placements.len(), 1);
}
