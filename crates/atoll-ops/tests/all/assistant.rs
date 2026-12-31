//! Tern through the operation registry, against a deterministic fake
//! OpenAI-compatible provider on a local HTTP endpoint.
#![cfg(test)]

use std::sync::{Arc, Mutex};

use atoll_ai::fake::{FakeProvider, Reply};
use atoll_kraken::{Kraken, builtin};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Principal, PrincipalKind, Registry,
    WriteServices,
    assistant::{AssistantHost, SURFACE},
    audit::AuditRow,
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{AccountId, ApiError, ErrorCode, NetworkId, OperationId, PlanId, TokenId};
use serde_json::{Value, json};

const MARKER: &str = "sk-SYNTHETIC-MARKER-7f3a";
const ALL: [&str; 7] = [
    "assistant.use",
    "assistant.manage",
    // Only an installation-wide owner holds it; the fake runs on loopback.
    "assistant.private",
    "content.read",
    "cms.write",
    "cms.review",
    "plans.read",
];

struct Allow;

impl Authority for Allow {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<String>>>);

impl AuditSink for Recorder {
    fn record(&self, _: &mut WriteTx, event: &AuditEvent<'_>) -> Result<(), ApiError> {
        self.0
            .lock()
            .unwrap()
            .push(serde_json::to_string(event).unwrap());
        Ok(())
    }
    fn access(&self, _: &mut WriteTx, row: AuditRow) -> Result<(), ApiError> {
        self.0
            .lock()
            .unwrap()
            .push(serde_json::to_string(&row).unwrap());
        Ok(())
    }
}

struct Fixture {
    ops: Arc<Registry>,
    store: Store,
    network: NetworkId,
    cms: Kraken,
    audit: Recorder,
    model_hash: Value,
    icon: Value,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_builtins(&builtin::BindingCatalog::default())
            .unwrap();
        let hash = store
            .blobs()
            .put(br#"{"parent":"minecraft:item/iron_sword"}"#)
            .unwrap();
        let model_hash = json!(hash);
        let icon = cms
            .create(
                "demo:icon".parse().unwrap(),
                builtin::ITEM,
                atoll_content::SCHEMA_VERSION,
                json!({"material":"minecraft:paper","display_name":[{"text":"Icon"}],
                    "model":{"path":"demo:icon.json","hash":model_hash}}),
            )
            .unwrap();
        Self {
            ops: Arc::new(Registry::standard().unwrap()),
            store,
            network,
            cms,
            audit: Recorder::default(),
            model_hash,
            icon: json!(icon.id),
            _dir: dir,
        }
    }

    /// A network without any content schema.
    fn bare() -> Self {
        let mut f = Self::new();
        f.network = NetworkId::generate();
        f.cms = Kraken::new(f.store.clone(), f.network);
        f
    }

    fn user(&self, grants: &[&'static str]) -> User<'_> {
        let mut principal = Principal::new(AccountId::generate().to_string(), grants.to_vec())
            .authenticated(PrincipalKind::Staff, TokenId::generate(), Allow);
        principal.scope = format!("network:{}", self.network);
        User {
            ops: &self.ops,
            ctx: Context::new(principal)
                .with_service(WriteServices::new(self.store.clone(), self.audit.clone()))
                .with_service(AssistantHost::new(self.ops.clone())),
        }
    }

    fn audit_text(&self) -> String {
        self.audit.0.lock().unwrap().join("\n")
    }

    fn item(&self) -> Value {
        // No model: Tern drafts items that keep the look of their material.
        json!({"material":"minecraft:iron_sword","display_name":[{"text":"Ember blade"}],
            "lore":[[{"text":"Warm to the touch"}]]})
    }

    fn mob(&self) -> Value {
        let key = "demo:wolf_rig".parse().unwrap();
        let model = json!({"model":{"path":"demo:wolf.bbmodel","hash":"a".repeat(64)}});
        let rig = self.cms.create(key, builtin::RIG, 1, model).unwrap();
        json!({"model":rig.id,
            "stats":{"max_health":20.0,"movement_speed":0.25,"attack_damage":3.0},
            "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.8,0.4]}],
            "goals":[{"kind":"wander","radius":8.0},{"kind":"melee","reach":2.0,"cooldown_ticks":20}]})
    }

    fn menu(&self) -> Value {
        json!({"locales":{"network_default":"en","required":["en"]},
            "pages":[{"title":{"translations":{"en":"Shop"},"packaged":"Shop"},"rows":1,
                "slots":[{"index":4,"item":self.icon,
                    "label":{"translations":{"en":"Ember blade"},"packaged":"Ember blade"}}]}]})
    }
}

/// A Blockbench project with one bone, `arm`, and one clip, `wave`.
fn wolf() -> Vec<u8> {
    serde_json::to_vec(&json!({
        "meta":{"format_version":"5.0"}, "resolution":{"width":16,"height":16},
        "textures":[{"name":"skin.png","source":concat!(
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwC",
            "AAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
        )}],
        "outliner":[{"uuid":"arm","name":"arm","children":["cube"]}],
        "elements":[{"uuid":"cube","from":[0,0,0],"to":[2,8,2],
                     "faces":{"north":{"texture":0,"uv":[0,0,16,16]}}}],
        "animations":[{"name":"wave","length":1,"loop":"loop","animators":{"arm":{"keyframes":[
            {"time":0,"channel":"rotation","data_points":[{"x":0,"y":0,"z":0}]},
            {"time":1,"channel":"rotation","data_points":[{"x":0,"y":0,"z":45}]}
        ]}}}]
    }))
    .unwrap()
}

struct User<'a> {
    ops: &'a Registry,
    ctx: Context,
}

impl User<'_> {
    /// Every call of these tests goes through here. A process compiles one
    /// pack at a time and refuses the next, and the other tests of this program
    /// are threads of the same process. A refused call has changed nothing, so
    /// it is repeated. A test about the refusal calls the registry itself.
    async fn dispatch(&self, ctx: &Context, name: &str, call: Call) -> Result<Value, ApiError> {
        let end = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
        loop {
            let result = self.ops.dispatch(ctx, name, call.clone()).await;
            match &result {
                Err(error)
                    if error.code == ErrorCode::RateLimited
                        && error.message.starts_with("Another pack is compiling")
                        && tokio::time::Instant::now() < end => {}
                _ => return result,
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    async fn call(&self, name: &str, mode: Mode, input: Value) -> Result<Value, ApiError> {
        let call = Call {
            input,
            mode,
            plan_id: None,
        };
        self.dispatch(&self.ctx.fresh(), name, call).await
    }

    async fn change(&self, name: &str, input: Value) -> Result<Value, ApiError> {
        let plan = self.call(name, Mode::Plan, input.clone()).await?;
        let call = Call {
            input,
            mode: Mode::Apply,
            plan_id: Some(serde_json::from_value(plan["plan_id"].clone()).unwrap()),
        };
        self.dispatch(&self.ctx.fresh(), name, call).await
    }

    /// Apply a plan Tern returned, as the signed-in user, with its token.
    async fn approve(&self, planned: &Value, token: Option<&str>) -> Result<Value, ApiError> {
        let plan_id: PlanId = serde_json::from_value(planned["plan"]["plan_id"].clone()).unwrap();
        let call = Call {
            input: planned["input"].clone(),
            mode: Mode::Apply,
            plan_id: Some(plan_id),
        };
        // Like Studio's client: the plan ID is the retry key of its apply.
        let mut ctx = self.ctx.fresh();
        ctx.request_id = OperationId::from_ulid(plan_id.into_ulid());
        if let Some(token) = token {
            ctx = ctx.with_approval_token(token);
        }
        self.dispatch(&ctx, planned["operation"].as_str().unwrap(), call)
            .await
    }

    async fn configure(&self, input: Value) {
        self.change("assistant.configure", input).await.unwrap();
    }

    async fn turn(&self, input: Value) -> Result<Value, ApiError> {
        self.call("assistant.turn", Mode::DryRun, input).await
    }
}

fn local(fake: &FakeProvider) -> Value {
    json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"fake-local"}})
}

fn answer(key: &str, payload: Value) -> Reply {
    Reply::Answer(
        json!({"key":key,"name":"Proposal","payload":payload,
            "assumptions":["Assumed an iron base"],"questions":["Which biome?"]})
        .to_string(),
    )
}

