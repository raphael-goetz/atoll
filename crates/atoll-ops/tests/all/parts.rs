//! Exercise the registry, including its writer, retry receipts and audit.
#![cfg(test)]
use std::{collections::BTreeMap, path::Path};

use atoll_auth::{Authenticator, Scope};
use atoll_ops::{
    AuditEvent, AuditSink, Call, Context, Mode, Plan, PrincipalKind, Registry, WriteServices,
    parts::active,
    uploads::{UploadKind, Uploads},
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTx, parts};
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId};
use serde_json::{Value, json};

mod health;
mod places;
mod records;
mod studio;

struct Network {
    store: Store,
    network: NetworkId,
    registry: Registry,
    session: String,
    ctx: Context,
    dir: tempfile::TempDir,
}

fn request(auth: &Authenticator, session: &str, network: NetworkId) -> Context {
    let scope = Some(Scope::Network(network));
    let staff = auth.authenticate(session, PrincipalKind::Staff, scope);
    auth.context(staff.unwrap())
}

type Files = BTreeMap<String, Vec<u8>>;

impl Network {
    fn new() -> Self {
        Self::open(tempfile::tempdir().unwrap())
    }

    fn open(dir: tempfile::TempDir) -> Self {
        Self::provision(dir, &OperationId::generate().to_string())
    }

    fn provision(dir: tempfile::TempDir, password: &str) -> Self {
        let store = Store::open(dir.path()).unwrap();
        Authenticator::new(store.clone())
            .bootstrap("owner", "Owner", password)
            .unwrap();
        Self::login(dir, store, NetworkId::generate(), password)
    }

    fn login(dir: tempfile::TempDir, store: Store, network: NetworkId, password: &str) -> Self {
        let auth = Authenticator::new(store.clone());
        let session = auth.login("owner", password, "test").unwrap().token;
        Self {
            store,
            network,
            registry: atoll_auth::registry().unwrap(),
            ctx: request(&auth, &session, network),
            session,
            dir,
        }
    }

    /// The owner's next request in the same session. The host resolves the
    /// session each time, so this is when the rights of a new part arrive.
    fn next_request(&mut self) {
        let auth = Authenticator::new(self.store.clone());
        self.ctx = request(&auth, &self.session, self.network);
    }

    async fn second_operator(&mut self, password: &str) -> Result<Context, ApiError> {
        self.colleague(password, "operator", "admin").await
    }

    /// Another person with one role in this network.
    async fn colleague(
        &mut self,
        password: &str,
        handle: &str,
        role: &str,
    ) -> Result<Context, ApiError> {
        let auth = Authenticator::new(self.store.clone());
        let session = auth.login("owner", password, "test")?;
        let installation =
            auth.context(auth.authenticate(&session.token, PrincipalKind::Staff, None)?);
        let owner = std::mem::replace(&mut self.ctx, installation);
        let password = OperationId::generate().to_string();
        let id = self
            .change(
                "account.create",
                json!({
                    "handle":handle, "display_name":"Operator", "password":password
                }),
            )
            .await?;
        let scope = Scope::Network(self.network);
        self.change(
            "role.assign",
            json!({"account_id":id,"scope":scope,"role":role}),
        )
        .await?;
        self.ctx = owner;
        auth.reset_password(handle, &password)?;
        let session = auth.login(handle, &password, "test")?;
        Ok(auth.context(auth.authenticate(&session.token, PrincipalKind::Staff, Some(scope))?))
    }

    fn upload(&self, files: &Files) -> Value {
        let bytes = atoll_part::encode_folder(files).unwrap();
        let receipt = Uploads::default()
            .receive(
                &self.store,
                &self.ctx.principal,
                UploadKind::Part,
                None,
                bytes.as_slice(),
            )
            .unwrap();
        json!({"upload":receipt.upload.unwrap()})
    }

    async fn refused_plan(&self, name: &str, input: Value) -> ApiError {
        self.registry
            .dispatch(
                &self.ctx.fresh(),
                name,
                Call {
                    mode: Mode::Plan,
                    input,
                    plan_id: None,
                },
            )
            .await
            .unwrap_err()
    }

    async fn plan(&self, name: &str, input: &Value) -> Plan {
        let call = Call {
            mode: Mode::Plan,
            input: input.clone(),
            plan_id: None,
        };
        serde_json::from_value(
            self.registry
                .dispatch(&self.ctx.fresh(), name, call)
                .await
                .unwrap(),
        )
        .unwrap()
    }

    fn approve(&self, plan: &Plan, input: Value) -> (Context, Call) {
        (
            self.ctx.fresh().with_approval(plan, &self.ctx.principal),
            Call {
                mode: Mode::Apply,
                input,
                plan_id: Some(plan.plan_id),
            },
        )
    }

    async fn change(&self, name: &str, input: Value) -> Result<Value, ApiError> {
        let plan = self.plan(name, &input).await;
        let (ctx, call) = self.approve(&plan, input);
        self.registry.dispatch(&ctx, name, call).await
    }

    fn generation(&self) -> u64 {
        active(&self.store, self.network).unwrap().generation()
    }
}

fn words(id: &str, extra: &str) -> Files {
    let header = format!(
        r#"
format = 1
id = "test.{id}"
version = "1.0.0"
host = "^1"
provide = [{{id="test.{id}_text",kind="texts",file="en.json"}}]
{extra}
"#
    );
    BTreeMap::from([
        ("part.toml".into(), header.into_bytes()),
        ("en.json".into(), br#"{"hello":"Hello"}"#.to_vec()),
    ])
}

struct Unavailable;
impl AuditSink for Unavailable {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Err(ApiError::new(ErrorCode::Unavailable, "Audit storage full"))
    }
}

#[tokio::test]
async fn a_failed_delivery_is_visible_until_retry_without_exposing_the_outbox()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_control::settlement::failures;

    let n = Network::new();
    n.change("part.install", n.upload(&words("first", "")))
        .await?;
    let generation = n.generation();
    let id = "test.first";
    // One failure stays behind when the part recovers.
    let positions = |left| if left == 64 { 2..=64 } else { 1..=1 };
    n.store.write(|tx| {
        for sequence in 1..=64 {
            failures::record(tx, n.network, id, generation, Some(sequence))?;
        }
        Ok(())
    })?;
    for left in [64, 1, 0] {
        let list = n
            .registry
            .dispatch(&n.ctx.fresh(), "part.list", Call::default())
            .await?;
        let inspect = n
            .registry
            .dispatch(
                &n.ctx.fresh(),
                "part.inspect",
                Call {
                    input: json!({"id": id}),
                    ..Default::default()
                },
            )
            .await?;
        let part = &list["items"][0];
        assert_eq!(part["summary"], "1 text file");
        assert_eq!(part["problem"], inspect["problem"]);
        assert_eq!(inspect["contributions"][0]["id"], "test.first_text");
        let problem = part["problem"].as_str();
        match left {
            64 => assert!(problem.unwrap().contains("could not finish 64 deliveries")),
            1 => assert!(problem.unwrap().contains("could not finish a delivery")),
            _ => assert_eq!(problem, None),
        }
        n.store.write(|tx| {
            for sequence in positions(left) {
                failures::clear(tx, n.network, id, generation, Some(sequence))?;
            }
            Ok(())
        })?;
    }

    // A full list makes room for newer events. The owner reads how many were
    // lost until the part has another version.
    n.store.write(|tx| {
        for sequence in 1..=66 {
            failures::record(tx, n.network, id, generation, Some(sequence))?;
        }
        for sequence in 3..=66 {
            failures::clear(tx, n.network, id, generation, Some(sequence))?;
        }
        Ok(())
    })?;
    let problem = async || {
        let call = Call {
            input: json!({"id": id}),
            ..Default::default()
        };
        let ctx = n.ctx.fresh();
        let part = n.registry.dispatch(&ctx, "part.inspect", call).await?;
        Ok::<_, ApiError>(part["problem"].clone())
    };
    let lost = problem().await?;
    assert!(
        lost.as_str().unwrap().contains("gave up 2 deliveries"),
        "{lost}"
    );
    let mut files = words("first", "");
    version(&mut files, "2.0.0");
    let input = json!({"id":id,"upload":n.upload(&files)["upload"]});
    n.change("part.update", input).await?;
    assert_eq!(problem().await?, json!(null));
    Ok(())
}

#[tokio::test]
async fn whoever_has_read_a_problem_takes_it_away_and_what_waits_stays()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_control::settlement::failures;

    const DISMISS: &str = "part.problem.dismiss";
    const WAITS: &str = "This part could not finish a delivery, such as a finished round or an alarm. Atoll keeps trying.";
    let n = Network::new();
    n.change("part.install", n.upload(&words("first", "")))
        .await?;
    let generation = n.generation();
    let id = "test.first";
    let input = json!({"id": id});
    let inspect = async || {
        let call = Call {
            input: json!({"id": id}),
            ..Default::default()
        };
        let ctx = n.ctx.fresh();
        n.registry.dispatch(&ctx, "part.inspect", call).await
    };
    assert_eq!(inspect().await?["dismissible"], false);
    let nothing = n.refused_plan(DISMISS, input.clone()).await;
    assert_eq!(nothing.code, ErrorCode::Conflict);

    // A full list has given up two events, and only one still waits.
    n.store.write(|tx| {
        for sequence in 1..=66 {
            failures::record(tx, n.network, id, generation, Some(sequence))?;
        }
        for sequence in 3..=65 {
            failures::clear(tx, n.network, id, generation, Some(sequence))?;
        }
        Ok(())
    })?;
    let part = inspect().await?;
    let problem = part["problem"].as_str().unwrap();
    assert!(problem.starts_with(WAITS) && problem.contains("gave up 2 deliveries"));
    assert_eq!(part["dismissible"], true);
    let plan = n.plan(DISMISS, &input).await;
    let read = plan.impact.changes["problem"].as_str().unwrap();
    assert!(read.starts_with("Atoll gave up 2 deliveries"), "{read}");

    // Nobody has read about the third one.
    n.store
        .write(|tx| failures::lose(tx, &(n.network, id.to_owned())))?;
    let (ctx, call) = n.approve(&plan, input.clone());
    let late = n.registry.dispatch(&ctx, DISMISS, call).await;
    assert!(atoll_ops::is_stale_plan(&late.unwrap_err()));
    n.change(DISMISS, input).await?;
    let part = inspect().await?;
    assert_eq!(part["problem"], WAITS);
    assert_eq!(part["dismissible"], false);
    assert_eq!(n.generation(), generation, "the parts themselves stay");
    Ok(())
}

#[tokio::test]
async fn git_staging_checks_the_hosts_pending_upload_limit_before_fetching() {
    let n = Network::new();
    let uploads = n.registry.uploads();
    let mut limits = uploads.limits();
    limits.pending_per_scope = 1;
    uploads.configure(limits);
    n.upload(&words("pending", ""));
    let source = json!({"url":"https://example.invalid/repo", "commit":"a".repeat(40)});
    let error = n.change("part.fetch", source).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("unused uploads"));
    assert_eq!(n.generation(), 0);
}

