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

fn stage_rig(store: &Store, release: ReleaseId) -> ContentId {
    let rig = ContentId::generate();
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
            "definition":{"kind":"rig","data":{"model":{"path":"demo:actor.bbmodel","hash":hash}}}}]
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
    rig
}

#[tokio::test]
async fn actors_require_a_published_rig_and_queue_only_reviewed_commands() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::open(&dir);
    let f = Fixture::create(&host).await;
    let replica = f.ready_replica(&host).await;
    let release =
        serde_json::from_value(f.template["manifest"]["content_release"].clone()).unwrap();
    let rig = stage_rig(&host.store, release);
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