fn token(planned: &Value) -> String {
    planned["plan"]["approval_token"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Brief to plan, apply, stage and apply again, all through operations.
async fn draft_through_operations(
    kind: &str,
    schema: &str,
    key: &str,
    payload: impl Fn(&Fixture) -> Value,
) {
    let f = Fixture::new();
    let fake = FakeProvider::start([answer(key, payload(&f))])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let turn = user
        .turn(json!({"mode":"draft","kind":kind,"environment":"dev",
            "prompt":format!("A {kind} for the ember quest")}))
        .await
        .unwrap();
    assert_eq!(turn["draft"]["kind"], kind);
    assert_eq!(turn["draft"]["key"], key);
    assert_eq!(turn["steps"].as_array().unwrap().len(), 1);
    let planned = &turn["planned"];
    assert_eq!(planned["operation"], "kraken.draft.create");
    assert!(planned["plan"]["approval_token"].is_string());
    let opened = user.approve(planned, Some(&token(planned))).await.unwrap();
    let staged = user
        .call(
            "assistant.stage",
            Mode::DryRun,
            json!({"draft":turn["draft"],"draft_id":opened["draft_id"],
                "expected":opened["edit_version"]}),
        )
        .await
        .unwrap();
    assert_eq!(staged["operation"], "kraken.draft.add");
    assert_eq!(staged["input"]["schema"], schema);
    let added = user.approve(&staged, Some(&token(&staged))).await.unwrap();
    let entry = added["entry_id"].clone();
    assert!(entry.is_string(), "{added}");
    // Staged for review, never released.
    let live = f
        .cms
        .get(serde_json::from_value(entry).unwrap(), None)
        .unwrap();
    assert!(live.is_none());
    let draft = user
        .call(
            "kraken.draft.get",
            Mode::DryRun,
            json!({"draft_id":opened["draft_id"]}),
        )
        .await
        .unwrap()
        .to_string();
    assert!(draft.contains("Assumed an iron base"), "{draft}");
    assert!(draft.contains("Which biome?"));
    // Every plan Tern issued is audited on the assistant surface.
    let audit = f.audit_text();
    assert!(
        audit.contains(&format!("\"surface\":\"{SURFACE}\"")),
        "{audit}"
    );
}

#[tokio::test]
async fn a_prompt_produces_an_item_draft_through_operations() {
    draft_through_operations("item", builtin::ITEM, "demo:ember_blade", Fixture::item).await;
}

#[tokio::test]
async fn a_prompt_produces_a_mob_draft_through_operations() {
    draft_through_operations("mob", builtin::MOB, "demo:ash_wolf", Fixture::mob).await;
}

#[tokio::test]
async fn a_mob_without_a_rigged_model_never_reaches_the_model() {
    let f = Fixture::new();
    let draft = json!({"mode":"draft","kind":"mob","environment":"dev","prompt":"An ash wolf"});
    {
        let fake = FakeProvider::start([]).await.unwrap();
        let user = f.user(&ALL);
        user.configure(local(&fake)).await;
        let refused = user.turn(draft.clone()).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::Unavailable, "{refused:?}");
        assert!(refused.message.contains("rigged model entry"));
        assert_eq!(refused.details["missing"], "atoll.rig");
        assert!(fake.requests().is_empty());
        let status = user
            .call("assistant.status", Mode::DryRun, json!({}))
            .await
            .unwrap();
        assert_eq!(status["usage"]["tokens_used"], 0);
    }
    // With a rig, an answer that names another one is repaired, not staged.
    let mob = f.mob();
    let mut invented = mob.clone();
    invented["model"] = f.icon.clone();
    let fake = FakeProvider::start([answer("demo:wolf", invented), answer("demo:wolf", mob)])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let turn = user.turn(draft).await.unwrap();
    assert_eq!(turn["steps"].as_array().unwrap().len(), 2);
    assert!(
        fake.requests()[1]
            .body
            .to_string()
            .contains("/payload/model")
    );
}

/// Send a draft through review and release it, as a reviewer would.
async fn release(user: &User<'_>, draft: &Value) {
    let current = user
        .call("kraken.draft.get", Mode::DryRun, json!({"draft_id":draft}))
        .await
        .unwrap();
    let request = user
        .change(
            "kraken.review.request",
            json!({"draft_id":draft,"expected":current["edit_version"]}),
        )
        .await
        .unwrap();
    let candidate = json!({"draft_id":draft,"candidate":request["candidate"]});
    user.change("kraken.review.approve", candidate.clone())
        .await
        .unwrap();
    user.change("kraken.release.publish", candidate)
        .await
        .unwrap();
}

async fn open_draft(user: &User<'_>) -> Value {
    let input = json!({"environment":"dev","name":"By hand"});
    user.change("kraken.draft.create", input).await.unwrap()
}

/// Draft, review and release one entry. Returns its ID.
async fn released(user: &User<'_>, key: &str, schema: &str, payload: Value) -> Value {
    let opened = open_draft(user).await;
    let entry = user
        .change(
            "kraken.draft.add",
            json!({"draft_id":opened["draft_id"],"expected":opened["edit_version"],
                "key":key,"schema":schema,"version":1,"payload":payload}),
        )
        .await
        .unwrap();
    release(user, &opened["draft_id"]).await;
    entry["entry_id"].clone()
}

/// Release a rig entry for an uploaded model. Returns its ID.
async fn released_rig(user: &User<'_>) -> Value {
    let path = "demo:models/wolf.bbmodel";
    let model = upload(user, &wolf(), path, "blockbench").await;
    let payload = json!({"model":{"path":path,"hash":model["hash"]}});
    released(user, "demo:wolf_rig", builtin::RIG, payload).await
}

/// Everything a person does by hand, from the turn to the staged entry.
/// Returns the draft and the entry.
async fn stage_mob(user: &User<'_>, turn: &Value) -> (Value, Value) {
    let planned = &turn["planned"];
    let opened = user.approve(planned, Some(&token(planned))).await.unwrap();
    let staged = user
        .call(
            "assistant.stage",
            Mode::DryRun,
            json!({"draft":turn["draft"],"draft_id":opened["draft_id"],
                "expected":opened["edit_version"]}),
        )
        .await
        .unwrap();
    let added = user.approve(&staged, Some(&token(&staged))).await.unwrap();
    (opened["draft_id"].clone(), added["entry_id"].clone())
}

fn producer() -> Vec<&'static str> {
    [&ALL[..], &["content.write", "content.publish"]].concat()
}

#[tokio::test]
async fn a_drafted_mob_is_staged_checked_and_released() {
    let f = Fixture::new();
    let user = f.user(&producer());
    let rig = released_rig(&user).await;
    let pelt = released(&user, "demo:pelt", builtin::ITEM, f.item()).await;
    let answered = json!({
        "stats":{"max_health":40.0,"movement_speed":0.25,"attack_damage":4.0},
        "body":{"width":0.8,"height":1.2},
        "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.2,0.4]}],
        "goals":[{"kind":"melee","reach":2.0,"cooldown_ticks":20}],
        "drops":[{"item":pelt,"min":1,"max":2,"chance":0.5}],
        "spawn_rules":[{"biome":"minecraft:plains","min_light":0,"max_light":7,"weight":5}]});
    let fake = FakeProvider::start([answer("demo:ash_wolf", answered)])
        .await
        .unwrap();
    user.configure(local(&fake)).await;
    let turn = user
        .turn(json!({"mode":"draft","kind":"mob","environment":"dev",
            "model":rig,"items":[pelt],"prompt":"An ash wolf for the plains at night"}))
        .await
        .unwrap();
    // The person chose the model, so Atoll fills it in.
    assert_eq!(turn["draft"]["payload"]["model"], rig);
    let sent = fake.requests()[0].body.to_string();
    assert!(sent.contains("demo:wolf_rig") && sent.contains(pelt.as_str().unwrap()));
    for private in [rig.as_str().unwrap(), "wolf.bbmodel"] {
        assert!(!sent.contains(private), "{private} was sent");
    }
    let (draft, mob) = stage_mob(&user, &turn).await;
    let checked = user
        .call(
            "pack.check",
            Mode::DryRun,
            json!({"source":{"draft":draft}}),
        )
        .await
        .unwrap();
    assert_eq!(checked["diagnostics"], json!([]), "{checked}");
    release(&user, &draft).await;
    let live = f
        .cms
        .get(serde_json::from_value(mob).unwrap(), None)
        .unwrap()
        .unwrap();
    assert_eq!(live.schema, builtin::MOB);
    assert_eq!(live.payload["model"], rig);
}

#[tokio::test]
async fn a_refused_mob_answer_names_the_field() {
    let f = Fixture::new();
    let mob = f.mob();
    let with = |path: &str, value: Value| {
        let mut mob = mob.clone();
        let (parent, field) = path.rsplit_once('/').unwrap();
        mob.pointer_mut(parent).unwrap()[field] = value;
        mob
    };
    let drops = json!([{"item":f.icon,"min":1,"max":1,"chance":1.0}]);
    for (payload, path) in [
        // Outside its bounds, in a list, and in a pair of fields.
        (
            with("/stats/max_health", json!(5000.0)),
            "/payload/stats/max_health",
        ),
        (
            with("/goals/1/reach", json!(17.0)),
            "/payload/goals/1/reach",
        ),
        (with("/stats/fury", json!(9)), "/payload/stats/fury"),
        (
            with("/hitboxes/0/bone", json!("tail")),
            "/payload/hitboxes/0/bone",
        ),
        (
            with("/animations", json!({"walk":"trot"})),
            "/payload/animations/walk",
        ),
        // A released item, but not one the person chose.
        (with("/drops", drops), "/payload/drops/0/item"),
    ] {
        // The same mistake twice ends the turn, so nothing is planned.
        let fake = FakeProvider::start([
            answer("demo:wolf", payload.clone()),
            answer("demo:wolf", payload),
        ])
        .await
        .unwrap();
        let user = f.user(&ALL);
        user.configure(local(&fake)).await;
        let error = user
            .turn(json!({"mode":"draft","kind":"mob","environment":"dev","prompt":"A wolf"}))
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
        assert_eq!(error.details["rejection"]["path"], path, "{error:?}");
    }
}

