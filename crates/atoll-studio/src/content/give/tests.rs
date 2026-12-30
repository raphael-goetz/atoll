//! The form against a real host: an item and two blocks are published, a
//! group follows the environment and a stand-in node reports its server.
#![allow(clippy::unwrap_used, reason = "test fixtures")]

use std::{rc::Rc, time::Duration};

use atoll_api::Limits;
use atoll_auth::{Authenticator, players::Subject};
use atoll_kraken::{BuildOutput, Kraken};
use atoll_ops::{
    AuditEvent, AuditSink, Authority, Call, Context, Mode, Plan, Principal, PrincipalKind,
    Registry, WriteServices, control as nodes, follow::follow_content, instances::NODE_ACCESS,
    item_delivery::DeliveryCommand,
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{
    InstanceId, Scope, TokenId,
    players::{Destination, Profile},
};
use dioxus_history::{History, MemoryHistory};

use super::*;
use crate::{
    library::{Source, send},
    route_tests::{change, interact, serve_raw, settle},
};

async fn expand(dom: &mut VirtualDom) {
    let html = settle(dom, "the in-game button", |html| {
        html.contains("Give it to me in the game")
    })
    .await;
    assert!(!html.contains("ce-give-send"));
    interact(dom, "ce-give", None);
}

async fn open(base: &Client, path: &str, expected: &[&str]) {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base.clone());
    dom.rebuild_in_place();
    expand(&mut dom).await;
    settle(&mut dom, "the way to try this in game", |html| {
        expected.iter().all(|text| html.contains(text))
    })
    .await;
}

#[test]
fn a_request_names_the_running_generation_the_player_and_one_stack() {
    let server = Server {
        label: "hub".into(),
        deployment: json!({"network_id":"n","group_id":"g","instance_id":"i","generation":3,"release":"r"}),
        item: "coin".into(),
        limit: 8,
    };
    let player = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    assert_eq!(
        request(&server, player, 8),
        json!({"network_id":"n","group_id":"g","instance_id":"i","generation":3,"release":"r",
            "player":"00000000-0000-4000-8000-000000000001","id":"coin","count":8})
    );
}

#[test]
fn the_chosen_server_stays_chosen_when_the_list_changes() {
    let server = |instance: &str| Server {
        label: instance.into(),
        deployment: json!({ "instance_id": instance }),
        item: "coin".into(),
        limit: 8,
    };
    let list = [server("new"), server("first"), server("second")];
    let label = |list: &[Server], id: &str| chosen(list, id).map(|s| s.label.clone());
    assert_eq!(label(&list, "second").as_deref(), Some("second"));
    assert_eq!(label(&list[1..], "second").as_deref(), Some("second"));
    assert_eq!(label(&list, "").as_deref(), Some("new"));
    assert_eq!(label(&list, "stopped").as_deref(), Some("new"));
    assert_eq!(label(&[], "second"), None);
}

#[test]
fn every_blocked_group_keeps_its_own_reason_and_none_is_blamed_on_an_entry() {
    let group = |name: &str, follow: &str, release: &str, message: &str| {
        json!({"name": name, "content": {"follow": follow, "blocked":
            {"release": release, "message": message, "retrying": name == "hub"}}})
    };
    let undone = "The rollout was rolled back. Call group.content.set again to retry this one";
    let writable =
        "The group now has writable worlds. Call group.content.set with accept_replacement";
    let groups = [
        group("hub", "dev", "r2", undone),
        group("survival", "production", "r1", writable),
        group("old", "dev", "r0", "About an earlier release"),
        group(
            "other",
            "staging",
            "r2",
            "Follows an environment without the entry",
        ),
        json!({"name": "slow", "content": {"follow": "dev"}}),
    ];
    let active = BTreeMap::from([
        ("dev".to_owned(), "r2".to_owned()),
        ("production".to_owned(), "r1".to_owned()),
    ]);
    let (found, names) = blocked(groups.iter(), &active);
    assert_eq!(names, ["hub", "survival", "old", "slow"]);
    let reasons: Vec<_> = found
        .iter()
        .map(|b| (b.group.as_str(), b.message.as_str(), b.retrying))
        .collect();
    assert_eq!(
        reasons,
        [("hub", undone, true), ("survival", writable, false)]
    );

    let html = dioxus::ssr::render_element(rsx! {
        Reasons { groups: found, noun: "item", network: None }
    });
    for part in [
        undone,
        writable,
        "hub cannot load this version",
        "survival cannot load this version",
        "If the message is about the pack",
        "Check the pack in Development",
        "Check the pack in Live",
    ] {
        assert!(html.contains(part), "{part} is not in {html}");
    }
    assert!(!html.contains("publish again"));
}

