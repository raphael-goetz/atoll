//! A record that belongs to an entry and to no player, like the stock of a
//! shop. It is there for longer than one publication of its entry.

use atoll_types::Timestamp;

use super::*;

/// The quests with one record for all players. A click takes it away.
fn shared(mut files: Files) -> anyhow::Result<Files> {
    files.remove("part.lock");
    let header = r#"
format = 1
id = "trail.beacon_quests"
version = "1.0.0"
host = "^1"
rights = ["content.read", "cms.write", "cms.review", "content.publish", "interactions.read", "messages.send"]
words = [{ name="accept", label="Take it", entry="trail.quest" }]
provide = [
    { kind="type", id="trail.quest", file="types/quest.json" },
    { kind="type", id="trail.place", file="types/place.json" },
    { kind="state", id="trail.progress", file="types/progress.json", retention_days=180,
      key=[{name="quest", kind="entry", definition="trail.quest"}] },
    { kind="service", id="trail.quests", file="components/quests.wasm",
      definitions=["trail.quest", "trail.place", "atoll.map", "atoll.reward"],
      functions={
        overview={
            outputs={look="atoll.text", name="atoll.text", done="atoll.number", of="atoll.number"},
            reads={progress={state="trail.progress", key={quest="list.entry"}}}
        },
        reset={
            inputs={event="atoll.delivery"}, outputs={reset="atoll.boolean"},
            reads={progress={state="trail.progress", key={quest="event.entry"}}},
            effects=["atoll.change", "atoll.notify"]
        }
      }
    },
    { kind="recipe", id="trail.accept", file="recipes/accept.json" },
    { kind="list", id="trail.quest_list", file="lists/quests.json" },
    { kind="texts", id="trail.messages", file="texts/en.json" }
]
"#;
    let accept = json!({
        "version":1,
        "on":{"event":"atoll.interaction.accepted", "version":1, "word":"accept"},
        "inputs":{"event":"atoll.delivery"}, "outputs":{},
        "steps":[{"id":"take", "uses":"trail.quests.reset"}],
        "connections":[{"id":"in", "from":"input.event", "to":"take.event"}]
    });
    let mut list: Value = serde_json::from_slice(&files["lists/quests.json"])?;
    for look in list["looks"].as_array_mut().unwrap() {
        look["click"] = json!("accept");
    }
    files.insert("part.toml".into(), header.into());
    files.insert("recipes/accept.json".into(), serde_json::to_vec(&accept)?);
    files.insert("lists/quests.json".into(), serde_json::to_vec(&list)?);
    Ok(files)
}

#[tokio::test]
async fn a_record_of_an_entry_alone_outlives_the_next_publication() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = fixture::visitor(&store, network)?;
    let quest = Quest::install(&store, network, player, shared(fixture::folder())?).await?;
    let (host, _) = worker(&store, network);
    let active = host.active()?;
    let (owner, item) = active.contribution("trail.progress").unwrap();
    let schema = &owner.documents.definitions["trail.progress"];
    let state = records::State::new(network, &owner.manifest.id, item, schema)?;
    let key = json!({"quest":quest.pins.root.id});
    let saved = || store.read(|tx| state.get(tx, &key));
    store.write(|tx| {
        let stock = json!({"step":"lighthouse", "status":"active"});
        let row = state.get(tx, &key)?;
        state.change(tx, &row, Some(stock), Some(&quest.pins), Timestamp::now())
    })?;

    let next = quest.revise(&store, "Second evening")?;
    // This player has never started anything.
    let name = || -> anyhow::Result<String> {
        let view = host.read(&Reading {
            network,
            player,
            release: next.release,
            list: "trail.quest_list".into(),
            locale: "en".into(),
            at: 1,
        })?;
        assert_eq!(view.rows.len(), 1, "{view:?}");
        Ok(view.rows[0].name.clone())
    };
    assert_eq!(name()?, "Light the beacon");
    let mut click = quest.interaction("accept");
    click.pins = Some(next.clone());
    deliver(&host, &click)?;
    // The record has gone, so nothing keeps the first version any more.
    assert!(saved()?.value.is_none());
    assert_eq!(name()?, "Second evening");
    Ok(())
}