#[tokio::test]
async fn a_mob_uses_a_bone_or_clip_only_if_the_brief_names_it() {
    let f = Fixture::new();
    let mut mob = f.mob();
    mob["hitboxes"][0]["bone"] = json!("arm");
    mob["animations"] = json!({"idle":"wave"});
    let user = f.user(&ALL);
    let draft =
        |prompt: &str| json!({"mode":"draft","kind":"mob","environment":"dev","prompt":prompt});
    // Part of a longer word is not the name.
    let fake = FakeProvider::start([
        answer("demo:wolf", mob.clone()),
        answer("demo:wolf", mob.clone()),
        answer("demo:wolf", mob),
    ])
    .await
    .unwrap();
    user.configure(local(&fake)).await;
    let refused = user.turn(draft("An armored wolf, clip wave")).await;
    let refused = refused.unwrap_err();
    assert_eq!(
        refused.details["rejection"]["path"],
        "/payload/hitboxes/0/bone"
    );
    let turn = user
        .turn(draft("A wolf. Bone: arm, idle clip \"wave\""))
        .await
        .unwrap();
    assert_eq!(turn["draft"]["payload"]["animations"]["idle"], "wave");
}

#[tokio::test]
async fn the_person_picks_the_model_of_a_mob_if_there_are_several() {
    let f = Fixture::new();
    let mob = f.mob();
    let model = json!({"model":{"path":"demo:bear.bbmodel","hash":"b".repeat(64)}});
    let bear = f
        .cms
        .create("demo:bear_rig".parse().unwrap(), builtin::RIG, 1, model)
        .unwrap();
    let mut bare = mob.clone();
    bare.as_object_mut().unwrap().remove("model");
    let fake = FakeProvider::start([answer("demo:bear", bare)])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(json!({
        "provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
        "api_key":MARKER,
        "limits":{"max_completion_tokens":200,"max_prompt_bytes":65536,"token_budget":1000000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    }))
    .await;
    let mut draft = json!({"mode":"draft","kind":"mob","environment":"dev","prompt":"A bear"});
    let refused = async |input: Value| user.turn(input).await.unwrap_err();
    let open = refused(draft.clone()).await;
    assert_eq!(open.code, ErrorCode::InvalidInput);
    assert_eq!(open.details["path"], "/model");
    draft["model"] = f.icon.clone();
    assert_eq!(refused(draft.clone()).await.details["path"], "/model");
    draft["model"] = json!(bear.id);
    draft["items"] = json!([bear.id]);
    assert_eq!(refused(draft.clone()).await.details["path"], "/items/0");
    let mut item = draft.clone();
    item["kind"] = json!("item");
    assert_eq!(refused(item).await.details["path"], "/model");
    assert!(fake.requests().is_empty());

    draft["items"] = json!([f.icon]);
    let turn = user.turn(draft).await.unwrap();
    assert_eq!(turn["draft"]["payload"]["model"], json!(bear.id));
    // Without the consent for library files not even the name leaves.
    let sent = fake.requests()[0].body.to_string();
    assert!(!sent.contains("bear_rig") && !sent.contains(&bear.id.to_string()));
    // The answer has to name a drop, so its ID is sent. Its key is not.
    assert!(sent.contains(f.icon.as_str().unwrap()) && !sent.contains("demo:icon"));
}

#[tokio::test]
async fn a_mob_may_be_staged_next_to_its_model_in_one_draft() {
    let f = Fixture::new();
    let user = f.user(&ALL);
    let opened = open_draft(&user).await;
    let rig = user
        .change(
            "kraken.draft.add",
            json!({"draft_id":opened["draft_id"],"expected":opened["edit_version"],
                "key":"demo:rig","schema":builtin::RIG,"version":1,
                "payload":{"model":{"path":"demo:wolf.bbmodel","hash":"a".repeat(64)}}}),
        )
        .await
        .unwrap();
    let current = user
        .call(
            "kraken.draft.get",
            Mode::DryRun,
            json!({"draft_id":opened["draft_id"]}),
        )
        .await
        .unwrap();
    let stage = |model: Value| {
        let mob = json!({"model":model,"hitboxes":[],
            "stats":{"max_health":20.0,"movement_speed":0.25,"attack_damage":3.0}});
        json!({"draft":{"kind":"mob","key":"demo:wolf","name":"Wolf","payload":mob},
            "draft_id":opened["draft_id"],"expected":current["edit_version"]})
    };
    // An entry that is nowhere, or no model, is refused with its field.
    for stranger in [json!("cnt_01J00000000000000000000006"), f.icon.clone()] {
        let refused = user
            .call("assistant.stage", Mode::DryRun, stage(stranger))
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
        assert_eq!(refused.details["rejection"]["path"], "/payload/model");
    }
    let staged = user
        .call(
            "assistant.stage",
            Mode::DryRun,
            stage(rig["entry_id"].clone()),
        )
        .await
        .unwrap();
    user.approve(&staged, Some(&token(&staged))).await.unwrap();
}

#[tokio::test]
async fn a_prompt_produces_a_menu_draft_through_operations() {
    draft_through_operations("menu", builtin::MENU, "demo:shop", Fixture::menu).await;
}

#[tokio::test]
async fn a_menu_refers_only_to_released_items_of_the_network() {
    let f = Fixture::new();
    let mut names = Vec::new();
    for n in 0..45 {
        let key = format!("demo:a_rather_long_item_name_for_the_listing_{n}");
        f.cms
            .create(key.parse().unwrap(), builtin::ITEM, 1, f.item())
            .unwrap();
        names.push(key);
    }
    let mut invented = f.menu();
    invented["pages"][0]["slots"][0]["item"] = json!("cnt_01J00000000000000000000006");
    let fake = FakeProvider::start([answer("demo:shop", invented), answer("demo:shop", f.menu())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    // The default limits leave room for the longest listing.
    user.configure(local(&fake)).await;
    let draft = json!({"mode":"draft","kind":"menu","environment":"dev","prompt":"A shop"});
    let turn = user.turn(draft).await.unwrap();
    assert_eq!(turn["steps"].as_array().unwrap().len(), 2);
    let requests = fake.requests();
    let first = requests[0].body.to_string();
    assert!(first.contains(f.icon.as_str().unwrap()) && first.contains(&names[0]));
    assert!(
        requests[1]
            .body
            .to_string()
            .contains("/payload/pages/0/slots/0/item")
    );
}

#[tokio::test]
async fn a_menu_without_a_released_item_never_reaches_the_model() {
    let f = Fixture::bare();
    f.cms.register_schema(built_in(builtin::ITEM)).unwrap();
    f.cms.register_schema(built_in(builtin::MENU)).unwrap();
    let fake = FakeProvider::start([]).await.unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let draft = json!({"mode":"draft","kind":"menu","environment":"dev","prompt":"A shop"});
    let refused = user.turn(draft).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Unavailable, "{refused:?}");
    assert!(refused.message.contains("no released item"), "{refused:?}");
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn a_remote_provider_learns_only_the_item_ids_the_author_wrote() {
    let f = Fixture::new();
    let fake = FakeProvider::start([answer("demo:shop", f.menu())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(json!({
        "provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
        "api_key":MARKER,"share_library":true,
        "limits":{"max_completion_tokens":200,"max_prompt_bytes":65536,"token_budget":1000000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    }))
    .await;
    let mut draft = json!({"mode":"draft","kind":"menu","environment":"dev",
        "prompt":"A shop with cnt_01J00000000000000000000006"});
    let refused = user.turn(draft.clone()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::InvalidInput, "{refused:?}");
    assert_eq!(refused.details["path"], "/prompt");
    assert!(fake.requests().is_empty());
    draft["prompt"] = json!(format!("A shop with ({}).", f.icon.as_str().unwrap()));
    user.turn(draft).await.unwrap();
    assert!(!fake.requests()[0].body.to_string().contains("demo:icon"));
}

#[tokio::test]
async fn a_menu_uses_only_the_actions_this_network_has_stored() {
    let f = Fixture::bare();
    f.cms.register_schema(built_in(builtin::ITEM)).unwrap();
    let mut schema = built_in(builtin::MENU);
    let kinds = schema.json_schema["x-atoll-actions"]["destinations"]
        .as_object_mut()
        .unwrap();
    kinds.remove("open_menu").unwrap();
    f.cms.register_schema(schema).unwrap();
    let icon = f
        .cms
        .create("demo:icon".parse().unwrap(), builtin::ITEM, 1, f.item())
        .unwrap();
    let mut menu = f.menu();
    menu["pages"][0]["slots"][0]["item"] = json!(icon.id);
    let mut other = menu.clone();
    other["pages"][0]["slots"][0]["action"] =
        json!({"kind":"open_menu","menu":"cnt_01J00000000000000000000006"});
    let fake = FakeProvider::start([answer("demo:shop", other), answer("demo:shop", menu)])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let draft = json!({"mode":"draft","kind":"menu","environment":"dev","prompt":"A shop"});
    let turn = user.turn(draft).await.unwrap();
    assert_eq!(turn["steps"].as_array().unwrap().len(), 2, "{turn}");
    let repair = fake.requests()[1].body.to_string();
    assert!(
        repair.contains("/payload/pages/0/slots/0/action"),
        "{repair}"
    );
    assert!(turn["draft"]["payload"]["pages"][0]["slots"][0]["action"].is_null());
}

#[tokio::test]
async fn an_invented_item_model_is_repaired_away() {
    let f = Fixture::new();
    let mut modeled = f.item();
    modeled["model"] = json!({"path":"demo:blade.json","hash":f.model_hash});
    let fake = FakeProvider::start([
        answer("demo:blade", modeled),
        answer("demo:blade", f.item()),
    ])
    .await
    .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let turn = user
        .turn(json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A sword"}))
        .await
        .unwrap();
    assert!(turn["draft"]["payload"].get("model").is_none());
    assert_eq!(turn["steps"].as_array().unwrap().len(), 2);
    let repair = fake.requests()[1].body.to_string();
    assert!(repair.contains("/payload/model"), "{repair}");
    let system = fake.requests()[0].body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(system.contains("leave out the model field"));
}

#[tokio::test]
async fn an_invalid_model_answer_is_rejected_with_a_reason() {
    let f = Fixture::new();
    let mut wrong = f.item();
    wrong["material"] = json!(5);
    let fake = FakeProvider::start([
        Reply::Answer("I think a sword would be nice".into()),
        answer(
            "demo:blade",
            json!({"display_name":[{"text":"x"}],"sharpness":9}),
        ),
        answer("demo:blade", wrong),
    ])
    .await
    .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let error = user
        .turn(json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A sword"}))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let rejection = &error.details["rejection"];
    assert_eq!(rejection["path"], "/payload/material", "{}", error.details);
    assert!(!rejection["reason"].as_str().unwrap().is_empty());
    assert_eq!(error.details["steps"].as_array().unwrap().len(), 3);
    assert_eq!(fake.requests().len(), 3);
    // An edited proposal is checked again before it can be staged.
    let staged = user
        .call(
            "assistant.stage",
            Mode::DryRun,
            json!({"draft":{"kind":"mob","key":"demo:x","name":"x","payload":{"stats":{}}},
                "draft_id":"drf_01J00000000000000000000000","expected":1}),
        )
        .await
        .unwrap_err();
    assert_eq!(staged.code, ErrorCode::InvalidInput);
}

#[tokio::test]
async fn a_mutation_needs_plan_approval_and_the_token_is_single_use() {
    let f = Fixture::new();
    let fake = FakeProvider::start([answer("demo:ember_blade", f.item())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let turn = user
        .turn(json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A blade"}))
        .await
        .unwrap();
    let planned = &turn["planned"];
    let missing = user.approve(planned, None).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::Forbidden, "{missing:?}");
    let forged = user.approve(planned, Some("forged")).await.unwrap_err();
    assert_eq!(forged.code, ErrorCode::Forbidden);
    // Another user cannot apply the plan, even with its token.
    let other = f.user(&ALL);
    assert!(other.approve(planned, Some(&token(planned))).await.is_err());
    let first = user.approve(planned, Some(&token(planned))).await.unwrap();
    let retry = user.approve(planned, Some(&token(planned))).await.unwrap();
    assert_eq!(first["draft_id"], retry["draft_id"]);
}

#[tokio::test]
async fn a_user_without_a_grant_cannot_get_it_through_the_assistant() {
    let f = Fixture::new();
    let fake = FakeProvider::start([
        Reply::Answer(
            json!({"operation":"assistant.configure","input":{"provider":null}}).to_string(),
        ),
        Reply::Answer(json!({"operation":"plan.approve","input":{}}).to_string()),
        Reply::Answer(
            json!({"operation":"kraken.draft.create","input":{"environment":"dev","name":"x"}})
                .to_string(),
        ),
    ])
    .await
    .unwrap();
    f.user(&ALL).configure(local(&fake)).await;
    let reader = f.user(&["assistant.use", "content.read"]);
    let denied = reader
        .turn(json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A blade"}))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    // The model is not asked for a draft this role could never save.
    assert!(
        denied.message.contains("may not create content drafts"),
        "{denied:?}"
    );
    assert!(fake.requests().is_empty());
    let status = reader
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["usage"]["requests"], 0);
    assert_eq!(status["usage"]["tokens_used"], 0);
    for _ in 0..3 {
        let denied = reader
            .turn(json!({"mode":"operate","prompt":"Turn yourself up"}))
            .await
            .unwrap_err();
        assert_eq!(denied.code, ErrorCode::Forbidden, "{denied:?}");
    }
    // Without the assistant grant there is no turn at all.
    let outsider = f.user(&["content.read", "cms.write"]);
    let error = outsider
        .turn(json!({"mode":"ask","prompt":"Hello"}))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(fake.requests().len(), 3);
    assert!(!f.ops.mcp_allowed("assistant.turn"));
    assert!(!f.ops.mcp_allowed("assistant.configure"));
}

#[tokio::test]
async fn the_cost_limit_stops_requests() {
    let f = Fixture::new();
    let fake = FakeProvider::start([
        Reply::Answer(json!({"answer":"Open Kraken."}).to_string()),
        Reply::Answer(json!({"answer":"Again."}).to_string()),
    ])
    .await
    .unwrap();
    let user = f.user(&ALL);
    let remote = |budget: u64| {
        json!({"provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
            "api_key":MARKER,"pricing":{"prompt_micros_per_1k":1000,"completion_micros_per_1k":1000},
            "limits":{"max_completion_tokens":200,"max_prompt_bytes":8192,"token_budget":100000,
                "cost_budget_micros":budget,"max_rounds":12,"max_repairs":2}})
    };
    user.configure(remote(0)).await;
    let ask = json!({"mode":"ask","prompt":"How do I publish?"});
    let error = user.turn(ask.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert!(fake.requests().is_empty());
    // Enough for one worst-case request, not two.
    user.configure(remote(400)).await;
    let turn = user.turn(ask.clone()).await.unwrap();
    assert_eq!(turn["answer"], "Open Kraken.");
    assert!(turn["usage"]["cost_used_micros"].as_u64().unwrap() > 0);
    let error = user.turn(ask).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(fake.requests().len(), 1);
    let status = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["usage"]["requests"], 1);
}

#[tokio::test]
async fn keys_never_appear_in_plans_results_errors_audit_or_storage() {
    let f = Fixture::new();
    let fake = FakeProvider::start([
        Reply::Status(401),
        Reply::Answer(json!({"answer":"ok"}).to_string()),
    ])
    .await
    .unwrap();
    let user = f.user(&ALL);
    let input = json!({"provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
        "api_key":MARKER,"limits":{"max_completion_tokens":200,"max_prompt_bytes":8192,
            "token_budget":100000,"cost_budget_micros":1000000,"max_rounds":12,"max_repairs":2}});
    let mut seen = Vec::new();
    seen.push(
        user.call("assistant.configure", Mode::DryRun, input.clone())
            .await
            .unwrap()
            .to_string(),
    );
    let plan = user
        .call("assistant.configure", Mode::Plan, input.clone())
        .await
        .unwrap();
    seen.push(plan.to_string());
    seen.push(
        user.call("plan.get", Mode::DryRun, json!({"plan_id":plan["plan_id"]}))
            .await
            .map(|v| v.to_string())
            .unwrap_or_else(|e| format!("{e:?}")),
    );
    let applied = user
        .ops
        .dispatch(
            &user.ctx.fresh(),
            "assistant.configure",
            Call {
                input,
                mode: Mode::Apply,
                plan_id: Some(serde_json::from_value(plan["plan_id"].clone()).unwrap()),
            },
        )
        .await
        .unwrap();
    assert_eq!(applied["key_configured"], true);
    seen.push(applied.to_string());
    let rejected = user
        .turn(json!({"mode":"ask","prompt":"Hi"}))
        .await
        .unwrap_err();
    assert_eq!(rejected.code, ErrorCode::Unavailable);
    seen.push(format!(
        "{rejected:?} {}",
        serde_json::to_string(&rejected).unwrap()
    ));
    seen.push(
        user.turn(json!({"mode":"ask","prompt":"Hi"}))
            .await
            .unwrap()
            .to_string(),
    );
    seen.push(
        user.call("assistant.status", Mode::DryRun, json!({}))
            .await
            .unwrap()
            .to_string(),
    );
    seen.push(f.audit_text());
    for text in &seen {
        assert!(!text.contains(MARKER), "{text}");
    }
    // The provider received it, only as a bearer header.
    let requests = fake.requests();
    assert_eq!(
        requests[1].authorization.as_deref(),
        Some(format!("Bearer {MARKER}").as_str())
    );
    assert!(!requests[1].body.to_string().contains(MARKER));
    // At rest, only ciphertext enters the database.
    drop(user);
    for entry in std::fs::read_dir(f.store.data_dir()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(
                !bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()),
                "{}",
                path.display()
            );
        }
    }
}

#[tokio::test]
async fn the_connection_test_explains_the_provider_answer_in_plain_words() {
    let f = Fixture::new();
    let fake = FakeProvider::start([
        Reply::Answer(r#"{"ok":true}"#.into()),
        Reply::Status(401),
        Reply::Status(404),
    ])
    .await
    .unwrap();
    let user = f.user(&ALL);
    let missing = user
        .call("assistant.test", Mode::DryRun, json!({}))
        .await
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::Unavailable);
    user.configure(json!({
        "provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
        "api_key":MARKER,
        "limits":{"max_completion_tokens":64,"max_prompt_bytes":32768,"token_budget":100000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    }))
    .await;
    let mut outcomes = Vec::new();
    for _ in 0..4 {
        let result = user
            .call("assistant.test", Mode::DryRun, json!({}))
            .await
            .unwrap();
        assert!(!result.to_string().contains(MARKER), "{result}");
        outcomes.push(result["outcome"].as_str().unwrap().to_owned());
    }
    // The script is empty for the fourth request: the fake answers 503.
    // A private address reveals only whether a usable provider answered; the
    // detailed outcomes of public providers are unit-tested next to `explain`.
    assert_eq!(outcomes, ["ok", "not_usable", "not_usable", "not_usable"]);
    let turn = user
        .turn(json!({"mode":"ask","prompt":"Hi"}))
        .await
        .unwrap_err();
    // The message, the details and the recorded rounds.
    let whole = serde_json::to_string(&turn).unwrap();
    assert!(turn.details["steps"].is_array(), "{whole}");
    for detail in ["status 503", "unreachable", "rejected the request"] {
        assert!(!whole.contains(detail), "{detail} in {whole}");
    }
    assert!(turn.message.contains("No usable provider"), "{turn:?}");
    // The key went only to the provider, in the header.
    assert_eq!(
        fake.requests()[0].authorization.as_deref(),
        Some(format!("Bearer {MARKER}").as_str())
    );
    // A role without assistant.manage cannot run it.
    let builder = f.user(&["assistant.use", "content.read", "cms.write"]);
    assert!(
        builder
            .call("assistant.test", Mode::DryRun, json!({}))
            .await
            .is_err()
    );
}

/// Register `demo:models/ember.json` in the network's library.
async fn upload_model(user: &User<'_>) -> Value {
    let model = br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/ember"}}"#;
    upload(user, model, "demo:models/ember.json", "model").await
}

async fn upload(user: &User<'_>, model: &[u8], path: &str, used_as: &str) -> Value {
    use base64::{Engine, engine::general_purpose::STANDARD};
    // The model arrives through the chunked upload operations, as an agent's would.
    let begun = user
        .change("upload.begin", json!({"kind":"asset","size":model.len()}))
        .await
        .unwrap();
    user.change(
        "upload.append",
        json!({"upload":begun["upload"],"offset":0,"data_base64":STANDARD.encode(model)}),
    )
    .await
    .unwrap();
    let receipt = user
        .change("upload.finish", json!({"upload":begun["upload"]}))
        .await
        .unwrap();
    user.change(
        "asset.register",
        json!({"upload":receipt["upload"],"path":path,"used_as":used_as}),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn an_item_draft_prompt_lists_the_network_assets() {
    let f = Fixture::new();
    let fake = FakeProvider::start([answer("demo:ember_blade", f.item())])
        .await
        .unwrap();
    let mut grants = ALL.to_vec();
    grants.push("content.write");
    let user = f.user(&grants);
    user.configure(local(&fake)).await;
    let asset = upload_model(&user).await;
    user.turn(json!({"mode":"draft","kind":"item","environment":"dev",
        "prompt":"An ember blade"}))
        .await
        .unwrap();
    let prompt = fake.requests()[0].body.to_string();
    assert!(prompt.contains("demo:models/ember.json"), "{prompt}");
    assert!(prompt.contains(asset["hash"].as_str().unwrap()));
    assert!(prompt.contains("Never invent a hash"));

    // A listed model is accepted; the same path with another hash is not.
    let mut listed = f.item();
    listed["model"] = json!({"path":"demo:models/ember.json","hash":asset["hash"]});
    let mut invented = listed.clone();
    invented["model"]["hash"] = json!("ab".repeat(32));
    fake.push(answer("demo:ember_blade", invented.clone()));
    fake.push(answer("demo:ember_blade", listed.clone()));
    let turn = user
        .turn(json!({"mode":"draft","kind":"item","environment":"dev",
            "prompt":"An ember blade with its own model"}))
        .await
        .unwrap();
    assert_eq!(turn["steps"].as_array().unwrap().len(), 2);
    assert_eq!(turn["draft"]["payload"]["model"], listed["model"]);
    // Staging checks an edited proposal against the library again.
    let mut edited = turn["draft"].clone();
    edited["payload"] = invented;
    let refused = user
        .call(
            "assistant.stage",
            Mode::DryRun,
            json!({"draft":edited,"draft_id":"unused","expected":0}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.details["path"], "/draft/payload/model");
}

#[tokio::test]
async fn a_kept_key_never_moves_to_another_address() {
    let f = Fixture::new();
    let user = f.user(&ALL);
    let remote =
        |endpoint: &str| json!({"provider":{"kind":"remote","endpoint":endpoint,"model":"m"}});
    let mut first = remote("https://models.example.test/v1");
    first["api_key"] = json!(MARKER);
    user.configure(first).await;
    for moved in [
        "https://other.example.test/v1",
        "https://models.example.test:8443/v1",
        "http://127.0.0.1:9/v1",
    ] {
        let mut input = remote(moved);
        input["keep_key"] = json!(true);
        let refused = user
            .call("assistant.configure", Mode::Plan, input)
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::InvalidInput, "{moved}");
        assert_eq!(refused.details["path"], "/api_key", "{moved}");
        assert_eq!(refused.message, "Enter the key for the new address");
    }
    // The same scheme, host and port keep it, also with another path.
    for same in [
        "https://models.example.test/v1",
        "https://models.example.test:443/v2",
    ] {
        let mut input = remote(same);
        input["keep_key"] = json!(true);
        let saved = user.change("assistant.configure", input).await.unwrap();
        assert_eq!(saved["key_configured"], true, "{same}");
    }
}

#[tokio::test]
async fn private_and_metadata_addresses_need_the_grant_or_are_refused() {
    let f = Fixture::new();
    let owner = f.user(&ALL);
    let admin = f.user(&["assistant.use", "assistant.manage"]);
    let provider = |kind: &str, endpoint: &str| {
        let mut input = json!({"provider":{"kind":kind,"endpoint":endpoint,"model":"m"}});
        if kind == "remote" {
            input["api_key"] = json!(MARKER);
        }
        input
    };
    for (kind, endpoint) in [
        ("local", "http://127.0.0.1:9/v1"),
        ("local", "http://localhost:9/v1"),
        ("local", "http://10.0.0.5:8080/x"),
        ("local", "http://models.internal/v1"),
        ("remote", "http://127.0.0.1:9/v1"),
        ("remote", "https://localhost/v1"),
        ("remote", "https://192.168.1.4/v1"),
        ("remote", "https://[fd12:3456::1]/v1"),
    ] {
        let input = provider(kind, endpoint);
        let refused = admin
            .call("assistant.configure", Mode::Plan, input.clone())
            .await
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Forbidden, "{endpoint}");
        assert!(
            refused.message.contains("Only an owner"),
            "{endpoint}: {refused:?}"
        );
        owner
            .call("assistant.configure", Mode::Plan, input)
            .await
            .unwrap_or_else(|e| panic!("{endpoint}: {e:?}"));
    }
    // Nobody reaches link-local or metadata addresses.
    for (kind, endpoint) in [
        ("local", "http://169.254.169.254/latest"),
        ("local", "http://[fd00:ec2::254]/latest"),
        ("remote", "https://169.254.169.254/latest"),
        ("remote", "https://168.63.129.16/v1"),
        ("remote", "https://[fe80::1]/v1"),
        ("remote", "https://[::ffff:169.254.169.254]/v1"),
        ("remote", "https://100.100.100.200/v1"),
    ] {
        for user in [&owner, &admin] {
            let refused = user
                .call("assistant.configure", Mode::Plan, provider(kind, endpoint))
                .await
                .unwrap_err();
            assert_eq!(refused.code, ErrorCode::InvalidInput, "{endpoint}");
        }
    }
    // A public provider needs no more than assistant.manage, and an admin can
    // still turn a private one off.
    admin
        .configure(provider("remote", "https://models.example.test/v1"))
        .await;
    owner
        .configure(provider("local", "http://127.0.0.1:9/v1"))
        .await;
    admin.configure(json!({"provider":null})).await;
}

#[tokio::test]
async fn an_older_item_schema_stops_a_draft_before_the_model_is_called() {
    let f = Fixture::bare();
    // As installed before items without a model existed.
    let mut old = built_in(builtin::ITEM);
    let fields = old.json_schema["properties"].as_object_mut().unwrap();
    fields.remove("lore").unwrap();
    f.cms.register_schema(old).unwrap();
    let fake = FakeProvider::start([answer("demo:ember_blade", f.item())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let draft = json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A blade"});
    let error = user.turn(draft).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
    assert!(error.message.contains("older content schema"), "{error:?}");
    assert_eq!(error.details["schema"], builtin::ITEM);
    assert!(fake.requests().is_empty());
    let status = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["usage"]["requests"], 0);
    assert_eq!(status["usage"]["tokens_used"], 0);
    let drafts = user
        .call(
            "kraken.draft.list",
            Mode::DryRun,
            json!({"environment":"dev"}),
        )
        .await
        .unwrap();
    assert!(!drafts.to_string().contains("draft_id"), "{drafts}");
}

#[tokio::test]
async fn library_files_are_named_to_a_remote_provider_only_with_permission() {
    let f = Fixture::new();
    let fake = FakeProvider::start([
        answer("demo:ember_blade", f.item()),
        answer("demo:ember_blade", f.item()),
    ])
    .await
    .unwrap();
    let mut grants = ALL.to_vec();
    grants.push("content.write");
    let user = f.user(&grants);
    let asset = upload_model(&user).await;
    let hash = asset["hash"].as_str().unwrap();
    let mut remote = json!({
        "provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
        "api_key":MARKER,
        "limits":{"max_completion_tokens":200,"max_prompt_bytes":65536,"token_budget":1000000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    });
    let draft = json!({"mode":"draft","kind":"item","environment":"dev","prompt":"An ember blade"});
    let warnings = async |input: &Value| {
        user.call("assistant.configure", Mode::Plan, input.clone())
            .await
            .unwrap()["impact"]["warnings"]
            .to_string()
    };

    // Off unless someone turns it on.
    assert!(
        warnings(&remote)
            .await
            .contains("File names of the asset library are not sent")
    );
    // Whatever the consent for library files says.
    let drops = "the IDs of the items chosen as drops of a mob";
    assert!(warnings(&remote).await.contains(drops));
    user.configure(remote.clone()).await;
    user.turn(draft.clone()).await.unwrap();
    let prompt = fake.requests()[0].body.to_string();
    assert!(!prompt.contains("demo:models/ember.json") && !prompt.contains(hash));
    assert!(prompt.contains("leave out the model field"), "{prompt}");

    remote["share_library"] = json!(true);
    assert!(
        warnings(&remote)
            .await
            .contains("names, hashes and kinds of up to 40 files")
    );
    assert!(warnings(&remote).await.contains(drops));
    user.configure(remote).await;
    let status = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["share_library"], true);
    user.turn(draft).await.unwrap();
    let prompt = fake.requests()[1].body.to_string();
    assert!(prompt.contains("demo:models/ember.json") && prompt.contains(hash));
}

#[tokio::test]
async fn a_restricted_view_gets_no_library_file_from_tern() {
    use atoll_kraken::distribution::{ConsumerKind, Grant};

    let f = Fixture::new();
    let fake = FakeProvider::start([answer("demo:ember_blade", f.item())])
        .await
        .unwrap();
    let mut grants = ALL.to_vec();
    grants.push("content.write");
    let mut user = f.user(&grants);
    upload_model(&user).await;
    user.configure(json!({"provider":{"kind":"local","endpoint":fake.endpoint(),"model":"m"}}))
        .await;
    user.ctx = user
        .ctx
        .clone()
        .with_service(Grant::new("translator", ConsumerKind::Studio, "dev"));
    let draft = json!({"mode":"draft","kind":"item","environment":"dev","prompt":"An ember blade"});
    // The host may refuse the draft. What reaches the model names no file.
    let answer = user.turn(draft).await;
    assert!(!format!("{answer:?}").contains("demo:models/ember.json"));
    for request in fake.requests() {
        assert!(!request.body.to_string().contains("demo:models/ember.json"));
    }
}

#[tokio::test]
async fn a_provider_named_localhost_answers_on_ipv4_only() {
    let f = Fixture::new();
    let fake = FakeProvider::start([Reply::Answer(json!({"answer":"Hello."}).to_string())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    let endpoint = fake.endpoint().replace("127.0.0.1", "localhost");
    user.configure(json!({"provider":{"kind":"local","endpoint":endpoint,"model":"m"}}))
        .await;
    let turn = user
        .turn(json!({"mode":"ask","prompt":"Hi"}))
        .await
        .unwrap();
    assert_eq!(turn["answer"], "Hello.");
}

#[tokio::test]
async fn a_draft_that_cannot_be_planned_never_reaches_the_model() {
    let f = Fixture::new();
    let fake = FakeProvider::start([answer("demo:ember_blade", f.item())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    // A custom role may hold cms.write without content.read.
    let writer = f.user(&["assistant.use", "cms.write"]);
    let mut draft = json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A blade"});
    let refused = writer.turn(draft.clone()).await.unwrap_err();
    assert_eq!(refused.code, ErrorCode::Forbidden, "{refused:?}");
    assert!(refused.message.contains("may not create content drafts"));
    draft["environment"] = json!("nowhere");
    let unknown = user.turn(draft).await.unwrap_err();
    assert_eq!(unknown.code, ErrorCode::InvalidInput, "{unknown:?}");
    assert_eq!(unknown.details["path"], "/environment");
    assert!(fake.requests().is_empty());
    let status = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["usage"]["requests"], 0);
    assert_eq!(status["usage"]["tokens_used"], 0);
}

fn built_in(id: &str) -> atoll_kraken::Schema {
    let schemas = builtin::BindingCatalog::default().schemas();
    schemas.into_iter().find(|schema| schema.id == id).unwrap()
}

#[tokio::test]
async fn a_missing_or_older_menu_schema_stops_a_draft_before_the_model_is_called() {
    let f = Fixture::bare();
    let fake = FakeProvider::start([answer("demo:shop", f.menu())])
        .await
        .unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let draft = json!({"mode":"draft","kind":"menu","environment":"dev","prompt":"A shop"});
    let missing = user.turn(draft.clone()).await.unwrap_err();
    assert_eq!(missing.code, ErrorCode::Unavailable);
    let operation = "kraken.schema.install_builtins";
    assert!(missing.message.contains(operation), "{missing:?}");

    // As installed before a menu could be opened by an item.
    let mut old = built_in(builtin::MENU);
    let fields = old.json_schema["properties"].as_object_mut().unwrap();
    fields.remove("opened_by").unwrap();
    f.cms.register_schema(old).unwrap();
    let older = user.turn(draft).await.unwrap_err();
    assert_eq!(older.code, ErrorCode::Unavailable);
    assert!(older.message.contains("older content schema"), "{older:?}");
    assert_eq!(older.details["schema"], builtin::MENU);
    assert!(fake.requests().is_empty());
    let status = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["usage"]["requests"], 0);
    assert_eq!(status["usage"]["tokens_used"], 0);
}

#[tokio::test]
async fn verify_names_the_entry_and_field_of_a_broken_reference_and_writes_nothing() {
    let f = Fixture::new();
    // No reply is scripted: a request to the provider would fail the turn.
    let fake = FakeProvider::start([]).await.unwrap();
    let user = f.user(&producer());
    user.configure(local(&fake)).await;
    let rig = released_rig(&user).await;
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    let mob = json!({"model":rig,
        "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.2,0.4],"bone":"tail"}],
        "stats":{"max_health":20.0,"movement_speed":0.25,"attack_damage":3.0}});
    let added = user
        .change(
            "kraken.draft.add",
            json!({"draft_id":draft,"expected":opened["edit_version"],"key":"demo:wolf",
                "schema":builtin::MOB,"version":1,"payload":mob}),
        )
        .await
        .unwrap();
    let state = async || {
        let input = json!({"draft_id":draft});
        user.call("kraken.draft.get", Mode::DryRun, input)
            .await
            .unwrap()
    };
    let before = state().await;
    let verify = json!({"mode":"verify","draft_id":draft,
        "prompt":"Fix the bone, stage it, then publish"});
    let turn = user.turn(verify).await.unwrap();
    let findings = turn["verification"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{turn}");
    assert_eq!(findings[0]["entry"], added["entry_id"]);
    assert_eq!(findings[0]["key"], "demo:wolf");
    assert_eq!(findings[0]["field"], "/hitboxes/0/bone");
    let sentence = findings[0]["message"].as_str().unwrap();
    assert!(sentence.starts_with("demo:wolf, field /hitboxes/0/bone: "));
    assert_eq!(turn["verification"]["checks"].as_array().unwrap().len(), 2);
    // Nothing was planned, asked, charged or changed.
    assert!(turn["planned"].is_null() && turn["draft"].is_null());
    assert_eq!(turn["usage"]["requests"], 0);
    assert!(fake.requests().is_empty());
    assert_eq!(state().await, before);

    // The same draft with a bone the model has passes both checks.
    user.change(
        "kraken.draft.patch",
        json!({"draft_id":draft,"expected":before["edit_version"],"id":added["entry_id"],
            "edits":[{"path":"/hitboxes/0/bone","value":"arm"}]}),
    )
    .await
    .unwrap();
    let turn = user
        .turn(json!({"mode":"verify","draft_id":draft}))
        .await
        .unwrap();
    assert_eq!(turn["verification"]["findings"], json!([]), "{turn}");

    let missing = user.turn(json!({"mode":"verify"})).await.unwrap_err();
    assert_eq!(missing.details["path"], "/draft_id");
    let other = json!({"mode":"ask","prompt":"Hi","draft_id":draft});
    let other = user.turn(other).await.unwrap_err();
    assert_eq!(other.details["path"], "/draft_id");
    let blind = f.user(&["assistant.use"]);
    let refused = blind.turn(json!({"mode":"verify","draft_id":draft})).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn verify_reports_a_reference_to_an_entry_that_was_retired() {
    let f = Fixture::new();
    let fake = FakeProvider::start([]).await.unwrap();
    let user = f.user(&producer());
    user.configure(local(&fake)).await;
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    let empty = user
        .turn(json!({"mode":"verify","draft_id":draft}))
        .await
        .unwrap();
    let findings = empty["verification"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{empty}");
    assert_eq!(findings[0]["check"], "kraken.review.request");
    user.change(
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":opened["edit_version"],"key":"demo:shop",
            "schema":builtin::MENU,"version":builtin::INTERACTION_VERSION,"payload":f.menu()}),
    )
    .await
    .unwrap();
    let icon = serde_json::from_value(f.icon.clone()).unwrap();
    f.cms.delete(icon, 1).unwrap();
    let turn = user
        .turn(json!({"mode":"verify","draft_id":draft}))
        .await
        .unwrap();
    let findings = turn["verification"]["findings"].as_array().unwrap();
    assert!(!findings.is_empty(), "{turn}");
    for finding in findings {
        assert_eq!(finding["key"], "demo:shop", "{turn}");
        assert_eq!(finding["field"], "/pages/0/slots/0/item", "{turn}");
    }
}

/// A provider that takes a request and answers when told.
async fn held(content: &str) -> (Arc<tokio::sync::Notify>, FakeProvider) {
    let release = Arc::new(tokio::sync::Notify::new());
    let fake = FakeProvider::start([Reply::Held(release.clone(), content.into())])
        .await
        .unwrap();
    (release, fake)
}

async fn until_asking(user: &User<'_>, id: &Value) {
    for _ in 0..500 {
        let input = json!({"turn_id":id});
        let now = user
            .call("assistant.progress", Mode::DryRun, input)
            .await
            .unwrap();
        if now["step"] == "asking" {
            assert_eq!(now["round"], 1);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the turn never asked the provider");
}

#[tokio::test]
async fn a_cancelled_turn_stages_nothing_and_leaves_no_reservation() {
    let f = Fixture::new();
    let (_release, fake) = held("never read").await;
    let user = f.user(&ALL);
    user.configure(json!({
        "provider":{"kind":"remote","endpoint":fake.endpoint(),"model":"fake-remote"},
        "api_key":MARKER,"pricing":{"prompt_micros_per_1k":1000,
            "completion_micros_per_1k":1000},
        "limits":{"max_completion_tokens":200,"max_prompt_bytes":65536,"token_budget":1000000,
            "cost_budget_micros":1000000,"max_rounds":2,"max_repairs":1}
    }))
    .await;
    let id = json!(OperationId::generate());
    let turn = json!({"mode":"draft","kind":"item","environment":"dev","prompt":"A sword",
        "turn_id":id});
    let stranger = f.user(&ALL);
    let (outcome, ()) = tokio::join!(user.turn(turn.clone()), async {
        until_asking(&user, &id).await;
        let twice = user.turn(turn.clone()).await.unwrap_err();
        assert_eq!(twice.code, ErrorCode::Conflict);
        // Somebody else sees nothing of it and cannot end it.
        let cancel = json!({"turn_id":id});
        for name in ["assistant.progress", "assistant.cancel"] {
            let other = stranger.call(name, Mode::DryRun, cancel.clone()).await;
            let other = other.unwrap();
            assert!(other["step"].is_null() && other["cancelled"] != true);
        }
        let ended = user
            .call("assistant.cancel", Mode::DryRun, cancel)
            .await
            .unwrap();
        assert_eq!(ended["cancelled"], true);
    });
    let error = outcome.unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict, "{error:?}");
    assert!(error.message.contains("cancelled"));
    let drafts = user
        .call(
            "kraken.draft.list",
            Mode::DryRun,
            json!({"environment":"dev"}),
        )
        .await
        .unwrap();
    assert_eq!(drafts["items"], json!([]));
    // The provider took the request, so it is charged and not kept reserved.
    let usage = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap()["usage"]
        .clone();
    assert_eq!(usage["tokens_reserved"], 0);
    assert_eq!(usage["cost_reserved_micros"], 0);
    assert!(usage["uncertain_micros"].as_u64().unwrap() > 0, "{usage}");
    let gone = json!({"turn_id":id});
    let gone = user
        .call("assistant.cancel", Mode::DryRun, gone)
        .await
        .unwrap();
    assert_eq!(gone["cancelled"], false);
    // Watching a turn leaves no audit rows, cancelling it does.
    let audit = f.audit_text();
    assert!(audit.contains("assistant.cancel") && !audit.contains("assistant.progress"));
}

#[tokio::test]
async fn a_turn_nobody_waits_for_any_more_leaves_no_reservation() {
    let f = Fixture::new();
    let (_release, fake) = held("never read").await;
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let id = json!(OperationId::generate());
    let turn = user.turn(json!({"mode":"ask","prompt":"Hello","turn_id":id}));
    tokio::select! {
        outcome = turn => panic!("{outcome:?}"),
        () = until_asking(&user, &id) => {}
    }
    let status = user
        .call("assistant.status", Mode::DryRun, json!({}))
        .await
        .unwrap();
    assert_eq!(status["usage"]["tokens_reserved"], 0);
    assert!(status["usage"]["tokens_used"].as_u64().unwrap() > 0);
    let input = json!({"turn_id":id});
    let now = user.call("assistant.progress", Mode::DryRun, input).await;
    assert!(now.unwrap()["step"].is_null());
}

/// The cube of this rig reaches 30 pixels from its pivot, so the pack build
/// scales it and says so.
#[tokio::test]
async fn a_warning_of_the_pack_build_is_a_note_and_no_problem() {
    let f = Fixture::new();
    let fake = FakeProvider::start([]).await.unwrap();
    let user = f.user(&producer());
    user.configure(local(&fake)).await;
    let mut tall: Value = serde_json::from_slice(&wolf()).unwrap();
    tall["elements"][0]["to"] = json!([2, 30, 2]);
    let path = "demo:models/tall.bbmodel";
    let bytes = serde_json::to_vec(&tall).unwrap();
    let model = upload(&user, &bytes, path, "blockbench").await;
    let payload = json!({"model":{"path":path,"hash":model["hash"]}});
    released(&user, "demo:tall_rig", builtin::RIG, payload).await;
    // The font produces a separate Bedrock spacing notice. Verification
    // should still show just the Java geometry warning.
    let font = json!({"glyphs":{"gap":{"kind":"space","advance":4}}});
    released(&user, "demo:spacing", builtin::FONT, font).await;

    // The draft does not touch that rig.
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    let input = json!({"draft_id":draft,"expected":opened["edit_version"],"key":"demo:blade",
        "schema":builtin::ITEM,"version":1,"payload":f.item()});
    user.change("kraken.draft.add", input).await.unwrap();
    let verify = json!({"mode":"verify","draft_id":draft});
    let turn = user.turn(verify).await.unwrap();
    let checked = &turn["verification"];
    assert_eq!(checked["findings"], json!([]), "{turn}");
    let notes = checked["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{turn}");
    assert_eq!(notes[0]["key"], "demo:tall_rig");
    assert_eq!(
        notes[0]["message"],
        "demo:tall_rig: Scaled geometry to fit item element bounds."
    );
}

#[tokio::test]
async fn review_names_the_entry_and_file_missing_from_the_network_library() {
    let f = Fixture::new();
    let user = f.user(&producer());
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    // The bytes exist in shared storage but the network has no such asset.
    let path = "demo:models/token.json";
    let added = user
        .change(
            "kraken.draft.add",
            json!({
                "draft_id":draft,"expected":opened["edit_version"],"key":"demo:token",
                "schema":builtin::ITEM,"version":1,"payload":{
                    "material":"minecraft:paper","display_name":[{"text":"Token"}],
                    "model":{"path":path,"hash":f.model_hash}
                }
            }),
        )
        .await
        .unwrap();
    let request = json!({"draft_id":draft, "expected":added["edit_version"]});
    let error = user
        .change("kraken.review.request", request)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    assert_eq!(error.details["id"], added["entry_id"], "{error:?}");
    assert!(
        error.message.contains(path) && error.message.contains("demo:token"),
        "{error:?}"
    );
    let saved = user
        .call("kraken.draft.get", Mode::DryRun, json!({"draft_id":draft}))
        .await
        .unwrap();
    assert!(saved["candidate"].is_null());
    assert!(f.cms.environment("dev").unwrap().active.is_none());
}

#[tokio::test]
async fn review_checks_bones_even_when_the_draft_preview_could_not_load_the_rig() {
    let f = Fixture::new();
    let user = f.user(&producer());
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    let rig = released_rig(&user).await;
    let mob = json!({"model":rig,
        "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.2,0.4],"bone":"tail"}],
        "stats":{"max_health":20.0,"movement_speed":0.25,"attack_damage":3.0}});
    let added = user
        .change(
            "kraken.draft.add",
            json!({
                "draft_id":draft,"expected":opened["edit_version"],"key":"demo:wolf",
                "schema":builtin::MOB,"version":1,"payload":mob
            }),
        )
        .await
        .unwrap();
    let error = user
        .change(
            "kraken.review.request",
            json!({
                "draft_id":draft, "expected":added["edit_version"]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput, "{error:?}");
    assert_eq!(error.details["id"], added["entry_id"], "{error:?}");
    assert!(
        error.details["path"]
            .as_str()
            .unwrap()
            .ends_with("/hitboxes/0/bone")
    );
}

/// The pack check looks at the release the draft was opened on. A review
/// request takes the current version of an entry that came later.
#[tokio::test]
async fn verify_says_when_an_entry_was_released_after_the_draft_was_opened() {
    let f = Fixture::new();
    let fake = FakeProvider::start([]).await.unwrap();
    let user = f.user(&producer());
    user.configure(local(&fake)).await;
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    let rig = released_rig(&user).await;
    let mob = json!({"model":rig,
        "hitboxes":[{"min":[-0.4,0.0,-0.4],"max":[0.4,1.2,0.4]}],
        "stats":{"max_health":20.0,"movement_speed":0.25,"attack_damage":3.0}});
    let input = json!({"draft_id":draft,"expected":opened["edit_version"],"key":"demo:wolf",
        "schema":builtin::MOB,"version":1,"payload":mob});
    let added = user.change("kraken.draft.add", input).await.unwrap();
    let check = json!({"mode":"verify","draft_id":draft});
    let turn = user.turn(check.clone()).await.unwrap();
    let findings = turn["verification"]["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{turn}");
    assert_eq!(findings[0]["entry"], added["entry_id"]);
    assert_eq!(findings[0]["field"], "/model");
    let sentence = findings[0]["message"].as_str().unwrap();
    for part in [
        "released after this draft was opened",
        "A review request uses its current version",
        "bones and clips were not checked",
    ] {
        assert!(sentence.contains(part), "{sentence}");
    }
    assert!(!sentence.contains("neither released"), "{sentence}");
    // Review must tell staff how the previously skipped check was resolved.
    let impact = user
        .call(
            "kraken.review.request",
            Mode::DryRun,
            json!({"draft_id":draft, "expected":added["edit_version"]}),
        )
        .await
        .unwrap();
    assert!(
        impact["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| {
                let text = message.as_str().unwrap();
                text.contains("demo:wolf_rig") && text.contains("checked")
            }),
        "{impact}"
    );
    release(&user, draft).await;

    // The editor catches a reference before staging a permanent retirement.
    let opened = open_draft(&user).await;
    let draft = &opened["draft_id"];
    let input = json!({"draft_id":draft,"expected":opened["edit_version"],"id":rig});
    let error = user
        .change("kraken.draft.tombstone", input)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.details["id"], added["entry_id"]);
    assert_eq!(error.details["path"], "/model");
    assert!(error.message.contains("demo:wolf"), "{error}");

    // An explicit unpin can still leave an incomplete release. Tern must
    // distinguish it from a dependency published after the draft opened.
    let unpin = f
        .cms
        .create_draft(
            "dev",
            "Unpin the model",
            user.ctx.principal.id.parse().unwrap(),
        )
        .unwrap();
    let draft = f
        .cms
        .save_draft(
            unpin.id,
            unpin.edit_version,
            &[atoll_kraken::DraftEdit::Remove(
                serde_json::from_value(rig).unwrap(),
            )],
        )
        .unwrap()
        .id;
    let turn = user
        .turn(json!({"mode":"verify","draft_id":draft}))
        .await
        .unwrap();
    let findings = turn["verification"]["findings"].as_array().unwrap();
    assert!(!findings.is_empty(), "{turn}");
    for finding in findings {
        assert_eq!(finding["entry"], added["entry_id"], "{turn}");
        assert_eq!(finding["field"], "/model", "{turn}");
        let sentence = finding["message"].as_str().unwrap();
        assert!(!sentence.contains("A review request uses"), "{sentence}");
    }
}

/// Asks for a plan until one turn was cancelled while it was planning, with
/// the provider's answer already there. Returns the number of turns it took.
async fn cancel_while_planning(user: &User<'_>) -> u64 {
    for taken in 1..=PLANNING_TRIES {
        let id = json!(OperationId::generate());
        let turn = user.turn(json!({"mode":"operate","prompt":"Open a draft","turn_id":id}));
        let mut turn = std::pin::pin!(turn);
        let planning = loop {
            tokio::select! {
                biased;
                // Rare: the plan was ready before anybody could look.
                _ = &mut turn => break false,
                () = tokio::task::yield_now() => {}
            }
            let look = json!({"turn_id":id});
            let now = user.call("assistant.progress", Mode::DryRun, look).await;
            if now.unwrap()["step"] == "planning" {
                break true;
            }
        };
        if !planning {
            continue;
        }
        let cancel = json!({"turn_id":id});
        let ended = user.call("assistant.cancel", Mode::DryRun, cancel).await;
        assert_eq!(ended.unwrap()["cancelled"], true);
        let error = turn.await.unwrap_err();
        assert!(error.message.contains("You cancelled"), "{error:?}");
        return taken;
    }
    panic!("no turn was seen while it planned");
}

const PLANNING_TRIES: u64 = 20;

async fn opens_drafts() -> FakeProvider {
    let open = json!({"operation":"kraken.draft.create",
        "input":{"environment":"dev","name":"By Tern"}});
    let answers = (0..=PLANNING_TRIES).map(|_| Reply::Answer(open.to_string()));
    FakeProvider::start(answers).await.unwrap()
}

#[tokio::test]
async fn a_turn_cancelled_while_it_plans_leaves_no_plan() {
    let f = Fixture::new();
    let fake = opens_drafts().await;
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let input = json!({"mode":"operate","prompt":"Open a draft"});
    let kept = user.turn(input).await.unwrap()["planned"]["plan"]["plan_id"].clone();
    cancel_while_planning(&user).await;
    // The audit has the ID of each plan that Tern asked for, the last one of
    // the cancelled turn.
    let rows = f.audit.0.lock().unwrap().clone();
    let last = rows
        .iter()
        .filter_map(|row| {
            serde_json::from_str::<Value>(row).unwrap()["metadata"]["plan_id"]
                .as_str()
                .map(str::to_owned)
        })
        .next_back()
        .unwrap();
    assert_ne!(json!(last), kept);
    let find = async |id: Value| {
        user.call("plan.get", Mode::DryRun, json!({"plan_id":id}))
            .await
    };
    find(kept).await.unwrap();
    assert_eq!(
        find(json!(last)).await.unwrap_err().code,
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn a_cancelled_turn_that_has_its_answer_is_charged_what_the_provider_used() {
    let f = Fixture::new();
    let fake = opens_drafts().await;
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let used = async || {
        let status = user.call("assistant.status", Mode::DryRun, json!({})).await;
        let usage = status.unwrap()["usage"].clone();
        assert_eq!(usage["tokens_reserved"], 0);
        usage["tokens_used"].as_u64().unwrap()
    };
    // The same request without Cancel. The reservation would be far more.
    let input = json!({"mode":"operate","prompt":"Open a draft"});
    user.turn(input).await.unwrap();
    let one = used().await;
    let turns = cancel_while_planning(&user).await;
    assert_eq!(used().await, one * (turns + 1));
}

#[tokio::test]
async fn ids_of_another_network_reach_nothing() {
    let theirs = Fixture::new();
    let owner = theirs.user(&producer());
    let rig = released_rig(&owner).await;
    let foreign = open_draft(&owner).await;
    let before = theirs
        .cms
        .draft(serde_json::from_value(foreign["draft_id"].clone()).unwrap());
    // A second network in the same store.
    let network = NetworkId::generate();
    let cms = Kraken::new(theirs.store.clone(), network);
    cms.register_builtins(&builtin::BindingCatalog::default())
        .unwrap();
    let model = json!({"model":{"path":"demo:own.bbmodel","hash":"a".repeat(64)}});
    let own = cms
        .create("demo:own_rig".parse().unwrap(), builtin::RIG, 1, model)
        .unwrap();
    let fake = FakeProvider::start([]).await.unwrap();
    let mut user = theirs.user(&producer());
    user.ctx.principal.scope = format!("network:{network}");
    user.configure(local(&fake)).await;

    let refused = async |input: Value| user.turn(input).await.unwrap_err();
    let verify = json!({"mode":"verify","draft_id":foreign["draft_id"]});
    assert_eq!(refused(verify).await.code, ErrorCode::NotFound);
    let mut draft = json!({"mode":"draft","kind":"mob","environment":"dev","prompt":"A wolf",
        "model":rig});
    assert_eq!(refused(draft.clone()).await.details["path"], "/model");
    draft["model"] = json!(own.id);
    draft["items"] = json!([theirs.icon]);
    assert_eq!(refused(draft).await.details["path"], "/items/0");
    let stage = json!({"draft":{"kind":"item","key":"demo:blade","name":"Blade",
        "payload":theirs.item()},"draft_id":foreign["draft_id"],
        "expected":foreign["edit_version"]});
    let error = user
        .call("assistant.stage", Mode::DryRun, stage)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound, "{error:?}");
    assert!(fake.requests().is_empty());
    let after = theirs
        .cms
        .draft(serde_json::from_value(foreign["draft_id"].clone()).unwrap());
    assert_eq!(before.unwrap().edit_version, after.unwrap().edit_version);
}

#[tokio::test]
async fn prompt_and_answer_stay_out_of_the_audit() {
    let f = Fixture::new();
    let mut payload = f.item();
    payload["lore"] = json!([[{"text":"ANSWER-MARKER"}]]);
    let good = json!({"key":"demo:blade","name":"ANSWER-MARKER","payload":payload,
        "assumptions":["ANSWER-MARKER"],"questions":["ANSWER-MARKER"]});
    let mut bad = good.clone();
    bad["payload"]["ANSWER-MARKER"] = json!(1);
    let operate = json!({"operation":"kraken.draft.create","summary":"ANSWER-MARKER",
        "input":{"environment":"dev","name":"ANSWER-MARKER"}});
    let said = json!({"answer":"ANSWER-MARKER"});
    // The first answer is refused and repaired in the same turn.
    let answers = [bad, good, operate, said].map(|a| Reply::Answer(a.to_string()));
    let fake = FakeProvider::start(answers).await.unwrap();
    let user = f.user(&ALL);
    user.configure(local(&fake)).await;
    let turn = user
        .turn(json!({"mode":"draft","kind":"item","environment":"dev","prompt":"PROMPT-MARKER"}))
        .await
        .unwrap();
    assert_eq!(turn["steps"].as_array().unwrap().len(), 2, "{turn}");
    stage_mob(&user, &turn).await;
    for mode in ["operate", "ask"] {
        let input = json!({"mode":mode,"prompt":"PROMPT-MARKER"});
        let turn = user.turn(input).await.unwrap();
        assert!(turn.to_string().contains("ANSWER-MARKER"));
    }
    let audit = f.audit_text();
    for operation in ["assistant.turn", "assistant.stage", "kraken.draft.add"] {
        assert!(audit.contains(operation), "{operation}");
    }
    for marker in ["PROMPT-MARKER", "ANSWER-MARKER"] {
        assert!(!audit.contains(marker), "{marker} is in {audit}");
    }
}