#[test]
fn the_amount_stays_within_one_stack() {
    assert_eq!(amount(" 8 ", 8), Some(8));
    for refused in ["", "0", "9", "-1", "1.5", "300"] {
        assert_eq!(amount(refused, 8), None, "{refused}");
    }
}

#[test]
fn every_reported_result_has_a_sentence_and_unknown_keeps_waiting() {
    assert!(matches!(outcome("delivered"), Some(Answer::Good(_))));
    for status in ["offline", "inventory_full", "rejected", "unavailable"] {
        assert!(
            matches!(outcome(status), Some(Answer::Refused(_))),
            "{status}"
        );
    }
    assert_eq!(outcome("unknown"), None);
}

#[test]
fn only_an_answer_that_is_lost_or_unreadable_leaves_the_outcome_open() {
    let after = |code, message: &str, retryable| {
        let mut error = ApiError::new(code, message);
        error.retryable = retryable;
        uncertain(error).message
    };
    let arriving = "The player has not arrived on this instance yet. Try again in a moment";
    for (code, message) in [
        (ErrorCode::Conflict, arriving),
        (ErrorCode::RateLimited, "Request limit exceeded"),
        (ErrorCode::InvalidInput, "Use 1 to 8 items"),
        (ErrorCode::Unauthorized, "Sign in again"),
    ] {
        for retryable in [false, true] {
            assert_eq!(after(code, message, retryable), message);
        }
    }
    let open =
        " The item may have been given. Look in the player's inventory before you give it again.";
    assert_eq!(
        after(ErrorCode::Unavailable, "API connection unavailable", true),
        format!("API connection unavailable.{open}")
    );
    assert_eq!(
        after(ErrorCode::Internal, "Unexpected API response.", false),
        format!("Unexpected API response.{open}")
    );
}

struct Trusted;

impl Authority for Trusted {
    fn check(&self, _: &Principal, _: &str, _: Option<&WriteTx>) -> Result<(), ApiError> {
        Ok(())
    }
}

impl AuditSink for Trusted {
    fn record(&self, _: &mut WriteTx, _: &AuditEvent<'_>) -> Result<(), ApiError> {
        Ok(())
    }
}

/// The parts of an installation that Studio does not play: the content
/// controller and one node with a running server.
pub(crate) struct Machine {
    registry: Registry,
    store: Store,
    network: NetworkId,
    credential: TokenId,
    node: Value,
}

impl Machine {
    /// A machine with one empty lobby group, and the ID of that group.
    pub(crate) async fn new(base: &Client, store: &Store, n: NetworkId) -> (Self, Value) {
        let small = json!({"cpu_millis":200,"memory_mib":256});
        let credential = TokenId::generate();
        change(
            base,
            "environment.create",
            json!({"network_id":n,"name":"dev"}),
        )
        .await;
        let node = change(
            base,
            "node.register",
            json!({"network_id":n,"name":"local","credential_id":credential,
                "capacity":{"cpu_millis":4000,"memory_mib":4096},"ports":[{"first":27000,"last":27009}]}),
        )
        .await;
        let template = change(
            base,
            "template.create",
            json!({"network_id":n,"name":"hub"}),
        )
        .await;
        change(
            base,
            "template.publish",
            json!({"network_id":n,"template_id":template["id"],"manifest":{
                "runtime_digest":store.blobs().put(b"runtime").unwrap(),
                "configuration":store.blobs().put(b"[server]").unwrap(),
                "protocol":779,"distro":"lobby","capacity":{"players":20},
                "resources":{"steady":small,"startup":small}
            }}),
        )
        .await;
        let group = change(
            base,
            "group.create",
            json!({"network_id":n,"name":"hub","environment":"dev","kind":"lobby",
                "template_id":template["id"],"revision":1,"policy":{"fixed":{"replicas":0}}}),
        )
        .await;
        let mut registry = Registry::standard().unwrap();
        nodes::register(&mut registry).unwrap();
        let machine = Self {
            registry,
            store: store.clone(),
            network: n,
            credential,
            node: node["id"].clone(),
        };
        (machine, group["id"].clone())
    }

    fn context(&self, principal: Principal) -> Context {
        Context::new(principal).with_service(WriteServices::new(self.store.clone(), Trusted))
    }