#[tokio::test]
async fn both_the_requester_and_the_confirmer_are_excluded_from_independent_review()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{Kraken, ReviewDecision};
    let password = OperationId::generate().to_string();
    let mut n = Network::provision(tempfile::tempdir()?, &password);
    let other = n.second_operator(&password).await?;
    let cms = Kraken::new(n.store.clone(), n.network);
    let mut env = cms.environment("dev")?;
    env.settings.review.exclude_author = true;
    env.settings.review.required_approvals = 1;
    cms.configure_environment("dev", env.settings_version, env.settings)?;
    let input = n.upload(&words("base", ""));
    let plan = n.plan("part.install", &input).await;
    let (ctx, call) = n.approve(&plan, input);
    n.registry
        .dispatch(
            &ctx.with_approval(&plan, &other.principal),
            "part.install",
            call,
        )
        .await?;
    let draft = editing_import(&n.store, n.network)?;
    assert_eq!(draft.author.to_string(), other.principal.id);
    assert_eq!(draft.content_author.to_string(), n.ctx.principal.id);
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    for account in [draft.author, draft.content_author] {
        assert_eq!(
            cms.review(draft.id, candidate.digest, account, ReviewDecision::Approve)
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
    Ok(())
}

#[tokio::test]
async fn each_part_keeps_its_own_translation_review_and_a_new_vote_invalidates_confirmation()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{
        Kraken, ReviewDecision,
        operations::{ListDrafts, Query},
    };
    use atoll_types::AccountId;

    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    let list: ListDrafts = serde_json::from_value(json!({"environment":"dev"}))?;
    let drafts = || n.store.read(|tx| Ok(list.query(tx, &cms, None)?.items));
    let mut files = words("first", "");
    n.change("part.install", n.upload(&files)).await?;
    let first = serde_json::to_value(drafts()?)?;
    let id = serde_json::from_value(first[0]["draft_id"].clone())?;
    let draft = cms.draft(id)?;
    let candidate = cms.submit_draft(id, draft.edit_version)?;
    let reviewer = AccountId::generate();
    let approved = cms.review(id, candidate.digest, reviewer, ReviewDecision::Approve)?;
    n.change("part.install", n.upload(&words("second", "")))
        .await?;
    assert_eq!(drafts()?.len(), 2);
    assert_eq!(cms.draft(id)?, approved);
    version(&mut files, "1.1.0");
    files.insert("en.json".into(), br#"{"hello":"Welcome"}"#.to_vec());
    let input = json!({"id":"test.first","upload":n.upload(&files)["upload"]});
    let plan = n.plan("part.update", &input).await;
    let notice = plan.impact.changes["affected"].to_string();
    for who in [reviewer, draft.author] {
        assert!(notice.contains(&who.to_string()), "{notice}");
    }
    let (ctx, call) = n.approve(&plan, input.clone());
    // Keep the entire visible impact identical. Only the persisted draft
    // revision can distinguish this comment from the approved snapshot.
    let changed = cms.review(
        id,
        candidate.digest,
        reviewer,
        ReviewDecision::Comment("Check the wording".into()),
    )?;
    assert_eq!(changed.edit_version, approved.edit_version);
    assert!(
        n.registry
            .dispatch(&ctx, "part.update", call)
            .await
            .is_err()
    );
    assert_eq!(cms.draft(id)?, changed);
    let plan = n.plan("part.update", &input).await;
    assert_eq!(plan.impact.changes["affected"].to_string(), notice);
    let (ctx, call) = n.approve(&plan, input);
    n.registry.dispatch(&ctx, "part.update", call).await?;
    assert_eq!(cms.draft(id)?.status, atoll_kraken::DraftStatus::Discarded);
    Ok(())
}

#[tokio::test]
async fn competing_plans_and_a_failed_audit_publish_only_one_whole_generation() {
    let password = OperationId::generate().to_string();
    let mut n = Network::provision(tempfile::tempdir().unwrap(), &password);
    let mut other = n.second_operator(&password).await.unwrap();
    let op = "part.install";
    let mut calls = Vec::new();
    for name in ["one", "two"] {
        let input = n.upload(&words(name, ""));
        let plan = n.plan(op, &input).await;
        calls.push(n.approve(&plan, input));
        std::mem::swap(&mut n.ctx, &mut other);
    }
    let failure = calls[0]
        .0
        .clone()
        .with_service(WriteServices::new(n.store.clone(), Unavailable));
    let before = n.store.read(|tx| tx.outbox_tail()).unwrap();
    let error = n
        .registry
        .dispatch(&failure, op, calls[0].1.clone())
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert_eq!(n.generation(), 0);
    assert!(
        atoll_kraken::Kraken::new(n.store.clone(), n.network)
            .schema(atoll_kraken::builtin::MESSAGE, 1)
            .unwrap()
            .is_none()
    );
    assert_eq!(n.store.read(|tx| tx.outbox_tail()).unwrap(), before);
    assert!(n.store.read(|tx| tx.scan(parts::FILES)).unwrap().is_empty());
    let ((a, x), (b, y)) = (calls.remove(0), calls.remove(0));
    let (one, two) = tokio::join!(
        n.registry.dispatch(&a, op, x.clone()),
        n.registry.dispatch(&b, op, y.clone())
    );
    let (ctx, call, winner, error) = match (one, two) {
        (Ok(v), Err(e)) => (a, x, v, e),
        (Err(e), Ok(v)) => (b, y, v, e),
        other => panic!("expected exactly one winner, got {other:?}"),
    };
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(n.registry.dispatch(&ctx, op, call).await.unwrap(), winner);
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(set.generation(), 1);
    assert_eq!(set.parts().count(), 1);
    let part = set.part(winner["id"].as_str().unwrap()).unwrap();
    assert_eq!(part.file("en.json").unwrap(), br#"{"hello":"Hello"}"#);
    assert_eq!(n.store.read(|tx| tx.scan(parts::FILES)).unwrap().len(), 1);
}

#[tokio::test]
async fn one_confirmed_update_switches_a_provider_and_its_whole_consumer_chain()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let mut base = words("base", "");
    let v1 = words("consumer", r#"require = [{id="test.base",version="^1"}]"#);
    let leaf = words("leaf", r#"require = [{id="test.consumer",version="^1"}]"#);
    for files in [&base, &v1, &leaf] {
        n.change("part.install", n.upload(files)).await?;
    }
    let old = active(&n.store, n.network)?;
    let old_drafts = open_imports(&n.store, n.network)?;
    assert_eq!(old_drafts.len(), 3);
    version(&mut base, "2.0.0");
    base.insert("en.json".into(), br#"{"hello":"New provider"}"#.to_vec());
    let mut consumer = words("consumer", r#"require = [{id="test.base",version="^2"}]"#);
    version(&mut consumer, "1.1.0");
    consumer.insert("en.json".into(), br#"{"hello":"New consumer"}"#.to_vec());
    let mut input = json!({"id":"test.base","upload":n.upload(&base)["upload"]});
    let op = "part.update";
    let blocked = n.plan(op, &input).await;
    assert!(
        blocked.impact.changes["blocked"]
            .to_string()
            .contains("test.base")
    );
    assert!(n.change(op, input.clone()).await.is_err());
    input["together"] = json!([n.upload(&consumer)["upload"]]);
    let plan = n.plan(op, &input).await;
    assert_eq!(
        plan.impact.resources,
        ["test.base", "test.consumer", "test.leaf"]
    );
    let group = plan.impact.changes["coordinated"].to_string();
    assert!(
        group.contains("test.consumer from 1.0.0 to 1.1.0"),
        "{group}"
    );
    assert!(group.contains("lock of test.leaf"), "{group}");
    assert!(group.contains("test.base 2.0.0"), "{group}");
    let (ctx, call) = n.approve(&plan, input);
    let failure = ctx
        .clone()
        .with_service(WriteServices::new(n.store.clone(), Unavailable));
    let before = n.store.read(|tx| tx.outbox_tail())?;
    assert_eq!(
        n.registry
            .dispatch(&failure, op, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(n.store.read(|tx| tx.outbox_tail())?, before);
    assert_eq!(n.generation(), old.generation());
    assert_eq!(open_imports(&n.store, n.network)?, old_drafts);
    assert_eq!(n.store.read(|tx| tx.scan(parts::FILES))?.len(), 3);

    // Both handles can still be consumed. A replay returns the same receipt.
    let receipt = n.registry.dispatch(&ctx, op, call.clone()).await?;
    assert_eq!(n.registry.dispatch(&ctx, op, call).await?, receipt);
    let new = active(&n.store, n.network)?;
    assert_eq!(new.generation(), old.generation() + 1);
    let drafts = open_imports(&n.store, n.network)?;
    assert_eq!(drafts.len(), 3);
    assert_eq!(drafts.iter().filter(|d| old_drafts.contains(d)).count(), 1);
    for draft in drafts.iter().filter(|d| !old_drafts.contains(d)) {
        assert!(
            receipt["publication"]
                .as_str()
                .unwrap()
                .contains(&draft.id.to_string())
        );
    }
    for (name, files) in [
        ("test.base", &base),
        ("test.consumer", &consumer),
        ("test.leaf", &leaf),
    ] {
        let current = new.part(name).unwrap();
        let prior = old.part(name).unwrap();
        assert_ne!(prior.lock, current.lock);
        assert_eq!(current.file("en.json").unwrap(), files["en.json"]);
        assert_eq!(prior.file("en.json").unwrap(), br#"{"hello":"Hello"}"#);
        if name != "test.base" {
            let pin = BlobId::digest(&serde_json::to_vec(&current.lock)?);
            assert!(group.contains(&pin.to_string()), "{group}");
        }
    }
    assert_eq!(n.store.read(|tx| tx.scan(parts::FILES))?.len(), 6);
    Ok(())
}

#[tokio::test]
async fn a_consumer_review_after_planning_invalidates_the_entire_switch()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    let mut base = words("base", "");
    let mut client = words("client", r#"require = [{id="test.base",version="^1"}]"#);
    n.change("part.install", n.upload(&base)).await?;
    let result = n.change("part.install", n.upload(&client)).await?;
    let draft = cms.draft(serde_json::from_value(result["draft_id"].clone())?)?;
    version(&mut base, "1.1.0");
    version(&mut client, "1.1.0");
    client.insert("en.json".into(), br#"{"hello":"Revised"}"#.to_vec());
    let op = "part.update";
    let mut input = json!({"id":"test.base","upload":n.upload(&base)["upload"]});
    let automatic = n.plan(op, &input).await;
    assert!(
        automatic.impact.changes["coordinated"]
            .to_string()
            .contains("lock of test.client")
    );
    let handle = n.upload(&client)["upload"].clone();
    input["together"] = json!([handle, handle]);
    assert!(
        n.refused_plan(op, input.clone())
            .await
            .message
            .contains("test.client")
    );
    input["together"] = json!([n.upload(&words("other", ""))["upload"]]);
    assert!(
        n.refused_plan(op, input.clone())
            .await
            .message
            .contains("test.other")
    );
    input["together"] = json!([handle]);
    let plan = n.plan(op, &input).await;
    let (ctx, call) = n.approve(&plan, input.clone());
    cms.submit_draft(draft.id, draft.edit_version)?;
    assert!(n.registry.dispatch(&ctx, op, call).await.is_err());
    assert_eq!(n.generation(), 2);
    let revised = n.plan(op, &input).await;
    assert!(
        revised.impact.changes["affected"]
            .to_string()
            .contains(&draft.id.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn a_supplied_lock_is_binding_even_in_a_group_and_an_off_part_stays_off()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let mut base = words("base", "");
    let client = words("client", r#"require = [{id="test.base",version="^1"}]"#);
    n.change("part.install", n.upload(&base)).await?;
    n.change("part.install", n.upload(&client)).await?;
    let old = active(&n.store, n.network)?;
    let mut stale = client.clone();
    stale.insert(
        "part.lock".into(),
        serde_json::to_vec(&old.part("test.client").unwrap().lock)?,
    );
    let target = json!({"id":"test.client"});
    n.change("part.disable", target.clone()).await?;
    version(&mut base, "1.1.0");
    let mut input = json!({"id":"test.base","upload":n.upload(&base)["upload"],"together":[n.upload(&stale)["upload"]]});
    let blocked = n.plan("part.update", &input).await;
    assert!(
        blocked.impact.changes["blocked"]
            .to_string()
            .contains("part.lock")
    );
    assert!(n.change("part.update", input.clone()).await.is_err());
    assert_eq!(n.generation(), 3);
    input["together"] = json!([n.upload(&client)["upload"]]);
    let plan = n.plan("part.update", &input).await;
    assert!(
        plan.impact.changes["coordinated"]
            .to_string()
            .contains("stays off")
    );
    n.change("part.update", input).await?;
    assert!(active(&n.store, n.network)?.part("test.client").is_none());
    n.change("part.enable", target).await?;
    let new = active(&n.store, n.network)?;
    let pin = &new.part("test.client").unwrap().lock.dependencies["test.base"];
    assert_eq!(pin.version.to_string(), "1.1.0");
    Ok(())
}

#[tokio::test]
async fn a_provider_update_cannot_grant_or_revive_rights_for_a_consumer()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_ops::auth::PartAuthority;
    use std::{collections::BTreeSet, sync::Arc};

    struct Revoked;
    impl PartAuthority for Revoked {
        fn grants(&self, _: &WriteTx, _: &str, _: NetworkId) -> Result<BTreeSet<String>, ApiError> {
            Ok(BTreeSet::new())
        }

        fn withdraw(
            &self,
            _: &mut WriteTx,
            _: NetworkId,
            _: &BTreeSet<String>,
        ) -> Result<(), ApiError> {
            Ok(())
        }
    }

    let n = Network::new();
    let mut base = words("base", "");
    let client = words(
        "client",
        r#"
require = [{id="test.base",version="^1"}]
rights = ["content.read"]
"#,
    );
    n.change("part.install", n.upload(&base)).await?;
    n.change("part.install", n.upload(&client)).await?;
    version(&mut base, "1.1.0");
    let op = "part.update";
    let input = json!({"id":"test.base","upload":n.upload(&base)["upload"]});
    let plan = n.plan(op, &input).await;
    assert_eq!(plan.impact.changes["rights"], json!(["content.read"]));
    assert!(
        plan.impact.changes["coordinated"]
            .to_string()
            .contains("content.read")
    );
    let (ctx, call) = n.approve(&plan, input.clone());
    let revoked = ctx
        .clone()
        .with_service(Arc::new(Revoked) as Arc<dyn PartAuthority>);
    assert_eq!(
        n.registry
            .dispatch(&revoked, op, call.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(n.generation(), 2);

    let mut forbidden = words(
        "client",
        r#"
require = [{id="test.base",version="^1"}]
rights = ["auth.admin"]
"#,
    );
    version(&mut forbidden, "1.1.0");
    let mut expanded = input;
    expanded["together"] = json!([n.upload(&forbidden)["upload"]]);
    let denied = n.plan(op, &expanded).await;
    assert_eq!(denied.impact.changes["denied"], json!(["auth.admin"]));
    assert_eq!(
        n.change(op, expanded).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(n.generation(), 2);
    n.registry.dispatch(&ctx, op, call).await?;
    let new = active(&n.store, n.network)?;
    assert_eq!(new.generation(), 3);
    let consumer = new.part("test.client").unwrap();
    assert_eq!(
        consumer.lock.dependencies["test.base"].version.to_string(),
        "1.1.0"
    );
    assert_eq!(consumer.grants, BTreeSet::from(["content.read".to_owned()]));
    Ok(())
}

#[tokio::test]
async fn a_disabled_consumer_keeps_its_pin_in_the_removal_confirmation()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let mut base = words("base", "");
    n.change("part.install", n.upload(&base)).await?;
    let consumer = words("consumer", r#"require = [{id="test.base",version="^1"}]"#);
    n.change("part.install", n.upload(&consumer)).await?;
    let provider = || {
        n.store.read(|tx| {
            Ok(tx.get(parts::SETS, &n.network)?.unwrap().value.parts["test.base"].release)
        })
    };
    let original = provider()?;
    n.change("part.disable", json!({"id":"test.consumer"}))
        .await?;
    version(&mut base, "1.1.0");
    n.change(
        "part.update",
        json!({"id":"test.base","upload":n.upload(&base)["upload"]}),
    )
    .await?;
    let current = provider()?;
    assert_ne!(original, current);
    let plan = n
        .plan("part.remove", &json!({"id":"test.consumer","data":"keep"}))
        .await;
    assert_eq!(
        plan.impact.changes["dependencies"],
        json!([format!(
            "test.base 1.0.0 ({original}) pinned. Installed version 1.1.0 ({current})"
        )])
    );
    Ok(())
}

#[tokio::test]
async fn missing_dependencies_and_dependents_are_named_even_when_off() {
    let n = Network::new();
    let consumer = words("consumer", r#"require = [{id="test.base",version="^1"}]"#);
    let upload = n.upload(&consumer);
    let plan = n.plan("part.install", &upload).await;
    assert!(
        plan.impact.changes["blocked"]
            .to_string()
            .contains("test.base")
    );
    assert!(n.change("part.install", upload.clone()).await.is_err());
    n.change("part.install", n.upload(&words("base", "")))
        .await
        .unwrap();
    let ready = n.plan("part.install", &upload).await;
    let changes = &ready.impact.changes;
    assert_eq!(changes["network"], json!(n.network));
    let (ctx, call) = n.approve(&ready, upload);
    let result = n
        .registry
        .dispatch(&ctx, "part.install", call)
        .await
        .unwrap();
    let installed = n
        .store
        .read(|tx| tx.get(parts::SETS, &n.network))
        .unwrap()
        .unwrap()
        .value;
    let lock = installed.parts["test.consumer"].release;
    let base = installed.parts["test.base"].release;
    assert_eq!(
        changes["origin"],
        format!("Verified folder with lock digest {lock}")
    );
    assert_eq!(
        changes["dependencies"],
        json!([format!("test.base 1.0.0 ({base})")])
    );
    let draft_id = result["draft_id"].as_str().unwrap();
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    let draft = cms
        .draft(serde_json::from_value(result["draft_id"].clone()).unwrap())
        .unwrap();
    assert_eq!(draft.name, "Content import");
    assert_eq!(draft.environment, "dev");
    let next = result["publication"].as_str().unwrap();
    assert!(
        next.contains("publish") && next.contains(draft_id),
        "{next}"
    );
    let disable = json!({"id":"test.base"});
    assert!(
        n.change("part.disable", disable)
            .await
            .unwrap_err()
            .message
            .contains("test.consumer")
    );
    n.change("part.disable", json!({"id":"test.consumer"}))
        .await
        .unwrap();
    let remove = json!({"id":"test.base","data":"keep"});
    assert!(
        n.change("part.remove", remove)
            .await
            .unwrap_err()
            .message
            .contains("test.consumer")
    );
    assert_eq!(n.generation(), 3);
}

/// Every person who cannot make a change is sent to an owner. That only helps
/// if an owner holds each right that a part can have.
#[test]
fn an_owner_holds_every_right_that_a_part_can_ask_for() {
    let n = Network::new();
    let host = atoll_part::catalogue().unwrap().values();
    let missing: Vec<_> = host
        .filter_map(|item| item.right.as_deref())
        .filter(|right| atoll_ops::auth::delegable(right) && !n.ctx.principal.allows(right))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
}

#[tokio::test]
async fn a_refusal_names_the_missing_right_and_what_helps() {
    let password = OperationId::generate().to_string();
    let mut n = Network::provision(tempfile::tempdir().unwrap(), &password);
    let admin = n.second_operator(&password).await.unwrap();
    let mut base = words("base", r#"rights = ["content.read","players.read"]"#);
    let owner = std::mem::replace(&mut n.ctx, admin);
    let input = n.upload(&base);
    let reason = "test.base needs the right players.read, which you do not have in this network. An owner can make this change";
    let plan = n.plan("part.install", &input).await;
    assert_eq!(plan.impact.changes["denied"], json!(["players.read"]));
    assert_eq!(plan.impact.changes["blocked"], json!([reason]));
    let refused = n.change("part.install", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(refused.message, reason);
    n.ctx = owner;
    n.change("part.install", n.upload(&base)).await.unwrap();

    // Nobody holds a right before the part that introduces it is installed.
    let require = r#"require = [{id="test.base",version="^1"}]"#;
    let client = words("client", require);
    n.change("part.install", n.upload(&client)).await.unwrap();
    let mut client = words(
        "client",
        &format!("{require}\nrights = [\"test.base.read\"]"),
    );
    version(&mut client, "1.1.0");
    version(&mut base, "1.1.0");
    let mut header = String::from_utf8(base["part.toml"].clone()).unwrap();
    for (list, first) in [
        ("rights = [", r#""test.base.read","#),
        (
            "provide = [",
            r#"{id="test.base.opened",kind="event",file="opened.json",right="test.base.read"},"#,
        ),
    ] {
        header = header.replacen(list, &format!("{list}{first}"), 1);
    }
    base.insert("part.toml".into(), header.into_bytes());
    let event = json!({"version":1,"json_schema":{
        "type":"object","properties":{},"additionalProperties":false
    }});
    base.insert("opened.json".into(), event.to_string().into_bytes());
    let mut update = n.upload(&base);
    update["id"] = json!("test.base");
    let mut both = update.clone();
    both["together"] = json!([n.upload(&client)["upload"]]);
    let refused = n.change("part.update", both).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(
        refused.message,
        "test.client asks for the right test.base.read, which test.base introduces in this same change. Update test.base on its own first"
    );
    n.change("part.update", update).await.unwrap();
    n.next_request();
    let mut update = n.upload(&client);
    update["id"] = json!("test.client");
    n.change("part.update", update).await.unwrap();
}

#[tokio::test]
async fn corrupt_upload_and_wrong_grants_never_replace_a_working_part() {
    let n = Network::new();
    let files = words("base", "");
    n.change("part.install", n.upload(&files)).await.unwrap();
    let denied = words("forbidden", r#"rights = ["auth.admin"]"#);
    let input = n.upload(&denied);
    let plan = n.plan("part.install", &input).await;
    assert_eq!(plan.impact.changes["denied"], json!(["auth.admin"]));
    let refused = n.change("part.install", input).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden);
    assert_eq!(
        refused.message,
        "test.forbidden asks for the right auth.admin, which no part can have"
    );
    let mut update = files;
    version(&mut update, "1.1.0");
    let mut input = n.upload(&update);
    input["id"] = json!("test.base");
    let plan = n.plan("part.update", &input).await;
    let (ctx, call) = n.approve(&plan, input);
    let id = BlobId::digest(&atoll_part::encode_folder(&update).unwrap()).to_string();
    std::fs::write(
        n.dir
            .path()
            .join("blobs/uploads")
            .join(&id[..2])
            .join(&id[2..]),
        b"changed",
    )
    .unwrap();
    assert!(
        n.registry
            .dispatch(&ctx, "part.update", call)
            .await
            .is_err()
    );
    assert_eq!(n.generation(), 1);
}

fn version(files: &mut Files, version: &str) {
    let text = std::str::from_utf8(&files["part.toml"])
        .unwrap()
        .replacen("1.0.0", version, 1);
    files.insert("part.toml".into(), text.into_bytes());
    files.remove("part.lock");
}

#[tokio::test]
async fn the_plan_says_when_this_server_does_not_run_the_code_of_a_part() {
    use atoll_control::settlement::{DeliveryRequest, PreparedDelivery, Service};

    // Whether the code of a part compiles in time.
    struct Host(bool);
    impl Service for Host {
        fn prepare(&self, _: &DeliveryRequest) -> Result<Box<dyn PreparedDelivery>, ApiError> {
            Err(ApiError::new(ErrorCode::Unavailable, "Nothing runs here"))
        }

        fn compile(&self, component: &[u8]) -> Result<(), ApiError> {
            assert!(component.starts_with(b"\0asm"));
            match self.0 {
                true => Ok(()),
                false => Err(ApiError::new(
                    ErrorCode::Unavailable,
                    "That takes too long.",
                )),
            }
        }
    }

    let mut n = Network::new();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let quests = atoll_part::read_folder(&path).unwrap();
    let says = async |n: &Network, files: &Files| {
        let plan = n.plan("part.install", &n.upload(files)).await;
        let notices = plan.impact.changes["notices"].to_string();
        notices.contains("trail.beacon_quests does not run on this server")
    };
    assert!(says(&n, &quests).await);
    assert!(!says(&n, &words("first", "")).await);
    let host = |quick| std::sync::Arc::new(Host(quick)) as std::sync::Arc<dyn Service>;
    n.ctx = n.ctx.clone().with_service(host(true));
    assert!(!says(&n, &quests).await);

    // The owner hears about slow code before anybody clicks.
    n.ctx = n.ctx.clone().with_service(host(false));
    let plan = n.plan("part.install", &n.upload(&quests)).await;
    assert_eq!(
        plan.impact.changes["blocked"],
        json!(["trail.quests cannot run here. That takes too long"])
    );
    let error = n.change("part.install", n.upload(&quests)).await;
    assert!(error.is_err());
    n.change("part.install", n.upload(&words("first", "")))
        .await
        .unwrap();
}

#[tokio::test]
async fn beacon_quests_rebases_local_choices_by_id_and_refuses_a_lost_step() {
    let n = Network::new();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let mut files = atoll_part::read_folder(&path).unwrap();
    let id = "trail.beacon_quests";
    version(&mut files, "1.0.0");
    let header = std::str::from_utf8(&files["part.toml"]).unwrap().replacen(
        "provide = [",
        "provide = [\n{kind='recipe',id='trail.other',file='other.json'},",
        1,
    );
    files.insert("part.toml".into(), header.into_bytes());
    files.insert("other.json".into(), files["recipes/qualify.json"].clone());
    n.change("part.install", n.upload(&files)).await.unwrap();
    let replace = json!({"id":id,"recipe":"trail.advance","step":"win","with":"trail.other"});
    n.change("part.replace", replace).await.unwrap();
    let old = active(&n.store, n.network).unwrap();
    let update = |files: &Files| json!({"id":id,"upload":n.upload(files)["upload"]});
    version(&mut files, "1.1.0");
    n.change("part.update", update(&files)).await.unwrap();
    let set = active(&n.store, n.network).unwrap();
    assert_eq!(
        set.resolution().bindings["trail.advance"]["win"],
        "trail.other"
    );
    assert_eq!(old.part(id).unwrap().lock.version.to_string(), "1.0.0");
    assert_eq!(set.part(id).unwrap().lock.version.to_string(), "1.1.0");
    let recipe = std::str::from_utf8(&files["recipes/advance.json"])
        .unwrap()
        .replace("win", "winner");
    files.insert("recipes/advance.json".into(), recipe.into_bytes());
    let input = update(&files);
    let plan = n.plan("part.update", &input).await;
    assert!(
        plan.impact.changes["blocked"]
            .to_string()
            .contains("Step trail.advance.win is missing")
    );
    assert!(n.change("part.update", input).await.is_err());
    assert_eq!(n.generation(), 3);
}

fn rules() -> Files {
    BTreeMap::from([
        (
            "part.toml".into(),
            br#"
            format = 1
            id = "demo.rules"
            version = "1.0.0"
            host = "^1"
            provide = [{kind="type", id="demo.rule", file="rule.json"}]
        "#
            .to_vec(),
        ),
        (
            "rule.json".into(),
            br#"{"version":1,"json_schema":{"type":"object"}}"#.to_vec(),
        ),
    ])
}

fn trial() -> atoll_kraken::distribution::Rollout {
    atoll_kraken::distribution::Rollout {
        generation: 2,
        groups: ["canary".to_owned()].into(),
        start_at: None,
        reject_at: std::num::NonZeroU32::new(1).unwrap(),
    }
}

#[tokio::test]
async fn replacing_a_scheduled_import_requires_cancelling_its_guard_first()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{DraftStatus, Kraken, distribution::Hub};
    use atoll_types::AccountId;
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    let author = AccountId::generate();
    let install = |name| n.upload(&words(name, ""));
    let first = n.change("part.install", install("first")).await?;
    let draft = cms.draft(serde_json::from_value(first["draft_id"].clone())?)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    cms.publish(draft.id, candidate.digest, author)?;
    let next = n.change("part.install", install("second")).await?;
    let draft = cms.draft(serde_json::from_value(next["draft_id"].clone())?)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let disable = json!({"id":"test.second"});
    let op = "part.disable";
    let stale = n.plan(op, &disable).await;
    let discard = "kraken.draft.discard";
    let close = json!({"draft_id":draft.id,"expected":draft.edit_version});
    let earlier = n.plan(discard, &close).await;
    let edit = "kraken.draft.patch";
    let patch = json!({"draft_id":draft.id,"expected":draft.edit_version,
        "id":draft.changes.keys().next().unwrap(),
        "edits":[{"path":"/text/translations/en","value":"Welcome"}]});
    let edit_plan = n.plan(edit, &patch).await;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    hub.schedule_guarded(trial(), candidate.digest, author)?;
    let (ctx, call) = n.approve(&edit_plan, patch.clone());
    assert!(n.registry.dispatch(&ctx, edit, call).await.is_err());
    let refused = n.refused_plan(edit, patch).await;
    assert!(
        refused.message.contains("Cancel the scheduled rollout"),
        "{refused}"
    );
    let refused = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    assert!(
        refused.message.contains("Cancel the scheduled rollout"),
        "{refused}"
    );
    let (ctx, call) = n.approve(&earlier, close.clone());
    assert!(n.registry.dispatch(&ctx, discard, call).await.is_err());
    let error = n.refused_plan(discard, close).await;
    assert!(
        error.message.contains("Cancel the scheduled rollout"),
        "{error}"
    );
    let (ctx, call) = n.approve(&stale, disable.clone());
    assert!(n.registry.dispatch(&ctx, op, call).await.is_err());
    let refused = n.refused_plan(op, disable.clone()).await;
    assert!(
        refused.message.contains("Cancel the scheduled rollout"),
        "{refused}"
    );
    assert_eq!(cms.draft(draft.id)?.candidate, Some(candidate.digest));
    assert!(hub.rollout()?.is_some());
    hub.finish_rollout(2)?;
    n.change(op, disable).await?;
    assert_eq!(cms.draft(draft.id)?.status, DraftStatus::Discarded);
    let other = n.change("part.install", install("other")).await?;
    let draft = cms.draft(serde_json::from_value(other["draft_id"].clone())?)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let published = cms.publish(draft.id, candidate.digest, author)?;
    assert_eq!(published.generation, 2);
    Ok(())
}

#[tokio::test]
async fn a_scheduled_candidate_keeps_types_its_baseline_does_not_use()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{DraftEdit, Kraken, distribution::Hub};
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    n.change("part.install", n.upload(&words("base", "")))
        .await?;
    let first = editing_import(&n.store, n.network)?;
    let baseline = cms.submit_draft(first.id, first.edit_version)?;
    cms.publish(first.id, baseline.digest, first.author)?;
    let mut files = rules();
    n.change("part.install", n.upload(&files)).await?;
    let entry = cms.create("test:new".parse()?, "demo.rule", 1, json!({}))?;
    let draft = cms.create_draft("dev", "New rule", first.author)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(entry.reference())])?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    version(&mut files, "1.1.0");
    files.insert(
        "rule.json".into(),
        br#"{"version":2,"migrations":{"1":"demo.expand"},"json_schema":{"type":"object"}}"#
            .to_vec(),
    );
    let input = json!({"id":"demo.rules","upload":n.upload(&files)["upload"]});
    let stale = n.plan("part.update", &input).await;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    hub.schedule_guarded(trial(), candidate.digest, first.author)?;
    let (ctx, call) = n.approve(&stale, input.clone());
    assert!(
        n.registry
            .dispatch(&ctx, "part.update", call)
            .await
            .is_err()
    );
    let error = n.refused_plan("part.update", input).await;
    assert!(
        error
            .message
            .contains("scheduled release needs demo.rule version 1"),
        "{error}"
    );
    let live = cms.publish(draft.id, candidate.digest, first.author)?;
    assert_eq!(live.content[&entry.id].reference(), entry.reference());
    Ok(())
}

#[tokio::test]
async fn a_canary_cannot_lose_the_part_needed_to_recover_its_parent()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{
        DraftEdit, Kraken,
        distribution::{
            Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase, ServerMessage,
        },
    };
    use atoll_types::AccountId;
    let n = Network::new();
    let mut files = rules();
    n.change("part.install", n.upload(&files)).await?;
    let cms = Kraken::new(n.store.clone(), n.network);
    let author = AccountId::generate();
    let entry = cms.create("test:first".parse()?, "demo.rule", 1, json!({}))?;
    let candidate = |edit| {
        let draft = cms.create_draft("dev", "Trial", author)?;
        let draft = cms.save_draft(draft.id, 0, &[edit])?;
        cms.submit_draft(draft.id, draft.edit_version)
    };
    let first = candidate(DraftEdit::Pin(entry.reference()))?;
    let baseline = cms.publish(first.draft, first.digest, author)?;
    let next = candidate(DraftEdit::Remove(entry.id))?;
    let hub = Hub::new(cms.clone(), "dev", 8)?;
    hub.schedule_guarded(trial(), next.digest, author)?;
    cms.publish(next.draft, next.digest, author)?;
    cms.delete(entry.id, entry.revision)?;
    version(&mut files, "1.1.0");
    files.insert(
        "rule.json".into(),
        br#"{"version":2,"migrations":{"1":"demo.expand"},"json_schema":{"type":"object"}}"#
            .to_vec(),
    );
    for (op, input) in [
        ("part.remove", json!({"id":"demo.rules","data":"keep"})),
        ("part.disable", json!({"id":"demo.rules"})),
        (
            "part.update",
            json!({"id":"demo.rules","upload":n.upload(&files)["upload"]}),
        ),
    ] {
        let err = n.refused_plan(op, input).await;
        assert!(
            err.message.contains("Automatic recovery needs demo.rule"),
            "{err}"
        );
    }
    let grant = Grant::new("trial", ConsumerKind::Server, "dev")
        .allow_schema("demo.rule")
        .group("canary");
    let hello = grant.hello();
    let mut session = hub.subscribe(grant, hello).await?;
    assert!(matches!(session.next().await?, ServerMessage::Snapshot(_)));
    session
        .receive(ClientMessage::Ack(Acknowledgement::new(
            "trial",
            2,
            Phase::Rejected(ApiError::new(ErrorCode::InvalidInput, "activation refused")),
        )))
        .await?;
    let recovered = cms.active_release("dev")?.unwrap();
    assert_eq!(recovered.generation, 3);
    assert_eq!(recovered.digest, baseline.digest);
    assert_eq!(recovered.content, baseline.content);
    assert_eq!(n.generation(), 1);
    Ok(())
}

#[tokio::test]
async fn a_disabled_folder_cannot_hold_another_providers_entries_hostage()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let original = words("inactive", "");
    n.change("part.install", n.upload(&original)).await?;
    n.change("part.disable", json!({"id":"test.inactive"}))
        .await?;
    // The disabled update passes validation but cannot claim the family.
    let mut inactive = rules();
    let header = String::from_utf8(inactive.remove("part.toml").unwrap())?
        .replace("demo.rules", "test.inactive");
    inactive.insert("part.toml".into(), header.into_bytes());
    version(&mut inactive, "1.1.0");
    n.change(
        "part.update",
        json!({"id":"test.inactive","upload":n.upload(&inactive)["upload"]}),
    )
    .await?;
    n.change("part.install", n.upload(&rules())).await?;
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    let entry = cms.create("test:rule".parse()?, "demo.rule", 1, json!({}))?;
    let remove = |id| json!({"id":id,"data":"keep"});
    n.change("part.remove", remove("test.inactive")).await?;
    assert_eq!(cms.get(entry.id, None)?, Some(entry));
    assert!(n.change("part.remove", remove("demo.rules")).await.is_err());
    assert_eq!(n.generation(), 5);
    Ok(())
}

#[tokio::test]
async fn installing_an_identical_type_cannot_claim_a_network_family()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{Kraken, Schema};
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    let input = n.upload(&rules());
    let stale = n.plan("part.install", &input).await;
    let original = Schema::new("demo.rule", 1, json!({"type":"object"}));
    cms.register_schema(original.clone())?;
    let (ctx, call) = n.approve(&stale, input.clone());
    assert!(
        n.registry
            .dispatch(&ctx, "part.install", call)
            .await
            .is_err()
    );
    let error = n.refused_plan("part.install", input).await;
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        error.message.contains("Rename the part type demo.rule"),
        "{error}"
    );
    assert_eq!(n.generation(), 0);
    assert_eq!(cms.schema("demo.rule", 1)?, Some(original));
    cms.register_schema(Schema::new("demo.rule", 2, json!({"type":"string"})))?;
    Ok(())
}

#[tokio::test]
async fn a_late_edit_cannot_move_a_v1_head_to_an_inactive_intermediate_version()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{Kraken, operations::DraftBatch};
    let n = Network::new();
    let files = rules();
    n.change("part.install", n.upload(&files)).await?;
    let cms = Kraken::new(n.store.clone(), n.network);
    let entry = cms.create("hub:old".parse()?, "demo.rule", 1, json!({}))?;
    let draft = n
        .change(
            "kraken.draft.create",
            json!({"environment":"dev","name":"Earlier migration"}),
        )
        .await?;
    let patch =
        json!({"draft_id":draft["draft_id"],"expected":0,"id":entry.id,"version":2,"edits":[]});
    let op = "kraken.draft.patch";
    let upgrade = |minor: u32| {
        let mut next = files.clone();
        version(&mut next, &format!("1.{minor}.0"));
        next.insert(
            "rule.json".into(),
            serde_json::to_vec(&json!({
                "version":minor,"migrations":{"1":"demo.expand"},"json_schema":{"type":"object"}
            }))
            .unwrap(),
        );
        json!({"id":"demo.rules","upload":n.upload(&next)["upload"]})
    };
    n.change("part.update", upgrade(2)).await?;
    let stale = n.plan(op, &patch).await;
    n.change("part.update", upgrade(3)).await?;
    let (ctx, call) = n.approve(&stale, patch.clone());
    assert!(n.registry.dispatch(&ctx, op, call).await.is_err());
    let refused = n.refused_plan(op, patch).await;
    assert!(refused.message.contains("active version 3"));
    let v2 = cms.schema("demo.rule", 2)?.unwrap();
    let proposal = n.store.read(|tx| {
        let batch = DraftBatch::load(tx, &cms, None)?;
        Ok(batch.propose(tx, entry.id, entry.key.clone(), &v2, &json!({})))
    })?;
    assert!(proposal.unwrap_err().message.contains("active version 3"));
    let error = cms
        .update(entry.id, entry.revision, 2, json!({}))
        .unwrap_err();
    assert!(error.message.contains("active version 3"));
    let migrated = cms.update(entry.id, entry.revision, 3, json!({}))?;
    assert_eq!(migrated.schema_version, 3);
    Ok(())
}

#[tokio::test]
async fn upgrading_requires_a_direct_migration_for_saved_published_and_provisional_versions()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{DraftEdit, Kraken};
    use atoll_types::AccountId;
    let n = Network::new();
    let mut files = rules();
    n.change("part.install", n.upload(&files)).await?;
    version(&mut files, "2.0.0");
    files.insert(
        "rule.json".into(),
        br#"{"version":2,"json_schema":{"type":"object"}}"#.to_vec(),
    );
    let update = |files: &Files| json!({"id":"demo.rules","upload":n.upload(files)["upload"]});
    let input = update(&files);
    let stale = n.plan("part.update", &input).await;
    let cms = Kraken::new(n.store.clone(), n.network);
    let live = cms.create("hub:live".parse()?, "demo.rule", 1, json!({}))?;
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Rules", author)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(live.reference())])?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    cms.publish(draft.id, candidate.digest, author)?;
    cms.delete(live.id, 1)?;
    cms.create("hub:saved".parse()?, "demo.rule", 1, json!({}))?;
    let draft = n
        .change(
            "kraken.draft.create",
            json!({"environment":"dev","name":"Rules"}),
        )
        .await?;
    let open = n
        .change(
            "kraken.draft.add",
            json!({"draft_id":draft["draft_id"],"expected":0,
        "key":"hub:open","schema":"demo.rule","version":1,"payload":{}}),
        )
        .await?;
    let (ctx, call) = n.approve(&stale, input.clone());
    assert!(
        n.registry
            .dispatch(&ctx, "part.update", call)
            .await
            .is_err()
    );
    let error = n.refused_plan("part.update", input).await;
    for name in ["hub:live", "hub:saved", "hub:open", "migration"] {
        assert!(error.message.contains(name), "{error}");
    }
    assert_eq!(n.generation(), 1);
    files.insert(
        "rule.json".into(),
        br#"{"version":2,"migrations":{"1":"demo.expand"},"json_schema":{"type":"object"}}"#
            .to_vec(),
    );
    n.change("part.update", update(&files)).await?;
    n.change(
        "kraken.draft.patch",
        json!({"draft_id":draft["draft_id"],"expected":1,
        "id":open["entry_id"],
        "version":2,"edits":[]}),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn an_unpublished_entry_guards_its_provider_and_disabled_schemas_cannot_create_entries()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{Kraken, operations::DraftBatch};
    use atoll_types::ContentId;

    let n = Network::new();
    n.change("part.install", n.upload(&rules())).await?;
    let cms = Kraken::new(n.store.clone(), n.network);
    let input = json!({"id":"demo.rules","data":"keep"});
    let remove = "part.remove";
    let stale = n.plan(remove, &input).await;
    let draft = n
        .change(
            "kraken.draft.create",
            json!({"environment":"dev","name":"Rules"}),
        )
        .await?;
    let id = &draft["draft_id"];
    let add = json!({"draft_id":id,"expected":0,"key":"hub:pending","schema":"demo.rule","version":1,"payload":{}});
    n.change("kraken.draft.add", add).await?;
    assert!(cms.get_by_key(&"hub:pending".parse()?, None)?.is_none());
    let (ctx, call) = n.approve(&stale, input.clone());
    assert_eq!(
        n.registry
            .dispatch(&ctx, remove, call)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let plan = n.plan(remove, &input).await;
    assert!(
        plan.impact.changes["blocked"]
            .to_string()
            .contains("hub:pending")
    );
    let candidate = cms.submit_draft(serde_json::from_value(id.clone())?, 1)?;
    let blocked = n.change(remove, input.clone()).await.unwrap_err();
    assert!(blocked.message.contains("hub:pending"), "{blocked}");
    assert_eq!(
        cms.draft(candidate.draft)?.candidate,
        Some(candidate.digest)
    );

    let other = n
        .change(
            "kraken.draft.create",
            json!({"environment":"dev","name":"Other"}),
        )
        .await?;
    let next = json!({"draft_id":other["draft_id"],"expected":0,"key":"hub:second","schema":"demo.rule","version":1,"payload":{}});
    let action = "kraken.draft.add";
    let planned = n.plan(action, &next).await;
    let target = json!({"id":"demo.rules"});
    let disable = n.plan("part.disable", &target).await;
    assert!(
        disable.impact.changes["affected"]
            .to_string()
            .contains("hub:pending")
    );
    n.change("part.disable", target).await?;
    let (ctx, call) = n.approve(&planned, next.clone());
    assert!(n.registry.dispatch(&ctx, action, call).await.is_err());
    let call = Call {
        mode: Mode::Plan,
        input: next,
        plan_id: None,
    };
    let error = n
        .registry
        .dispatch(&n.ctx.fresh(), action, call)
        .await
        .unwrap_err();
    assert!(error.message.contains("demo.rule"), "{error}");
    let schema = cms.schema("demo.rule", 1)?.unwrap();
    let key = "hub:second".parse::<atoll_kraken::ContentKey>()?;
    assert!(cms.create(key.clone(), "demo.rule", 1, json!({})).is_err());
    n.store.read(|tx| {
        let batch = DraftBatch::load(tx, &cms, None)?;
        assert!(
            batch
                .propose(tx, ContentId::generate(), key, &schema, &json!({}))
                .is_err()
        );
        Ok(())
    })?;
    assert!(n.change(remove, input.clone()).await.is_err());
    n.change("kraken.draft.discard", json!({"draft_id":id,"expected":1}))
        .await?;
    n.change(remove, input).await?;
    Ok(())
}

#[tokio::test]
async fn removal_checks_authored_heads_and_published_pins_after_retirement() {
    use atoll_kraken::{DraftEdit, Kraken};
    use atoll_types::AccountId;
    let n = Network::new();
    n.change("part.install", n.upload(&rules())).await.unwrap();
    let input = json!({"id":"demo.rules","data":"keep"});
    let remove = "part.remove";
    let stale = n.plan(remove, &input).await;

    let cms = Kraken::new(n.store.clone(), n.network);
    assert!(cms.schema("demo.rule", 1).unwrap().is_some());
    let row = cms
        .create("hub:entry".parse().unwrap(), "demo.rule", 1, json!({}))
        .unwrap();
    let (ctx, call) = n.approve(&stale, input.clone());
    assert_eq!(
        n.registry
            .dispatch(&ctx, remove, call)
            .await
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let plan = n.plan(remove, &input).await;
    assert!(
        plan.impact.changes["blocked"]
            .to_string()
            .contains("hub:entry")
    );

    let author = AccountId::generate();
    let publish = |edit| {
        let draft = cms.create_draft("dev", "rules", author).unwrap();
        let draft = cms
            .save_draft(draft.id, draft.edit_version, &[edit])
            .unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        cms.publish(candidate.draft, candidate.digest, author)
            .unwrap();
    };
    publish(DraftEdit::Pin(row.reference()));
    n.change("part.disable", json!({"id":"demo.rules"}))
        .await
        .unwrap();
    cms.delete(row.id, row.revision).unwrap();
    let error = n.change(remove, input.clone()).await.unwrap_err();
    assert!(error.message.contains("hub:entry in dev"), "{error}");
    publish(DraftEdit::Remove(row.id));
    n.change(remove, input).await.unwrap();
    assert_eq!(n.generation(), 3);
}

fn book() -> Files {
    BTreeMap::from([
        (
            "part.toml".into(),
            br#"
format = 1
id = "test.book"
version = "1.0.0"
host = "^1"
provide = [
  {kind="type", id="test.chapter", file="chapter.json"},
  {kind="texts", id="test.pages", file="en.json"},
  {kind="pack", id="test.caption", file="label.json", target="test/lang/en_us.json"}
]
"#
            .to_vec(),
        ),
        (
            "chapter.json".into(),
            br#"{"version":1,"json_schema":{"type":"object"}}"#.to_vec(),
        ),
        (
            "en.json".into(),
            br#"{"hello":"Hello","bye":"Bye"}"#.to_vec(),
        ),
        ("label.json".into(), br#"{"test.caption":"Book"}"#.to_vec()),
    ])
}

/// Bypass Drop after all writes in the real switch, or just after commit.
/// The recovered generation must agree with the files, draft and active type.
#[tokio::test]
async fn abrupt_exit_during_an_update_recovers_the_last_committed_files() {
    use atoll_pack::parts::PartAssets;
    use std::process::{self, Command};
    const CHILD: &str = "ATOLL_TEST_PART_SWITCH";
    const INTERRUPTED: i32 = 62;

    struct StopAtAudit(String);
    impl AuditSink for StopAtAudit {
        fn record(&self, tx: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
            assert_eq!(event.operation, self.0);
            let rows = tx.scan(parts::SETS)?;
            let set = &rows[0].1.value;
            assert_eq!(
                set.generation,
                if event.operation == "part.enable" {
                    3
                } else {
                    2
                }
            );
            let enabled = matches!(event.operation, "part.enable" | "part.update");
            assert_eq!(
                set.parts.contains_key("test.book"),
                event.operation != "part.remove"
            );
            assert_eq!(
                set.parts.get("test.book").is_some_and(|p| p.enabled),
                enabled
            );
            assert_eq!(
                PartAssets::active(tx, rows[0].0)?.len(),
                usize::from(enabled)
            );
            assert_eq!(
                tx.scan(parts::FILES)?.len(),
                if event.operation == "part.update" {
                    2
                } else {
                    1
                }
            );
            process::exit(INTERRUPTED)
        }
    }

    if let Ok(case) = std::env::var(CHILD) {
        let (op, phase) = case.split_once('/').unwrap();
        let n = Network::open(tempfile::tempdir_in(".").unwrap());
        let mut files = book();
        n.change("part.install", n.upload(&files)).await.unwrap();
        let mut input = json!({"id":"test.book"});
        match op {
            "part.enable" => {
                n.change("part.disable", input.clone()).await.unwrap();
            }
            "part.remove" => input["data"] = "keep".into(),
            "part.update" => {
                version(&mut files, "1.1.0");
                files.insert("en.json".into(), br#"{"hello":"Welcome"}"#.to_vec());
                files.insert(
                    "label.json".into(),
                    br#"{"test.caption":"New book"}"#.to_vec(),
                );
                input["upload"] = n.upload(&files)["upload"].clone();
            }
            "part.disable" => {}
            _ => panic!("unknown switch"),
        }
        let plan = n.plan(op, &input).await;
        let (mut ctx, call) = n.approve(&plan, input);
        if phase == "switch" {
            ctx = ctx.with_service(WriteServices::new(
                n.store.clone(),
                StopAtAudit(op.to_owned()),
            ));
        }
        n.registry.dispatch(&ctx, op, call).await.unwrap();
        assert_eq!(phase, "committed");
        process::exit(INTERRUPTED)
    }

    for op in ["part.update", "part.disable", "part.enable", "part.remove"] {
        for phase in ["switch", "committed"] {
            let dir = tempfile::tempdir().unwrap();
            let process = Command::new(std::env::current_exe().unwrap())
                .current_dir(dir.path())
                .args([
                    "--exact",
                    "parts::abrupt_exit_during_an_update_recovers_the_last_committed_files",
                ])
                .env(CHILD, format!("{op}/{phase}"))
                .output()
                .unwrap();
            assert_eq!(
                process.status.code(),
                Some(INTERRUPTED),
                "{op}/{phase}: {process:?}"
            );
            let data = std::fs::read_dir(dir.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let store = Store::open(data).unwrap();
            let rows = store.read(|tx| tx.scan(parts::SETS)).unwrap();
            assert_eq!(rows.len(), 1);
            let network = rows[0].0;
            let set = active(&store, network).unwrap();
            let committed = phase == "committed";
            let updated = committed && op == "part.update";
            let enabled = if committed {
                matches!(op, "part.enable" | "part.update")
            } else {
                op != "part.enable"
            };
            assert_eq!(
                set.generation(),
                1 + u64::from(op == "part.enable") + u64::from(committed)
            );
            assert_eq!(
                rows[0].1.value.parts.contains_key("test.book"),
                !(committed && op == "part.remove")
            );
            assert_eq!(set.part("test.book").is_some(), enabled);
            let assets = store.read(|tx| PartAssets::active(tx, network)).unwrap();
            assert_eq!(assets.len(), usize::from(enabled));
            assert_eq!(
                store.read(|tx| tx.scan(parts::FILES)).unwrap().len(),
                1 + usize::from(updated)
            );
            let cms = atoll_kraken::Kraken::new(store.clone(), network);
            let drafts = open_imports(&store, network).unwrap();
            assert_eq!(drafts.len(), usize::from(enabled));
            if let Some(part) = set.part("test.book") {
                assert_eq!(
                    part.lock.version.to_string(),
                    if updated { "1.1.0" } else { "1.0.0" }
                );
                let text: Value = serde_json::from_slice(&part.file("en.json").unwrap()).unwrap();
                assert_eq!(text["hello"], if updated { "Welcome" } else { "Hello" });
                assert_eq!(
                    assets["part/test.book/test/lang/en_us.json"],
                    BlobId::digest(&part.file("label.json").unwrap())
                );
                assert_eq!(drafts[0].changes.len(), if updated { 1 } else { 2 });
            }
            assert_eq!(
                cms.create("hub:chapter".parse().unwrap(), "test.chapter", 1, json!({}))
                    .is_ok(),
                enabled
            );
        }
    }
}

#[tokio::test]
async fn backup_reopens_offline_and_refuses_a_missing_part_file()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::Kraken;
    use atoll_pack::{
        compiler::Target,
        parts::{PartAssets, overlay},
    };
    use atoll_store::backup::{BackupError, BackupOptions, RecoveryKey, Repository};

    let password = OperationId::generate().to_string();
    let n = Network::provision(tempfile::tempdir()?, &password);
    let files = book();
    n.change("part.install", n.upload(&files)).await?;
    let draft = editing_import(&n.store, n.network)?;
    let frozen = n
        .change(
            "kraken.review.request",
            json!({"draft_id":draft.id,"expected":draft.edit_version}),
        )
        .await?;
    n.change(
        "kraken.release.publish",
        json!({"draft_id":draft.id,"candidate":frozen["candidate"]}),
    )
    .await?;
    let cms = Kraken::new(n.store.clone(), n.network);
    let live = cms.active_release("dev")?.unwrap();
    let hello = cms.get_by_key(&"test.book:hello".parse()?, None)?.unwrap();
    let bye = cms.get_by_key(&"test.book:bye".parse()?, None)?.unwrap();
    let mut payload = hello.payload;
    payload["text"]["translations"]["en"] = "Good morning".into();
    let local = cms.update(hello.id, hello.revision, hello.schema_version, payload)?;
    let network = n.network;
    drop(cms);
    let backups = tempfile::tempdir().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let repo = Repository::init(backups.path(), &key.recipient()).unwrap();
    let options = BackupOptions {
        dedup_key: zeroize::Zeroizing::new([7; 32]),
        max_bytes: None,
        created_at: Some(1_000),
    };
    let backup = n.store.backup(&repo, &options).unwrap();
    let hash = BlobId::digest(&files["en.json"]).to_string();
    std::fs::remove_file(n.dir.path().join("blobs").join(&hash[..2]).join(&hash[2..])).unwrap();
    assert!(matches!(
        n.store.backup(&repo, &options),
        Err(BackupError::DamagedSource(_))
    ));
    assert!(active(&n.store, n.network)?.part("test.book").is_none());
    let target = tempfile::tempdir().unwrap();
    let path = target.path().join("restored");
    repo.restore(Some(&backup.id), &key, &path).unwrap();
    drop(n);
    let restored = Network::login(target, Store::open(path)?, network, &password);
    let set = active(&restored.store, network)?;
    assert_eq!(set.generation(), 1);
    assert_eq!(
        set.part("test.book").unwrap().file("en.json").unwrap(),
        files["en.json"]
    );
    let store = &restored.store;
    let cms = Kraken::new(store.clone(), network);
    let pins = store.read(|tx| PartAssets::active(tx, network))?;
    let name = "part/test.book/test/lang/en_us.json";
    assert_eq!(pins[name], live.artifacts[&format!("file:{name}")]);
    assert_eq!(cms.active_release("dev")?, Some(live.clone()));

    // A real switch on the restored network must still know which
    // translation a person changed and which one came from the folder.
    restored
        .change("part.disable", json!({"id":"test.book"}))
        .await?;
    let retirement = editing_import(store, network)?;
    assert_eq!(retirement.changes.len(), 1);
    assert_eq!(retirement.changes.get(&bye.id), Some(&None));
    assert_eq!(cms.get(hello.id, None)?, Some(local.clone()));
    assert!(store.read(|tx| PartAssets::active(tx, network))?.is_empty());
    assert_eq!(cms.active_release("dev")?, Some(live));
    let layer = overlay(store.blobs(), Target::Java26_4_1, &pins)?;
    assert_eq!(
        layer.files["assets/test/lang/en_us.json"],
        files["label.json"]
    );
    restored
        .change("part.enable", json!({"id":"test.book"}))
        .await?;
    assert_eq!(store.read(|tx| PartAssets::active(tx, network))?, pins);
    assert_eq!(cms.get(hello.id, None)?, Some(local));
    assert_eq!(cms.get(bye.id, None)?, Some(bye));
    assert!(open_imports(store, network)?.is_empty());
    Ok(())
}

include!("../support/reviewed_world.rs");

#[tokio::test]
async fn beacon_quests_reaches_a_server_from_an_empty_network_and_retires_safely()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{
        DraftEdit, Kraken,
        builtin::{BindingCatalog, MapImport, REWARD},
        client::{Boundary, Cache, Client},
        distribution::ServerMessage,
        operations::{ListDrafts, Query},
    };
    use atoll_pack::parts::PartAssets;
    use atoll_types::AccountId;
    use std::sync::Arc;

    let n = Network::new();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let mut files = atoll_part::read_folder(&folder).unwrap();
    let id = "trail.beacon_quests";
    let cms = Kraken::new(n.store.clone(), n.network).with_binding_permissions(["cms.write"]);
    let assets = || n.store.read(|tx| PartAssets::active(tx, n.network));
    assert!(cms.schema("trail.quest", 1)?.is_none());
    n.change("part.install", n.upload(&files)).await?;
    assert!(cms.schema("trail.quest", 1)?.is_some());
    assert_eq!(assets()?.len(), 1);
    let list: ListDrafts = serde_json::from_value(json!({"environment":"dev"}))?;
    let import = |cms: &Kraken| -> Result<_, Box<dyn std::error::Error>> {
        let drafts = n.store.read(|tx| Ok(list.query(tx, cms, None)?))?;
        let drafts = serde_json::to_value(drafts.items)?;
        let draft = drafts
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "Content import" && row["status"] == "editing")
            .unwrap();
        Ok(cms.draft(serde_json::from_value(draft["draft_id"].clone())?)?)
    };
    let imported = import(&cms)?;
    assert_eq!(imported.changes.len(), 14);
    let reviewer = AccountId::generate();
    let refused = cms
        .submit_draft(imported.id, imported.edit_version)
        .unwrap_err();
    assert!(
        refused
            .message
            .contains("Part files require a release check")
    );
    assert!(cms.draft(imported.id)?.candidate.is_none());
    let cms = with_part_check(cms, n.store.clone());
    let candidate = cms.submit_draft(imported.id, imported.edit_version)?;
    cms.publish(imported.id, candidate.digest, reviewer)?;
    let key = "trail.beacon_quests:trail.accepted".parse()?;
    assert!(cms.get_by_key(&key, None)?.is_some());

    let catalog = BindingCatalog::default();
    cms.register_builtins(&catalog)?;
    let world = reviewed_world(&n.store, n.network);
    let map = cms.import_map(
        "reviewer",
        world.candidate.map,
        world.id,
        MapImport::New("test:island".parse()?),
    )?;
    let fixture: Value = serde_json::from_slice(&files["tests/lighthouse.json"])?;
    let reward = cms.create("test:reward".parse()?, REWARD, 1, fixture["reward"].clone())?;
    let place = cms.create(
        "test:place".parse()?,
        "trail.place",
        1,
        json!({"map":map.id,"marker":"beacon"}),
    )?;
    let mut payload = fixture["quest"].clone();
    payload["reward"] = json!(reward.id);
    payload["steps"][0]["map"] = json!(map.id);
    payload["steps"][1]["map"] = json!(map.id);
    payload["steps"][1]["place"] = json!(place.id);
    payload["steps"].as_array_mut().unwrap().reverse();
    let quest = cms.create("test:trip".parse()?, "trail.quest", 1, payload)?;
    let publish = |edits: &[DraftEdit]| {
        let draft = cms.create_draft("dev", "Beacon", reviewer)?;
        let draft = cms.save_draft(draft.id, draft.edit_version, edits)?;
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, candidate.digest, reviewer)
    };
    let live = publish(&[DraftEdit::Pin(quest.reference())])?;
    let config = n
        .store
        .blobs()
        .put(b"[server]\n[content]\ntypes = ['trail.quest']")?;
    let requests = atoll_control::ContentRequests::load(&n.store, config)?;
    let compiler = requests.compiler()?;
    let grant = requests.grant(&compiler, "one", &live);
    let hello = grant.hello();
    let snapshot = grant.pinned(&cms, &hello, live.release)?;
    let mut server = Client::open(
        Cache::open(n.dir.path().join("server"))?,
        hello,
        snapshot.cursor.projection,
        Arc::new(compiler),
    )
    .await?;
    server.receive(ServerMessage::Snapshot(snapshot)).await?;
    server.activate(live.generation, 1, Boundary::NextMatch, &Default::default())?;
    let view = server.view().unwrap();
    let pins = view.pin(quest.reference(), "trail.quest")?;
    assert_eq!(pins.target(quest.id, "/steps/0/place"), Some(&place));
    assert_eq!(pins.target(place.id, "/map"), Some(&map));

    version(&mut files, "1.1.0");
    let mut definition: Value = serde_json::from_slice(&files["types/quest.json"])?;
    definition["version"] = json!(2);
    definition["migrations"] = json!({"1":"trail.add_region"});
    definition["json_schema"]["properties"]["region"] = json!({"type":"string"});
    definition["json_schema"]["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("region"));
    files.insert("types/quest.json".into(), serde_json::to_vec(&definition)?);
    let update = json!({"id":id,"upload":n.upload(&files)["upload"]});
    n.change("part.update", update).await?;
    assert!(cms.schema("trail.quest", 2)?.is_some());
    let pending = n
        .change(
            "kraken.draft.create",
            json!({"environment":"dev","name":"Check upgrade"}),
        )
        .await?;
    // The operation opened a managed draft. Keep its ownership and audit
    // intact while staging the old quest for the migration check.
    n.change(
        "kraken.draft.patch",
        json!({"draft_id":pending["draft_id"],"expected":0,"id":quest.id,
            "edits":[{"path":"","value":quest.payload}]}),
    )
    .await?;
    let draft = cms.draft(serde_json::from_value(pending["draft_id"].clone())?)?;
    let error = cms.submit_draft(draft.id, draft.edit_version).unwrap_err();
    assert_eq!(error.details["migration"], "trail.add_region");
    // This unsuccessful submission still owns a pin until its author closes it.
    n.change(
        "kraken.draft.discard",
        json!({"draft_id":draft.id,"expected":draft.edit_version}),
    )
    .await?;
    assert_eq!(cms.active_release("dev")?, Some(live));
    let target = json!({"id":id});
    n.change("part.disable", target.clone()).await?;
    let retirement = import(&cms)?;
    assert!(assets()?.is_empty());
    assert_eq!(cms.get(quest.id, None)?.as_ref(), Some(&quest));
    let remove = json!({"id":id,"data":"keep"});
    assert!(n.change("part.remove", remove.clone()).await.is_err());
    n.change("part.enable", target).await?;
    assert_eq!(assets()?.len(), 1);
    assert_eq!(
        cms.draft(retirement.id)?.status,
        atoll_kraken::DraftStatus::Discarded
    );
    // Only an explicit editorial decision can retire the author's work.
    publish(&[DraftEdit::Remove(quest.id), DraftEdit::Remove(place.id)])?;
    cms.delete(quest.id, quest.revision)?;
    cms.delete(place.id, place.revision)?;
    n.change("part.remove", remove).await?;
    assert!(active(&n.store, n.network)?.part(id).is_none());
    assert!(assets()?.is_empty());
    let retirement = import(&cms)?;
    let proposal = cms.submit_draft(retirement.id, retirement.edit_version)?;
    cms.publish(retirement.id, proposal.digest, reviewer)?;
    assert!(cms.get_by_key(&key, None)?.is_none());
    assert_eq!(cms.get(quest.id, Some(quest.revision))?, Some(quest));
    assert_eq!(cms.get(reward.id, None)?, Some(reward));
    Ok(())
}

#[test]
fn a_network_export_without_parts_retains_its_independent_types()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{Kraken, Schema};
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    cms.register_schema(Schema::new("demo.rule", 1, json!({"type":"object"})))?;
    let rule = cms.create("hub:one".parse()?, "demo.rule", 1, json!({}))?;
    let original = cms.export_history()?;
    let data = serde_json::to_value(&original)?;
    assert!(data["records"].get("parts").is_none());
    let dir = tempfile::tempdir()?;
    let restored = Kraken::new(Store::open(dir.path())?, n.network);
    restored.import_history(&serde_json::from_value(data)?)?;
    assert_eq!(restored.export_history()?.digest, original.digest);
    restored.update(rule.id, rule.revision, 1, json!({"enabled":true}))?;
    Ok(())
}

#[tokio::test]
async fn editorial_restore_keeps_absent_providers_read_only_and_named()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{
        Kraken,
        operations::{GetEntry, ListDrafts, Query},
    };
    use atoll_types::AccountId;
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    n.change("part.install", n.upload(&rules())).await?;
    n.change("part.install", n.upload(&words("first", "")))
        .await?;
    let list: ListDrafts = serde_json::from_value(json!({"environment":"dev"}))?;
    let drafts = n.store.read(|tx| Ok(list.query(tx, &cms, None)?.items))?;
    let id = serde_json::from_value(serde_json::to_value(drafts)?[0]["draft_id"].clone())?;
    let proposal = cms.submit_draft(id, cms.draft(id)?.edit_version)?;
    cms.publish(id, proposal.digest, AccountId::generate())?;
    let text = cms.get_by_key(&"test.first:hello".parse()?, None)?.unwrap();
    let rule = cms.create("hub:one".parse()?, "demo.rule", 1, json!({}))?;
    n.change("part.disable", json!({"id":"demo.rules"})).await?;
    let original = cms.export_history()?;
    let bytes = serde_json::to_vec(&original)?;
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let restored = Kraken::new(store.clone(), n.network);
    restored.import_history(&serde_json::from_slice(&bytes)?)?;
    assert_eq!(restored.export_history()?.digest, original.digest);
    for (row, origin) in [(rule, "demo.rules"), (text, "test.first")] {
        let read: GetEntry = serde_json::from_value(json!({"id":row.id}))?;
        let view = store.read(|tx| Ok(read.query(tx, &restored, None)?))?;
        assert_eq!(serde_json::to_value(view)?["missing_part"], origin);
        assert!(
            restored
                .delete(row.id, row.revision)
                .unwrap_err()
                .message
                .contains(origin)
        );
        assert!(
            restored
                .update(row.id, row.revision, row.schema_version, row.payload)
                .is_err()
        );
    }
    assert!(
        restored
            .create("hub:two".parse()?, "demo.rule", 1, json!({}))
            .is_err()
    );
    Ok(())
}

include!("../support/part_check.rs");

fn labels() -> Files {
    BTreeMap::from([
        (
            "part.toml".into(),
            br#"
format = 1
id = "test.labels"
version = "1.0.0"
host = "^1"
provide = [{kind="pack",id="test.caption",file="label.json",target="test/lang/en_us.json"}]
"#
            .to_vec(),
        ),
        (
            "label.json".into(),
            br#"{"test.caption":"Welcome"}"#.to_vec(),
        ),
    ])
}

fn editing_import(
    store: &Store,
    network: NetworkId,
) -> Result<atoll_kraken::Draft, Box<dyn std::error::Error>> {
    let mut imports = open_imports(store, network)?;
    assert_eq!(imports.len(), 1);
    Ok(imports.remove(0))
}

fn open_imports(
    store: &Store,
    network: NetworkId,
) -> Result<Vec<atoll_kraken::Draft>, Box<dyn std::error::Error>> {
    use atoll_kraken::{
        Kraken,
        operations::{ListDrafts, Query},
    };
    let cms = Kraken::new(store.clone(), network);
    let list: ListDrafts = serde_json::from_value(json!({"environment":"dev"}))?;
    let drafts = store.read(|tx| Ok(list.query(tx, &cms, None)?.items))?;
    let drafts = serde_json::to_value(drafts)?;
    let editing = drafts
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["name"] == "Content import" && row["status"] == "editing");
    editing
        .map(|row| Ok(cms.draft(serde_json::from_value(row["draft_id"].clone())?)?))
        .collect()
}

#[tokio::test]
async fn a_joint_switch_cannot_swap_pack_paths_without_a_first_publishable_draft()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = with_part_check(
        atoll_kraken::Kraken::new(n.store.clone(), n.network),
        n.store.clone(),
    );
    let folder = |consumer: bool, locale: &str, release: &str| {
        let mut files = labels();
        let mut header = std::str::from_utf8(&files["part.toml"])
            .unwrap()
            .replace("en_us", locale);
        if consumer {
            header = header
                .replace("test.labels", "test.signs")
                .replace("test.caption", "test.sign");
            header.push_str(r#"require = [{id="test.labels",version="^1"}]"#);
        }
        files.insert("part.toml".into(), header.into_bytes());
        version(&mut files, release);
        files
    };
    for files in [
        folder(false, "en_us", "1.0.0"),
        folder(true, "fr_fr", "1.0.0"),
    ] {
        n.change("part.install", n.upload(&files)).await?;
        let draft = editing_import(&n.store, n.network)?;
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, candidate.digest, draft.author)?;
    }
    let update = |locale: &str| {
        json!({"id":"test.labels",
        "upload":n.upload(&folder(false, "fr_fr", "1.1.0"))["upload"],
        "together":[n.upload(&folder(true, locale, "1.1.0"))["upload"]]})
    };
    let error = n.refused_plan("part.update", update("en_us")).await;
    assert!(
        error.message.contains("test.labels") && error.message.contains("test.signs"),
        "{error}"
    );
    assert_eq!(n.generation(), 2);
    assert!(open_imports(&n.store, n.network)?.is_empty());
    // Moving the consumer to a free path first is possible.
    n.change("part.update", update("de_de")).await?;
    assert_eq!(n.generation(), 3);
    Ok(())
}

#[tokio::test]
async fn a_joint_pack_update_keeps_the_other_parts_translation_review()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::{DraftStatus, Kraken};
    use atoll_pack::parts::PartAssets;

    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    let mut base = words("base", "");
    let installed = n.change("part.install", n.upload(&base)).await?;
    let draft = cms.draft(serde_json::from_value(installed["draft_id"].clone())?)?;
    cms.submit_draft(draft.id, draft.edit_version)?;
    let reviewed = cms.draft(draft.id)?;
    let mut files = labels();
    files
        .get_mut("part.toml")
        .unwrap()
        .extend_from_slice(br#"require = [{id="test.base",version="^1"}]"#);
    let installed = n.change("part.install", n.upload(&files)).await?;
    let prior = serde_json::from_value(installed["draft_id"].clone())?;
    version(&mut base, "1.1.0");
    version(&mut files, "1.1.0");
    files.insert(
        "label.json".into(),
        br#"{"test.caption":"Updated"}"#.to_vec(),
    );
    let input = json!({"id":"test.base","upload":n.upload(&base)["upload"],
        "together":[n.upload(&files)["upload"]]});
    let plan = n.plan("part.update", &input).await;
    assert!(
        !plan.impact.changes["affected"]
            .to_string()
            .contains(&draft.id.to_string())
    );
    let (ctx, call) = n.approve(&plan, input);
    let receipt = n.registry.dispatch(&ctx, "part.update", call).await?;
    assert_eq!(cms.draft(draft.id)?, reviewed);
    assert_eq!(cms.draft(prior)?.status, DraftStatus::Discarded);
    let pending = editing_import(&n.store, n.network)?;
    assert!(pending.changes.is_empty());
    let publication = receipt["publication"].as_str().unwrap();
    for id in [pending.id, reviewed.id] {
        assert!(publication.contains(&id.to_string()), "{publication}");
    }
    let live = n.store.read(|tx| PartAssets::active(tx, n.network))?;
    assert_eq!(
        live["part/test.labels/test/lang/en_us.json"],
        BlobId::digest(&files["label.json"])
    );
    Ok(())
}

#[tokio::test]
async fn a_pack_review_never_publishes_another_operators_pending_or_discarded_files()
-> Result<(), Box<dyn std::error::Error>> {
    let password = OperationId::generate().to_string();
    let mut n = Network::provision(tempfile::tempdir()?, &password);
    let operator = n.second_operator(&password).await?;
    let first = n.change("part.install", n.upload(&labels())).await?;
    let owner = std::mem::replace(&mut n.ctx, operator);
    let mut other = labels();
    let header = String::from_utf8(other.remove("part.toml").unwrap())?
        .replace("test.labels", "test.signs")
        .replace("test.caption", "test.sign")
        .replace("en_us.json", "fr_fr.json");
    other.insert("part.toml".into(), header.into_bytes());
    other.insert("label.json".into(), br#"{"test.sign":"Bonjour"}"#.to_vec());
    let second = n.change("part.install", n.upload(&other)).await?;
    let operator = std::mem::replace(&mut n.ctx, owner);
    let input = json!({"draft_id":first["draft_id"],"expected":0});
    let review = "kraken.review.request";
    let plan = n.plan(review, &input).await;
    let files = json!(["Add test.labels/test/lang/en_us.json"]);
    assert_eq!(plan.impact.changes["proposal"]["pack_files"], files);
    let owner = std::mem::replace(&mut n.ctx, operator);
    n.change(
        "kraken.draft.discard",
        json!({"draft_id":second["draft_id"],"expected":0}),
    )
    .await?;
    n.ctx = owner;
    let (ctx, call) = n.approve(&plan, input);
    let reviewed = n.registry.dispatch(&ctx, review, call).await?;
    n.change(
        "kraken.release.publish",
        json!({"draft_id":first["draft_id"],"candidate":reviewed["candidate"]}),
    )
    .await?;
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    let live = cms.active_release("dev")?.unwrap();
    assert!(
        live.artifacts
            .contains_key("file:part/test.labels/test/lang/en_us.json")
    );
    assert!(!live.artifacts.keys().any(|key| key.contains("test.signs")));
    // Ordinary editorial work must inherit only what was published.
    let third = n
        .change("part.install", n.upload(&words("greeting", "")))
        .await?;
    let draft = cms.draft(serde_json::from_value(third["draft_id"].clone())?)?;
    let plan = n
        .plan(
            review,
            &json!({"draft_id":draft.id,"expected":draft.edit_version}),
        )
        .await;
    assert!(plan.impact.changes["proposal"]["pack_files"].is_null());
    Ok(())
}

#[tokio::test]
async fn restoring_the_only_changed_text_does_not_restore_the_old_part_pack()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = with_part_check(
        atoll_kraken::Kraken::new(n.store.clone(), n.network),
        n.store.clone(),
    );
    let publish = |draft: atoll_kraken::Draft| {
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, candidate.digest, draft.author)
    };
    let mut files = book();
    n.change("part.install", n.upload(&files)).await?;
    let first = publish(editing_import(&n.store, n.network)?)?;
    let hello = cms.get_by_key(&"test.book:hello".parse()?, None)?.unwrap();
    version(&mut files, "1.1.0");
    files.insert(
        "en.json".into(),
        br#"{"hello":"Welcome","bye":"Bye"}"#.to_vec(),
    );
    files.insert(
        "label.json".into(),
        br#"{"test.caption":"Updated"}"#.to_vec(),
    );
    n.change(
        "part.update",
        json!({"id":"test.book","upload":n.upload(&files)["upload"]}),
    )
    .await?;
    let second = publish(editing_import(&n.store, n.network)?)?;
    assert_ne!(first.artifacts, second.artifacts);
    let restored = publish(cms.restore_entries(
        first.release,
        &[hello.id].into(),
        atoll_types::AccountId::generate(),
    )?)?;
    assert_eq!(restored.content, first.content);
    assert_eq!(restored.artifacts, second.artifacts);
    Ok(())
}

#[tokio::test]
async fn reenable_after_rollback_replaces_only_the_retired_message_pin()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    let publish = |draft: atoll_kraken::Draft| {
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, candidate.digest, draft.author)
    };
    n.change("part.install", n.upload(&words("base", "")))
        .await?;
    let first = publish(editing_import(&n.store, n.network)?)?;
    let key = "test.base:hello".parse()?;
    let old = cms.get_by_key(&key, None)?.unwrap();
    let target = json!({"id":"test.base"});
    n.change("part.disable", target.clone()).await?;
    assert!(
        publish(editing_import(&n.store, n.network)?)?
            .content
            .is_empty()
    );
    let restored = publish(cms.rollback(first.release, atoll_types::AccountId::generate())?)?;
    assert_eq!(restored.content, first.content);
    n.change("part.enable", target).await?;
    let pending = editing_import(&n.store, n.network)?;
    assert_eq!(pending.changes.get(&old.id), Some(&None));
    let live = publish(pending)?;
    let new = cms.get_by_key(&key, None)?.unwrap();
    assert_ne!(old.id, new.id);
    assert_eq!(old.payload, new.payload);
    assert_eq!(live.content.len(), 1);
    assert!(live.content.contains_key(&new.id));
    assert!(cms.get(old.id, None)?.unwrap().tombstone);
    Ok(())
}

#[tokio::test]
async fn uninstall_reproposes_a_discarded_pack_removal() -> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = with_part_check(
        atoll_kraken::Kraken::new(n.store.clone(), n.network),
        n.store.clone(),
    );
    let publish = |draft: atoll_kraken::Draft| {
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, candidate.digest, draft.author)
    };
    n.change("part.install", n.upload(&labels())).await?;
    let live = publish(editing_import(&n.store, n.network)?)?;
    assert!(!live.artifacts.is_empty());
    n.change("part.disable", json!({"id":"test.labels"}))
        .await?;
    let pending = editing_import(&n.store, n.network)?;
    n.change(
        "kraken.draft.discard",
        json!({"draft_id":pending.id,"expected":pending.edit_version}),
    )
    .await?;
    let removed = n
        .change("part.remove", json!({"id":"test.labels","data":"keep"}))
        .await?;
    let retry = editing_import(&n.store, n.network)?;
    assert_eq!(removed["draft_id"], json!(retry.id));
    assert_ne!(retry.id, pending.id);
    assert_eq!(cms.active_release("dev")?, Some(live));
    assert!(publish(retry)?.artifacts.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_new_submission_inherits_the_released_pack_until_removal_is_published()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    n.change("part.install", n.upload(&labels())).await?;
    let first = editing_import(&n.store, n.network)?;
    let publish = async |draft: &atoll_kraken::Draft| -> Result<(), ApiError> {
        let review = n
            .change(
                "kraken.review.request",
                json!({"draft_id":draft.id,"expected":draft.edit_version}),
            )
            .await?;
        n.change(
            "kraken.release.publish",
            json!({"draft_id":draft.id,"candidate":review["candidate"]}),
        )
        .await?;
        Ok(())
    };
    publish(&first).await?;
    let original = cms.active_release("dev")?.unwrap();
    assert!(!original.artifacts.is_empty());
    n.change("part.disable", json!({"id":"test.labels"}))
        .await?;
    let removal = editing_import(&n.store, n.network)?;
    let note = n
        .change("part.install", n.upload(&words("note", "")))
        .await?;
    let draft = cms.draft(serde_json::from_value(note["draft_id"].clone())?)?;
    publish(&draft).await?;
    assert_eq!(
        cms.active_release("dev")?.unwrap().artifacts,
        original.artifacts
    );
    publish(&removal).await?;
    let final_release = cms.active_release("dev")?.unwrap();
    assert!(final_release.artifacts.is_empty());
    assert_eq!(final_release.content.len(), 1);
    Ok(())
}

#[tokio::test]
async fn pack_only_reviews_name_every_change_and_refuse_an_empty_release()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::Kraken;
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    let mut files = labels();
    let path = "test.labels/test/lang/en_us.json";
    let name = "kraken.review.request";
    for action in ["Add", "Replace", "Remove"] {
        match action {
            "Add" => {
                n.change("part.install", n.upload(&files)).await?;
            }
            "Replace" => {
                version(&mut files, "1.1.0");
                files.insert("label.json".into(), br#"{"test.caption":"Hello"}"#.to_vec());
                n.change(
                    "part.update",
                    json!({"id":"test.labels","upload":n.upload(&files)["upload"]}),
                )
                .await?;
            }
            _ => {
                n.change("part.disable", json!({"id":"test.labels"}))
                    .await?;
            }
        }
        let draft = editing_import(&n.store, n.network)?;
        assert!(draft.changes.is_empty());
        let input = json!({"draft_id":draft.id,"expected":draft.edit_version});
        let plan = n.plan(name, &input).await;
        assert_eq!(
            plan.impact.changes["proposal"]["pack_files"],
            json!([format!("{action} {path}")])
        );
        let (ctx, call) = n.approve(&plan, input);
        let reviewed = n.registry.dispatch(&ctx, name, call).await?;
        n.change(
            "kraken.release.publish",
            json!({"draft_id":draft.id,"candidate":reviewed["candidate"]}),
        )
        .await?;
        let live = cms.active_release("dev")?.unwrap();
        assert!(live.content.is_empty());
        assert_eq!(
            live.artifacts.get(&format!("file:part/{path}")).copied(),
            (action != "Remove").then(|| BlobId::digest(&files["label.json"]))
        );
    }
    let empty = n
        .change(
            "kraken.draft.create",
            json!({"environment":"dev","name":"Empty"}),
        )
        .await?;
    let reason = n
        .refused_plan(name, json!({"draft_id":empty["draft_id"],"expected":0}))
        .await;
    assert!(reason.message.contains("add a draft change"), "{reason:?}");
    Ok(())
}

#[tokio::test]
async fn a_new_message_cannot_take_a_retirement_key_during_planning()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let cms = atoll_kraken::Kraken::new(n.store.clone(), n.network);
    let mut files = words("base", "");
    n.change("part.install", n.upload(&files)).await?;
    let draft = editing_import(&n.store, n.network)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    cms.publish(draft.id, candidate.digest, draft.author)?;
    let hello = cms.get_by_key(&"test.base:hello".parse()?, None)?.unwrap();
    let key = format!("retired/{}", hello.id.to_string().to_ascii_lowercase());
    version(&mut files, "1.1.0");
    files.insert(
        "en.json".into(),
        serde_json::to_vec(&json!({(key.clone()):"Another"}))?,
    );
    let problem = n
        .refused_plan(
            "part.update",
            json!({"id":"test.base","upload":n.upload(&files)["upload"]}),
        )
        .await;
    assert_eq!(problem.code, ErrorCode::Conflict);
    assert!(problem.message.contains(&key), "{problem:?}");
    assert_eq!(n.generation(), 1);
    assert_eq!(cms.get(hello.id, None)?, Some(hello));
    Ok(())
}

#[tokio::test]
async fn planning_checks_translations_pack_bytes_and_saved_schema_versions()
-> Result<(), Box<dyn std::error::Error>> {
    let n = Network::new();
    let mut bad = words("languages", "");
    let header = String::from_utf8(bad.remove("part.toml").unwrap())?.replace(
        "file=\"en.json\"}]",
        "file=\"en.json\"}, {id=\"test.german\",kind=\"texts\",file=\"de.json\"}]",
    );
    bad.insert("part.toml".into(), header.into_bytes());
    bad.insert("en.json".into(), br#"{"hello":"Hello <name>"}"#.to_vec());
    bad.insert(
        "de.json".into(),
        br#"{"hello":"Hallo <name:int>"}"#.to_vec(),
    );
    let error = n.refused_plan("part.install", n.upload(&bad)).await;
    assert!(error.message.contains("hello"), "{error:?}");
    let mut corrupt = labels();
    corrupt.insert("label.json".into(), b"{".to_vec());
    let error = n.refused_plan("part.install", n.upload(&corrupt)).await;
    assert!(error.message.contains("test.labels"), "{error:?}");
    let mut files = rules();
    n.change("part.install", n.upload(&files)).await?;
    version(&mut files, "1.1.0");
    files.insert(
        "rule.json".into(),
        br#"{"version":1,"json_schema":{"type":"object","properties":{"label":{"type":"string"}}}}"#.to_vec(),
    );
    for enabled in [true, false] {
        if !enabled {
            n.change("part.disable", json!({"id":"demo.rules"})).await?;
        }
        let error = n
            .refused_plan(
                "part.update",
                json!({"id":"demo.rules","upload":n.upload(&files)["upload"]}),
            )
            .await;
        assert!(
            error.message.contains("demo.rule") && error.message.contains("version 1"),
            "{error:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_intervening_translation_edit_blocks_apply_and_the_next_plan()
-> Result<(), Box<dyn std::error::Error>> {
    use atoll_kraken::Kraken;
    let n = Network::new();
    let cms = Kraken::new(n.store.clone(), n.network);
    let mut files = words("first", "");
    n.change("part.install", n.upload(&files)).await?;
    let draft = editing_import(&n.store, n.network)?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    cms.publish(draft.id, candidate.digest, draft.author)?;
    version(&mut files, "1.1.0");
    files.insert("en.json".into(), br#"{"hello":"Welcome"}"#.to_vec());
    let input = json!({"id":"test.first","upload":n.upload(&files)["upload"]});
    let plan = n.plan("part.update", &input).await;
    let row = cms.get_by_key(&"test.first:hello".parse()?, None)?.unwrap();
    let mut local = row.payload;
    local["text"]["translations"]["en"] = "Good morning".into();
    let saved = cms.update(row.id, row.revision, row.schema_version, local)?;
    let (ctx, call) = n.approve(&plan, input.clone());
    assert!(
        n.registry
            .dispatch(&ctx, "part.update", call)
            .await
            .is_err()
    );
    let problem = n.refused_plan("part.update", input).await;
    assert!(problem.message.contains("test.first:hello"), "{problem:?}");
    assert_eq!(cms.get(row.id, None)?, Some(saved));
    assert_eq!(
        active(&n.store, n.network)?
            .part("test.first")
            .unwrap()
            .lock
            .version
            .to_string(),
        "1.0.0"
    );
    Ok(())
}
