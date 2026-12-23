//! Planned actor changes reach the assigned node through its normal console cursor.

use super::*;
use atoll_ops::{
    Risk,
    actors::{Command, PREFIX},
    instances::{CONSOLE_GRANT, NODE_ACCESS, Work},
};
use atoll_pack::{
    compiler::{CompileOptions, Target, compile},
    host::PackHost,
};
use atoll_types::{ContentId, instances::ConsoleReceipt};

const TARGET: Target = Target::Java26_4_1;

// A rig and a mob that stands on it.
fn stage_rig(store: &Store, release: ReleaseId) -> (ContentId, ContentId) {
    let (rig, mob) = (ContentId::generate(), ContentId::generate());
    let source = json!({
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
    });
    let hash = store
        .blobs()
        .put(&serde_json::to_vec(&source).unwrap())
        .unwrap();
    let content = serde_json::from_value(json!({
        "assets":{"demo:actor.bbmodel":hash},
        "entries":[{"id":rig,"key":"demo:actor","schema_version":atoll_content::SCHEMA_VERSION,
            "definition":{"kind":"rig","data":{"model":{"path":"demo:actor.bbmodel","hash":hash}}}},
            {"id":mob,"key":"demo:golem","schema_version":atoll_content::SCHEMA_VERSION,
            "definition":{"kind":"mob","data":{"model":rig,"hitboxes":[],
                "stats":{"max_health":20.0,"movement_speed":0.2,"attack_damage":2.0}}}}]
    }))
    .unwrap();
    let pack = compile(&content, store.blobs(), CompileOptions::new(TARGET)).unwrap();
    assert!(
        pack.manifest.rigs[&rig]
            .nodes
            .iter()
            .any(|node| node.display.is_some())
    );
    PackHost::new(store.clone())
        .stage("local", release, &pack)
        .unwrap();
    (rig, mob)
}