    fn reference(&self) -> Value {
        json!({"network_id": self.network, "node_id": self.node})
    }

    /// One read, or with `apply` a planned and applied change of the node.
    async fn call(&self, name: &str, input: Value, apply: bool) -> Value {
        let mut principal = Principal::new("issuer", [nodes::NODE_ASSIGNMENTS, nodes::NODE_REPORT])
            .authenticated(PrincipalKind::Node, self.credential, Trusted);
        principal.scope = format!("network:{}", self.network);
        let ctx = self.context(principal);
        let mut call = Call {
            input,
            ..Call::default()
        };
        if !apply {
            return self.registry.dispatch(&ctx, name, call).await.unwrap();
        }
        call.mode = Mode::Plan;
        let plan = self
            .registry
            .dispatch(&ctx.fresh(), name, call.clone())
            .await
            .unwrap();
        let plan: Plan = serde_json::from_value(plan).unwrap();
        call.mode = Mode::Apply;
        call.plan_id = Some(plan.plan_id);
        let ctx = ctx.fresh().with_approval(&plan, &ctx.principal);
        self.registry.dispatch(&ctx, name, call).await.unwrap()
    }

    /// One pass of the controller that moves groups to a new release.
    /// Returns how many groups could not follow.
    pub(crate) async fn follow(&self) -> usize {
        let ctx = self.context(Principal::new("rollout-controller", ["network.write"]));
        follow_content(&self.registry, &ctx).await.unwrap().len()
    }

    async fn poll(&self) -> Value {
        self.call(nodes::NODE_ASSIGNMENTS, self.reference(), false)
            .await
    }

    pub(crate) async fn heartbeat(&self, instances: Value) {
        let mut sample = self.reference();
        for (field, value) in [
            ("generation", self.poll().await["generation"].clone()),
            ("architecture", json!("aarch64")),
            ("labels", json!([])),
            ("logical_cpus", json!(4)),
            ("total_memory_bytes", json!(4_000_000_000_u64)),
            ("available_memory_bytes", json!(2_000_000_000)),
            ("available_disk_bytes", json!(10_000)),
            ("cpu_millis", json!(200)),
            ("cached_digests", json!([])),
            ("instances", instances),
        ] {
            sample[field] = value;
        }
        self.call(nodes::NODE_HEARTBEAT, sample, true).await;
    }

    pub(crate) async fn start(&self) -> Value {
        let assignment = self.poll().await["assignments"][0].clone();
        for phase in ["preparing", "starting", "ready"] {
            let mut report = self.reference();
            report["instance_id"] = assignment["id"].clone();
            report["generation"] = assignment["generation"].clone();
            report["phase"] = json!(phase);
            report["reason"] = json!("node_acknowledged");
            self.call(nodes::NODE_REPORT, report, true).await;
        }
        assignment
    }

    /// The server confirms its release and one more capability, which for
    /// items is the build `manifest`.
    pub(crate) async fn serve(&self, assignment: &Value, manifest: &str) {
        self.heartbeat(json!([{
            "instance_id": assignment["id"], "generation": assignment["generation"],
            "live": true, "ready": true, "cpu_millis": 100, "rss_bytes": 512,
            "attempts": 1, "limits_enforced": false,
            "runtime": {
                "phase": "ready", "release": assignment["manifest"]["content_release"],
                "capabilities": ["items", "java", "velocity", manifest],
                "connection_limit": 20, "participant_limit": 20,
                "connections": 0, "participants": 0, "outcome": null,
                "metrics": {
                    "tick_count": 2, "tps_milli": 20_000, "tick_ns": 0, "command_ns": 0,
                    "content_ns": 0, "simulation_ns": 0, "end_event_ns": 0,
                    "scheduling_delay_ns": 0, "missed_deadlines": 0, "command_queue_depth": 0,
                    "players": 0, "participants": 0, "entities": 0, "loaded_chunks": 0,
                    "pending_chunks": null, "outbound_queue_bytes": 0, "rss_bytes": 512,
                    "cpu_time_ms": 0
                }
            }
        }]))
        .await;
    }
}

fn entry(network: NetworkId, schema: &str, id: &Value, draft: &Value) -> String {
    Route::Kraken {
        network: Some(network.to_string()),
        environment: None,
        screen: Some("entry".into()),
        schema: Some(schema.into()),
        version: Some("1".into()),
        entry: id.as_str().map(str::to_owned),
        draft: draft.as_str().map(str::to_owned),
    }
    .to_string()
}

