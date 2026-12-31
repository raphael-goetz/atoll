//! Exercise the real check, release, managed projection, cache, game inputs
//! and service grant with the same authored IDs.

use super::tests::{author, publish, reviewed_world};
use super::*;
use atoll_game_sdk::steps::Guest;
use atoll_kraken::{
    DraftEdit, Schema,
    builtin::{GAME, MAP, MapImport, REWARD},
    client::{Boundary as Gate, Cache, Client},
    distribution::{ClientMessage, ConsumerKind, EntryRule, Grant, Phase, ServerMessage},
    history::Attribution,
    parts::PartTypes,
};
use atoll_part::Kind;
use atoll_types::AccountId;
use std::{path::Path, sync::Arc};

// Use the SDK's generated lifecycle signature. The guest sees only its
// string input, without any access to the store or the host's View.
struct Route;

impl Guest for Route {
    fn start(name: String, settings: String) -> Result<(), String> {
        #[derive(serde::Deserialize)]
        struct Step {
            id: String,
            map: String,
            place: Option<String>,
        }
        assert_eq!(name, "start");
        let wire: Value = serde_json::from_str(&settings).map_err(|e| e.to_string())?;
        let entries = &wire["entries"];
        let root = &entries[wire["root"]["id"].as_str().ok_or("Missing route ID")?];
        assert_eq!(root["revision"], wire["root"]["revision"]);
        let steps: Vec<Step> =
            serde_json::from_value(root["payload"]["steps"].clone()).map_err(|e| e.to_string())?;
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].id, "harbour");
        for (step, key) in steps
            .iter()
            .zip(["test:harbour", "test:first", "test:harbour"])
        {
            assert_eq!(entries[&step.map]["key"], key);
        }
        let place = &entries[steps[2].place.as_ref().ok_or("Missing final place")?];
        assert_eq!(place["payload"]["map"], steps[2].map);
        assert_eq!(place["payload"]["marker"], "beacon");
        Ok(())
    }

    fn invoke(_: String, arguments: String) -> Result<String, String> {
        Ok(arguments)
    }

    fn finish(_: String) -> Result<(), String> {
        Ok(())
    }
}