#[tokio::test]
async fn actors_require_a_published_rig_and_queue_only_reviewed_commands() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let release =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let (rig, _) = stage_rig(&host.store, release);
    let staff = host.client(Principal::new("tester", [CONSOLE_GRANT]).authenticated(
        PrincipalKind::Staff,
        TokenId::generate(),
        TestAuthority,
    ));
    let mut target = f.group.clone();
    target["instance_id"] = json!(replica.replica);
    target["generation"] = json!(replica.generation);
    target["actor"] = json!(7);
    let mut spawn = target.clone();
    spawn["release"] = json!(release);
    spawn["rig"] = json!(rig);
    spawn["position"] = json!([1.5, 65., -2.]);
    let mut play = target.clone();
    play["clip"] = json!("wave");

    assert_eq!(
        staff
            .preview("actor.spawn", spawn.clone())
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    let published = PackHost::new(host.store.clone())
        .publish("local", release, TARGET)
        .unwrap();
    for (name, mut input, field, value, code) in [
        (
            "actor.spawn",
            spawn.clone(),
            "rig",
            json!(ContentId::generate()),
            ErrorCode::NotFound,
        ),
        (
            "actor.spawn",
            spawn.clone(),
            "position",
            json!([31_000_000, 0, 0]),
            ErrorCode::InvalidInput,
        ),
        (
            "actor.play",
            play.clone(),
            "clip",
            json!(""),
            ErrorCode::InvalidInput,
        ),
        (
            "actor.remove",
            target.clone(),
            "generation",
            json!(replica.generation + 1),
            ErrorCode::Conflict,
        ),
    ] {
        input[field] = value;
        assert_eq!(
            staff.preview(name, input).await.unwrap_err().code,
            code,
            "{field}"
        );
    }

    let node = f.node.client(&host);
    let mut cursor = f.node.reference();
    cursor["console"] = json!([{
        "instance_id":replica.replica, "generation":replica.generation, "after":0
    }]);
    for (name, input) in [
        ("actor.spawn", spawn),
        ("actor.play", play),
        ("actor.stop", target.clone()),
        ("actor.remove", target),
    ] {
        let descriptor = host.registry.descriptor(name).unwrap();
        assert_eq!(descriptor.risk, Risk::Write);
        assert_eq!(descriptor.capability, CONSOLE_GRANT);
        host.operator().denied(name, input.clone()).await;
        let preview = staff.read(name, input.clone()).await;
        let plan = staff.plan(name, &input).await;
        assert_eq!(preview, json!(plan.impact));
        assert_eq!(
            node.read(NODE_ACCESS, cursor.clone()).await["console"],
            json!([])
        );
        let receipt: ConsoleReceipt =
            serde_json::from_value(staff.apply(name, input, &plan).await.unwrap()).unwrap();
        assert_eq!(receipt.instance_id.to_string(), replica.replica);
        assert_eq!(receipt.generation, replica.generation);
        assert_eq!(
            receipt.sequence,
            cursor["console"][0]["after"].as_u64().unwrap() + 1
        );
        let work: Work =
            serde_json::from_value(node.read(NODE_ACCESS, cursor.clone()).await).unwrap();
        assert_eq!(work.console.len(), 1);
        let delivery = &work.console[0];
        assert_eq!(delivery.instance_id, receipt.instance_id);
        assert_eq!(delivery.queued.generation, receipt.generation);
        assert_eq!(delivery.queued.sequence, receipt.sequence);
        let command = delivery.queued.command.strip_prefix(PREFIX).unwrap();
        let command: Command = serde_json::from_str(command).unwrap();
        match (name, command) {
            ("actor.spawn", Command::Spawn(7, pin, id, registry, position)) => {
                assert_eq!((pin, id, registry), (release, rig, published.registry));
                assert_eq!(position, [1.5, 65., -2.]);
            }
            ("actor.play", Command::Play { actor: 7, clip }) => assert_eq!(clip, "wave"),
            ("actor.stop", Command::Stop { actor: 7 })
            | ("actor.remove", Command::Remove { actor: 7 }) => {}
            _ => panic!("unexpected command for {name}"),
        }
        cursor["console"][0]["after"] = json!(receipt.sequence);
    }
}