#[tokio::test]
async fn a_published_item_is_offered_refused_and_accepted_on_a_following_server() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 5000,
        ..Limits::default()
    };
    let (base, server, _, _) = serve_raw(&store, limits).await;
    let network = change(
        &base,
        "network.create",
        json!({"name":"give","budget":{"cpu_millis":8000,"memory_mib":8192}}),
    )
    .await;
    let n: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let staff = base.clone().with_scope(Scope::Network(n));
    change(&staff, "kraken.schema.install_packs", json!({})).await;

    // Author one item, a block that it places and a block without an item.
    let model = br#"{"parent":"minecraft:block/stone"}"#.to_vec();
    let size = model.len() as u64;
    let source = Source::Bytes(Rc::new(model));
    let receipt = send(&staff, "asset", "crate.json", size, &source, |_| {})
        .await
        .unwrap();
    let asset = change(
        &staff,
        "asset.register",
        json!({"upload":receipt["upload"],"path":"demo:models/crate.json","used_as":"model"}),
    )
    .await;
    let model = json!({"path":asset["path"],"hash":asset["hash"]});
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Coins"}),
    )
    .await["draft_id"]
        .clone();
    let add = async |expected: u64, key: &str, schema: &str, payload: Value| {
        change(
            &staff,
            "kraken.draft.add",
            json!({"draft_id":draft,"expected":expected,"key":key,"schema":schema,"version":1,"payload":payload}),
        )
        .await["entry_id"]
            .clone()
    };
    let coin = add(
        0,
        "demo:coin",
        "atoll.item",
        json!({"display_name":[{"text":"Coin"}],"material":"minecraft:paper","components":{"max_stack_size":8}}),
    )
    .await;
    let block = json!({"model":model,"carrier":"note_block","collision":"full","hardness":1.0});
    let bare = add(1, "demo:bare", "atoll.block", block.clone()).await;
    let mut placed = block;
    placed["item"] = coin.clone();
    let placed = add(2, "demo:placed", "atoll.block", placed).await;

    // A machine with one empty group.
    let (machine, group) = Machine::new(&base, &store, n).await;

    // Every step before that is named, with the way to it.
    open(
        &base,
        &entry(n, "atoll.item", &Value::Null, &Value::Null),
        &[
            "Save this item, then publish it to try it in the game.",
            "Open the publish page",
        ],
    )
    .await;
    let staged = entry(n, "atoll.item", &coin, &draft);
    open(
        &base,
        &staged,
        &[
            "No server follows your content yet.",
            "/operations/group.content.set",
        ],
    )
    .await;
    change(
        &base,
        "group.content.set",
        json!({"network_id":n,"group_id":group,"follow":"dev"}),
    )
    .await;
    open(
        &base,
        &staged,
        &["Publish this item to Development", "screen=review"],
    )
    .await;
    let requested = change(
        &staff,
        "kraken.review.request",
        json!({"draft_id":draft,"expected":3}),
    )
    .await;
    change(
        &staff,
        "kraken.release.publish",
        json!({"draft_id":draft,"candidate":requested["candidate"]}),
    )
    .await;
    let item = entry(n, "atoll.item", &coin, &Value::Null);
    open(&base, &item, &["hub has not loaded this version yet"]).await;

    // The server starts and confirms the release.
    assert_eq!(machine.follow().await, 0);
    machine.heartbeat(json!([])).await;
    change(
        &base,
        "group.scale",
        json!({"network_id":n,"group_id":group,"replicas":1}),
    )
    .await;
    let assignment = machine.start().await;
    let release = assignment["manifest"]["content_release"].clone();
    let builds: Value = staff.read("pack.list", &json!({})).await.unwrap().output;
    let manifest = builds
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["release"] == release)
        .unwrap()["manifest"]
        .as_str()
        .unwrap()
        .to_owned();
    machine.serve(&assignment, &manifest).await;

    // The block travels as its item. The other one has none.
    open(
        &base,
        &entry(n, "atoll.block", &placed, &Value::Null),
        &["ce-give-send", "One stack holds up to 8."],
    )
    .await;
    open(
        &base,
        &entry(n, "atoll.block", &bare, &Value::Null),
        &["Choose an item that places this block"],
    )
    .await;

    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&item));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base.clone());
    dom.rebuild_in_place();
    expand(&mut dom).await;
    let html = settle(&mut dom, "the form", |html| html.contains("ce-give-send")).await;
    assert!(!html.contains("Missing step"));

    // A name nobody has, then more than one stack.
    interact(&mut dom, "ce-give-player", Some("Nobody"));
    interact(&mut dom, "ce-give-send", None);
    settle(&mut dom, "the unknown player", |html| {
        html.contains("No player named Nobody has joined this network.")
    })
    .await;
    interact(&mut dom, "ce-give-count", Some("9"));
    settle(&mut dom, "the stack limit", |html| {
        html.contains("Enter a whole number from 1 to 8.")
    })
    .await;
    interact(&mut dom, "ce-give-count", Some("8"));

    let player: PlayerId = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    let proxy = InstanceId::generate();
    Authenticator::new(store.clone())
        .player_login(
            Subject { network: n, player },
            Profile {
                name: "Recipient".into(),
                skin: None,
            },
            Destination {
                proxy,
                backend: proxy,
                world: "atoll:holding".into(),
            },
        )
        .unwrap();
    interact(&mut dom, "ce-give-player", Some("Recipient"));

    // The server runs another item build: item.deliver itself refuses.
    let other = blake3::hash(b"another build").to_hex().to_string();
    machine.serve(&assignment, &other).await;
    interact(&mut dom, "ce-give-send", None);
    settle(&mut dom, "the refusal", |html| {
        html.contains("does not confirm this item release")
    })
    .await;

    machine.serve(&assignment, &manifest).await;
    interact(&mut dom, "ce-give-send", None);
    let html = settle(&mut dom, "the accepted answer", |html| {
        html.contains("Accepted and queued.")
    })
    .await;
    assert!(!html.contains("does not confirm this item release"));

    // The form still waits for the server's answer. A second press, which
    // would be a second stack, queues nothing.
    interact(&mut dom, "ce-give", None);
    interact(&mut dom, "ce-give", None);
    assert!(dioxus::ssr::render(&dom).contains("Accepted and queued."));
    interact(&mut dom, "ce-give-send", None);
    let again = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    });
    assert!(again.await.is_err());
    let html = dioxus::ssr::render(&dom);
    let button = html.split("<button").find(|b| b.contains("ce-give-send"));
    let tag = button.and_then(|b| b.split('>').next()).unwrap();
    assert!(tag.contains(r#"aria-disabled="true""#), "{tag}");
    let check = html.split('<').find(|tag| tag.contains("ce-give-refresh"));
    assert!(check.unwrap().contains(" disabled"), "{check:?}");

    // Exactly the one accepted request waits for the node.
    let mut exchange = machine.reference();
    exchange["console"] = json!([{
        "instance_id": assignment["id"], "generation": assignment["generation"], "after": 0
    }]);
    let work = machine.call(NODE_ACCESS, exchange, false).await;
    let commands = work["console"].as_array().unwrap();
    assert_eq!(commands.len(), 1, "{commands:?}");
    let grant = DeliveryCommand::parse(commands[0]["command"].as_str().unwrap()).unwrap();
    assert_eq!((grant.player, grant.count), (player, 8));
    assert_eq!(json!(grant.id), coin);

    a_plan_on_the_models_page_is_fixed_until_it_ends(&base, n, &assignment).await;

    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&item));
    let mut unsent = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base.clone());
    unsent.rebuild_in_place();
    expand(&mut unsent).await;
    settle(&mut unsent, "another delivery", |html| {
        html.contains("ce-give-send")
    })
    .await;
    interact(&mut unsent, "ce-give-player", Some("Recipient"));
    interact(&mut unsent, "ce-give-count", Some("6"));

    // A release that no pack can be built from never reaches the server. The
    // editor says so instead of asking to wait. The review request refuses
    // such a draft, so this one comes from before that check.
    let model = br#"{"parent":"minecraft:block/cube_all","textures":{"all":"demo:block/none"}}"#;
    let source = Source::Bytes(Rc::new(model.to_vec()));
    let receipt = send(
        &staff,
        "asset",
        "none.json",
        model.len() as u64,
        &source,
        |_| {},
    )
    .await
    .unwrap();
    let asset = change(
        &staff,
        "asset.register",
        json!({"upload":receipt["upload"],"path":"demo:models/none.json","used_as":"model"}),
    )
    .await;
    let draft = change(
        &staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"Broken"}),
    )
    .await["draft_id"]
        .clone();
    let broken = change(
        &staff,
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":0,"key":"demo:broken","schema":"atoll.block","version":1,
            "payload":{"model":{"path":asset["path"],"hash":asset["hash"]},"item":null,
                "carrier":"note_block","collision":"full","hardness":1.0}}),
    )
    .await["entry_id"]
        .clone();
    let id = serde_json::from_value(draft.clone()).unwrap();
    let cms = Kraken::new(store.clone(), n);
    let unchecked = cms
        .submit_with(id, 1, |_| Ok(BuildOutput::default()))
        .unwrap();
    let author = cms.draft(id).unwrap().author;
    cms.publish(id, unchecked.digest, author).unwrap();
    assert_eq!(machine.follow().await, 1);
    open(
        &base,
        &entry(n, "atoll.block", &broken, &Value::Null),
        &[
            "This block is published, but hub cannot load this version.",
            "Pack validation failed. Check the release for diagnostics.",
            "screen=packs",
            "The asset library has no texture demo:block/none.",
        ],
    )
    .await;
    server.abort();
    let _ = server.await;
    interact(&mut unsent, "ce-give-refresh", None);
    let stale = settle(&mut unsent, "the retained player and amount", |html| {
        html.contains("Couldn’t refresh")
    })
    .await;
    assert!(stale.contains("Recipient") && stale.contains(r#"value="6""#));
    assert!(
        stale
            .split('<')
            .any(|tag| tag.contains("ce-give-send") && tag.contains(" disabled"))
    );
}

/// The shared dialog generates its own IDs. Select its destructive action,
/// rather than assuming an element number or the order of the buttons.
fn confirm_removal(dom: &mut VirtualDom) {
    use dioxus::dioxus_core::{AttributeValue, DynamicNode, ElementId, VNode};
    use dioxus_html::{PlatformEventData, SerializedMouseData};
    fn find(dom: &VirtualDom, node: &VNode) -> Option<ElementId> {
        for (index, attrs) in node.dynamic_attrs.iter().enumerate() {
            if attrs.iter().any(|a| {
                a.name == "data-variant"
                    && matches!(&a.value,AttributeValue::Text(v) if v=="destructive")
            }) {
                return node.mounted_dynamic_attribute(index, dom);
            }
        }
        node.dynamic_nodes
            .iter()
            .enumerate()
            .find_map(|(i, child)| match child {
                DynamicNode::Component(c) => {
                    find(dom, c.mounted_scope(i, node, dom)?.try_root_node()?)
                }
                DynamicNode::Fragment(children) => children.iter().find_map(|n| find(dom, n)),
                _ => None,
            })
    }
    let target = find(dom, dom.base_scope().root_node()).unwrap();
    let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
    dom.runtime().handle_event(
        "click",
        Event::new(Rc::new(data) as Rc<dyn std::any::Any>, true),
        target,
    );
    dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
}

/// The confirmation says what it does, and nothing on the page can change it.
async fn a_plan_on_the_models_page_is_fixed_until_it_ends(
    base: &Client,
    network: NetworkId,
    assignment: &Value,
) {
    let path = screen(Some(network), "dev".into(), "models");
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(base.clone());
    dom.rebuild_in_place();
    let initial = settle(&mut dom, "the Models page", |html| {
        html.contains("ce-game-preview")
    })
    .await;
    assert!(!initial.contains("ce-actor-remove"));
    interact(&mut dom, "ce-game-preview", None);
    settle(&mut dom, "the available servers", |html| {
        html.contains("ce-actor-remove") && html.contains("ce-server-kind")
    })
    .await;
    let locked = |html: &str, id: &str| {
        let needle = format!(r#"id="{id}""#);
        let tag = html.split('<').find(|tag| tag.contains(&needle)).unwrap();
        tag.split('>').next().unwrap().contains("disabled")
    };
    let instance = text(&assignment["id"]);
    interact(&mut dom, "ce-server-kind", Some(&instance));
    interact(&mut dom, "ce-game-preview", None);
    interact(&mut dom, "ce-game-preview", None);
    interact(&mut dom, "ce-actor-remove", None);
    let html = settle(&mut dom, "the plan", |html| {
        html.contains("What will happen")
            && html.contains("Remove actor 1 from this server.")
            && html.contains("hub")
            && !html.contains("hub 1")
    })
    .await;
    for id in ["ce-group", "ce-instance", "ce-position", "ce-mob"] {
        assert!(locked(&html, id), "{id} can change under the plan");
    }
    confirm_removal(&mut dom);
    assert!(dioxus::ssr::render(&dom).contains("Sending…"));
    let html = settle(&mut dom, "the queued order", |html| {
        html.contains("Request sent.")
    })
    .await;
    assert!(!locked(&html, "ce-group") && !locked(&html, "ce-mob"));
}