#[tokio::test]
async fn reordered_steps_reach_two_servers_a_match_and_only_the_authorized_service()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path().join("control"))?;
    let network = NetworkId::generate();
    let cms = author(&store, network);
    let catalog = BindingCatalog::default();
    cms.register_builtins(&catalog)?;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let part = atoll_part::check(&folder).unwrap();
    let types = PartTypes::prepare([(&part.manifest, &part.documents)])?;
    let account = AccountId::generate();
    store.write(|tx| Ok(types.install(tx, &cms, Attribution::account(account))?))?;
    let service = &part
        .manifest
        .provide
        .iter()
        .find(|(_, item)| matches!(item.kind, Kind::Service { .. }))
        .unwrap()
        .1
        .kind;
    let world = reviewed_world(&store, network);
    let map = |name: &str| {
        cms.import_map(
            "reviewer",
            world.candidate.map,
            world.id,
            MapImport::New(name.parse().unwrap()),
        )
    };
    let first = map("test:first")?;
    let last = map("test:last")?;
    let fixture: Value =
        serde_json::from_slice(&std::fs::read(folder.join("tests/lighthouse.json"))?)?;
    let reward = cms.create("test:reward".parse()?, REWARD, 1, fixture["reward"].clone())?;
    let place = cms.create(
        "test:place".parse()?,
        "trail.place",
        1,
        json!({"map":last.id,"marker":"beacon"}),
    )?;
    let unused_place = cms.create(
        "test:other".parse()?,
        "trail.place",
        1,
        json!({"map":last.id,"marker":"other"}),
    )?;
    cms.register_schema(Schema::new("other.notes", 1, json!({"type":"object"})))?;
    let private = cms.create("test:notes".parse()?, "other.notes", 1, json!({}))?;
    let mut payload = fixture["quest"].clone();
    payload["reward"] = json!(reward.id);
    payload["steps"][0]["map"] = json!(first.id);
    payload["steps"][1]["map"] = json!(last.id);
    payload["steps"][1]["place"] = json!(place.id);
    payload["steps"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!({"id":"harbour","condition":"win","map":last.id}));
    let quest = cms.create("test:trip".parse()?, "trail.quest", 1, payload.clone())?;
    let initial = publish(
        &cms,
        &[quest.clone(), private.clone(), unused_place.clone()],
    );
    let (_, empty) = project(&cms, "default", &initial, &Requests::default())?;
    assert!(!empty.entries.contains_key(&quest.id));

    let config = store.blobs().put(b"[content]\ntypes = ['trail.quest']")?;
    let requests = Requests::load(&store, config)?;
    let mut clients = Vec::new();
    for consumer in ["one", "two"] {
        let (_, snapshot) = project(&cms, consumer, &initial, &requests)?;
        assert!(!snapshot.entries.contains_key(&private.id));
        assert!(!snapshot.entries.contains_key(&unused_place.id));
        let mut compiler = Compiler::server(&catalog)?;
        compiler.require_type("trail.quest")?;
        let hello = requests.grant(&compiler, consumer, &initial).hello();
        let mut client = Client::open(
            Cache::open(dir.path().join(consumer))?,
            hello,
            snapshot.cursor.projection,
            Arc::new(compiler),
        )
        .await?;
        client.receive(ServerMessage::Snapshot(snapshot)).await?;
        client.activate(initial.generation, 1, Gate::NextMatch, &BTreeSet::new())?;
        clients.push((consumer, client));
    }
    let old = clients[0].1.view().unwrap();
    payload["steps"].as_array_mut().unwrap().swap(0, 1);
    let mut wrong = payload.clone();
    wrong["steps"][2]["map"] = json!(place.id);
    let error = cms.update(quest.id, 1, 1, wrong).unwrap_err();
    assert!(error.message.contains("Step 3, the map"), "{error}");
    let changed = cms.update(quest.id, 1, 1, payload)?;
    let renamed = cms.rename(last.id, 1, "test:harbour".parse()?)?;
    let live = publish(&cms, &[changed.clone(), renamed.clone()]);
    let game = Kind::Game {
        settings: "trail.quest".into(),
        functions: BTreeMap::new(),
        start: "start".into(),
        end: "finish".into(),
        capabilities: BTreeSet::new(),
    };
    for (consumer, client) in &mut clients {
        let (_, snapshot) = project(&cms, consumer, &live, &requests)?;
        client.receive(ServerMessage::Snapshot(snapshot)).await?;
        client.activate(live.generation, 2, Gate::NextMatch, &BTreeSet::new())?;
        let view = client.view().unwrap();
        assert_eq!(view.get::<Value>(quest.id), Some(&changed.payload));
        assert_eq!(view.definitions("trail.quest").count(), 1);
        assert!(view.pin(quest.reference(), "trail.quest").is_err());
        let pins = view.game_settings(&game, changed.reference())?;
        assert_eq!(pins.release, live.release);
        assert_eq!(pins.entries.len(), 5);
        let Kind::Game { start, .. } = &game else {
            unreachable!()
        };
        Route::start(start.clone(), pins.settings_json()?)?;
        for (index, expected) in [&renamed, &first, &renamed].into_iter().enumerate() {
            assert_eq!(
                pins.target(quest.id, &format!("/steps/{index}/map")),
                Some(expected)
            );
        }
        assert_eq!(pins.target(quest.id, "/steps/2/place"), Some(&place));
        assert_eq!(pins.target(place.id, "/map"), Some(&renamed));
        assert_eq!(pins.target(quest.id, "/reward"), Some(&reward));
    }
    assert_eq!(
        old.pin(quest.reference(), "trail.quest")?
            .target(quest.id, "/steps/0/map"),
        Some(&first)
    );
    assert_eq!(old.definition(last.id), Some(&last));

    let restricted = Grant::new("service", ConsumerKind::Server, "dev")
        .allow_schema("trail.quest")
        .allow_schema(REWARD)
        .allow_schema(MAP);
    let read = |grant: &Grant| {
        grant.service_definitions(
            &cms,
            live.release,
            changed.reference(),
            "trail.quest",
            service,
        )
    };
    assert_eq!(read(&restricted).unwrap_err().code, ErrorCode::Forbidden);
    let partial = restricted.clone().allow(EntryRule {
        schema: "trail.place".into(),
        fields: ["/map".to_owned()].into(),
        ..Default::default()
    });
    assert_eq!(read(&partial).unwrap_err().code, ErrorCode::Forbidden);
    let allowed = restricted.allow_schema("trail.place");
    let delivered = read(&allowed)?;
    assert_eq!(delivered.len(), 5);
    assert!(
        delivered
            .iter()
            .any(|row| row.id == renamed.id.to_string() && row.revision == "2")
    );
    allowed.revoke();
    assert_eq!(read(&allowed).unwrap_err().code, ErrorCode::Forbidden);

    // Independent game references request the same closure without a template request.
    let game = cms.create("test:game".parse()?, GAME, atoll_kraken::builtin::GAME_VERSION, json!({
        "component": first.payload["component"], "players":{"min":1,"max":1},
        "map":{"id":first.id, "revision":1, "regions":[], "spawns":{"s1":{"purpose":"start","team":null}}},
        "initial_phase":"ready","phases":{"ready":[]},
        "settings_schema":{"route":{"kind":"reference","target":"trail.quest"}},
        "settings":{"route":quest.id}
    }))?;
    let published = publish(&cms, std::slice::from_ref(&game));
    let (_, snap) = project(&cms, "default", &published, &Requests::default())?;
    assert_eq!(snap.entries.get(&changed.id), Some(&changed));
    assert!(!snap.entries.contains_key(&unused_place.id));

    let draft = cms.create_draft("dev", "Remove the route", account)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Remove(game.id), DraftEdit::Remove(quest.id)],
    )?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let missing = cms.publish(draft.id, candidate.digest, account)?;
    for (consumer, client) in &mut clients {
        assert!(
            project(&cms, consumer, &missing, &requests)
                .unwrap_err()
                .message
                .contains("trail.quest")
        );
        let grant = requests.grant(&Compiler::server(&catalog)?, consumer, &missing);
        let snapshot = grant.pinned(&cms, &grant.hello(), missing.release)?;
        let replies = client.receive(ServerMessage::Snapshot(snapshot)).await?;
        assert!(replies.iter().any(|msg| matches!(msg,ClientMessage::Ack(ack) if matches!(&ack.phase,Phase::Rejected(e) if e.message.contains("trail.quest")))));
        assert_eq!(client.view().unwrap().release(), Some(live.release));
    }
    Ok(())
}