#[tokio::test]
async fn mobs_require_a_published_definition_and_reach_the_node_once_approved() {
    use atoll_ops::mob_live::{Command, PREFIX};

    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let release =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let (rig, mob) = stage_rig(&host.store, release);
    let client = |grants: &[&str]| {
        let principal = Principal::new("tester", grants.iter().copied());
        host.client(principal.authenticated(
            PrincipalKind::Staff,
            TokenId::generate(),
            TestAuthority,
        ))
    };
    let staff = client(&[CONSOLE_GRANT, "ops.production"]);
    let mut target = f.group.clone();
    target["instance_id"] = json!(replica.replica);
    target["generation"] = json!(replica.generation);
    // The final removal needs more than the console.
    let console = client(&[CONSOLE_GRANT]);
    let plan = console.plan("mob.clear", &target).await;
    let refused = console.apply("mob.clear", target.clone(), &plan).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Forbidden);
    let mut spawn = target.clone();
    spawn["release"] = json!(release);
    spawn["mob"] = json!(mob);
    spawn["position"] = json!([1.5, 65., -2.]);
    let refused = async |field: &str, value: Value| {
        let mut input = spawn.clone();
        input[field] = value;
        staff.preview("mob.spawn", input).await.unwrap_err().code
    };
    assert_eq!(refused("yaw", json!(0)).await, ErrorCode::NotFound);
    let published = PackHost::new(host.store.clone())
        .publish("local", release, TARGET)
        .unwrap();
    // The rig is released, but it is no mob.
    assert_eq!(refused("mob", json!(rig)).await, ErrorCode::NotFound);
    assert_eq!(refused("yaw", json!(181)).await, ErrorCode::InvalidInput);
    let far = json!([31_000_000, 0, 0]);
    assert_eq!(refused("position", far).await, ErrorCode::InvalidInput);
    let old = json!(replica.generation + 1);
    assert_eq!(refused("generation", old).await, ErrorCode::Conflict);

    let node = f.node.client(&host);
    let mut cursor = f.node.reference();
    cursor["console"] = json!([{
        "instance_id":replica.replica, "generation":replica.generation, "after":0
    }]);
    spawn["yaw"] = json!(-90);
    let place = [1.5, 65., -2.];
    for (name, input, expected) in [
        (
            "mob.spawn",
            spawn.clone(),
            Command::Spawn(release, mob, published.registry, place, -90),
        ),
        ("mob.clear", target.clone(), Command::Clear(None)),
    ] {
        let descriptor = host.registry.descriptor(name).unwrap();
        let risk = match expected {
            Command::Spawn(..) => Risk::Write,
            Command::Clear(_) => Risk::Destructive,
        };
        assert_eq!(descriptor.risk, risk);
        assert_eq!(descriptor.capability, CONSOLE_GRANT);
        host.operator().denied(name, input.clone()).await;
        let plan = staff.plan(name, &input).await;
        assert_eq!(
            node.read(NODE_ACCESS, cursor.clone()).await["console"],
            json!([])
        );
        let receipt: ConsoleReceipt =
            serde_json::from_value(staff.apply(name, input, &plan).await.unwrap()).unwrap();
        let work: Work =
            serde_json::from_value(node.read(NODE_ACCESS, cursor.clone()).await).unwrap();
        let [delivery] = &work.console[..] else {
            panic!("expected one line")
        };
        let command = delivery.queued.command.strip_prefix(PREFIX).unwrap();
        assert_eq!(serde_json::from_str::<Command>(command).unwrap(), expected);
        cursor["console"][0]["after"] = json!(receipt.sequence);
    }

    // Before anything is removed, the plan says how many mobs that are.
    let unknown = staff.plan("mob.clear", &target).await.impact;
    assert_eq!(unknown.changes["mobs"], Value::Null);
    let snapshot = f.node.poll(&host).await;
    let mut heartbeat = f.node.ready_heartbeat(&snapshot);
    let gone = ContentId::generate();
    heartbeat["instances"][0]["runtime"]["mobs"] = json!({
        mob.to_string(): {"live": 3, "saved": 0},
        gone.to_string(): {"live": 0, "saved": 2},
    });
    node.change(control::NODE_HEARTBEAT, heartbeat.clone())
        .await;
    for (kind, live, saved) in [(Some(mob), 3, 0), (Some(gone), 0, 2), (None, 3, 2)] {
        let mut input = target.clone();
        input["mob"] = json!(kind);
        let impact = staff.plan("mob.clear", &input).await.impact;
        assert_eq!(
            impact.changes["mobs"],
            json!({"live": live, "saved": saved})
        );
        assert!(impact.approvals.contains(&"ops.production".to_owned()));
        assert!(
            impact
                .recovery
                .iter()
                .any(|text| text.contains("do not come back"))
        );
    }

    // The number is only shown. The plan stays valid when a mob dies.
    let plan = staff.plan("mob.clear", &target).await;
    heartbeat["instances"][0]["runtime"]["mobs"][mob.to_string()]["live"] = json!(1);
    node.change(control::NODE_HEARTBEAT, heartbeat).await;
    let now = staff.plan("mob.clear", &target).await.impact;
    assert_eq!(now.changes["mobs"], json!({"live": 1, "saved": 2}));
    let mut other = target.clone();
    other["mob"] = json!(mob);
    let refused = staff.apply("mob.clear", other, &plan).await;
    assert_eq!(refused.unwrap_err().code, ErrorCode::Conflict);
    staff.apply("mob.clear", target, &plan).await.unwrap();
}
