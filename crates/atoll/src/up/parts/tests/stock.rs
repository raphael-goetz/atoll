//! Records that belong to an entry and not to one player, like the stock of a
//! shop. They are there for longer than one publication of their entry.

use atoll_control::settlement::Pins;
use atoll_game_host::service as wit;

use super::*;
use crate::up::parts::{
    about,
    effects::{Effects, Settling},
    reads::{Inputs, Reads, Releases},
};

/// The quests with one record for each quest and these players. The list shows
/// the quest of the record, and a click takes the record away.
fn kept_for(players: &[&str]) -> anyhow::Result<Files> {
    let mut files = fixture::folder();
    files.remove("part.lock");
    let mut key = r#"{name="quest", kind="entry", definition="trail.quest"}"#.to_owned();
    let mut row = r#"quest="list.entry""#.to_owned();
    let mut click = r#"quest="event.entry""#.to_owned();
    for player in players {
        key += &format!(r#", {{name="{player}", kind="player"}}"#);
        row += &format!(r#", {player}="caller""#);
        click += &format!(r#", {player}="subject""#);
    }
    let manifest = format!(
        r#"
format = 1
id = "trail.beacon_quests"
version = "1.0.0"
host = "^1"
rights = ["content.read", "cms.write", "cms.review", "content.publish", "interactions.read", "messages.send"]
words = [{{ name="accept", label="Take it", entry="trail.quest" }}]
provide = [
    {{ kind="type", id="trail.quest", file="types/quest.json" }},
    {{ kind="type", id="trail.place", file="types/place.json" }},
    {{ kind="state", id="trail.progress", file="types/progress.json", retention_days=180, key=[{key}] }},
    {{ kind="service", id="trail.quests", file="components/quests.wasm",
      definitions=["trail.quest", "trail.place", "atoll.map", "atoll.reward"],
      functions={{
        overview={{
            outputs={{look="atoll.text", name="atoll.text", done="atoll.number", of="atoll.number"}},
            reads={{progress={{state="trail.progress", key={{{row}}}}}}}
        }},
        reset={{
            inputs={{event="atoll.delivery"}}, outputs={{reset="atoll.boolean"}},
            reads={{progress={{state="trail.progress", key={{{click}}}}}}},
            effects=["atoll.change", "atoll.notify"]
        }}
      }}
    }},
    {{ kind="recipe", id="trail.accept", file="recipes/accept.json" }},
    {{ kind="list", id="trail.quest_list", file="lists/quests.json" }},
    {{ kind="texts", id="trail.messages", file="texts/en.json" }}
]
"#
    );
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
    files.insert("part.toml".into(), manifest.into());
    files.insert("recipes/accept.json".into(), serde_json::to_vec(&accept)?);
    files.insert("lists/quests.json".into(), serde_json::to_vec(&list)?);
    Ok(files)
}

/// Save the record, publish the quest under a new title and click. Answer
/// with the title in the list before and after the click.
async fn titles(players: &[&str]) -> anyhow::Result<[String; 2]> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = fixture::visitor(&store, network)?;
    let quest = Quest::install(&store, network, player, kept_for(players)?).await?;
    let (host, _) = worker(&store, network);
    let state = state(&host)?;
    let mut key = json!({"quest":quest.pins.root.id});
    for name in players {
        key[name] = json!(player);
    }
    store.write(|tx| {
        let stock = json!({"step":"lighthouse", "status":"active"});
        let row = state.get(tx, &key)?;
        state.change(tx, &row, Some(stock), Some(&quest.pins), Timestamp::now())
    })?;

    let next = quest.revise(&store, "Second evening")?;
    let title = || -> anyhow::Result<String> {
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
    let before = title()?;
    let mut click = quest.interaction("accept");
    click.pins = Some(next.clone());
    deliver(&host, &click)?;
    assert_eq!(store.read(|tx| state.get(tx, &key))?.value, None);
    Ok([before, title()?])
}

#[tokio::test]
async fn new_terms_reach_everybody_while_the_old_stock_is_still_there() -> anyhow::Result<()> {
    assert_eq!(titles(&[]).await?, ["Second evening", "Second evening"]);
    Ok(())
}

// Only the record itself says which version these two began with. It has no
// place among what one of them has started.
#[tokio::test]
async fn a_record_of_two_players_keeps_its_version_until_it_goes() -> anyhow::Result<()> {
    let titles = titles(&["host", "guest"]).await?;
    assert_eq!(titles, ["Light the beacon", "Second evening"]);
    Ok(())
}

/// The quests with a number of those who have finished one. Whoever turns in
/// or starts over changes their own record and this number.
fn counted() -> anyhow::Result<Files> {
    let mut files = fixture::folder();
    files.remove("part.lock");
    let mut manifest = String::from_utf8(files["part.toml"].clone())?;
    let state = r#"{ kind="state", id="trail.finishers", file="types/finishers.json", retention_days=180,
      key=[{name="quest", kind="entry", definition="trail.quest"}] }"#;
    let both = |own: &str, quest: &str| {
        let count = format!(r#"finishers={{state="trail.finishers", key={{quest="{quest}"}}}}"#);
        (
            format!("reads={{{own}}}"),
            format!("reads={{{own}, {count}}}"),
        )
    };
    let own = r#"progress={state="trail.progress", key={quest="event.entry", player="subject"}}"#;
    let (alone, together) = both(own, "event.entry");
    let turn_in = manifest.find("turn_in={").unwrap();
    let rest = manifest.split_off(turn_in);
    manifest += &rest.replacen(&alone, &together, 1);
    let own = r#"progress={state="trail.progress", key={quest="quest", player="player"}}"#;
    let (alone, together) = both(own, "quest");
    assert!(manifest.contains(&alone));
    let manifest = manifest
        .replace(&alone, &together)
        .replace("provide = [", &format!("provide = [\n    {state},"));
    let count = json!({"version":1, "json_schema":{
        "type":"object", "additionalProperties":false,
        "required":["count"], "properties":{"count":{"type":"integer"}}
    }});
    files.insert("part.toml".into(), manifest.into());
    files.insert("types/finishers.json".into(), serde_json::to_vec(&count)?);
    Ok(files)
}

/// Turn in like a component that takes both records. The shipped one takes
/// only the first. Answer with the title that it read and the new number.
fn finish(host: &Host, quest: &Quest) -> anyhow::Result<(String, u64)> {
    let active = host.active()?;
    let request = quest.interaction("turn_in");
    let (mut reads, mut effects) = (Reads::default(), Effects::default());
    let function = "trail.quests.turn_in";
    let (title, count) = host.store.read(|tx| {
        let inputs = Inputs {
            store: &host.store,
            tx,
            request: &request,
            active: &active,
            releases: &Releases::default(),
        };
        let (delivery, handles) = inputs.load(&mut reads, function, &json!({}))?;
        let quest = delivery
            .definitions
            .iter()
            .find(|d| d.kind == "trail.quest");
        let quest: Value = serde_json::from_str(&quest.unwrap().value)?;
        let mut count = 0;
        let mut changes = Vec::new();
        for record in &delivery.state {
            let value = if record.read == "finishers" {
                let saved = record.value.as_deref().unwrap_or("null");
                let saved: Value = serde_json::from_str(saved)?;
                count = saved["count"].as_u64().unwrap_or_default() + 1;
                json!({"count":count})
            } else {
                json!({"step":"beacon", "status":"completed"})
            };
            changes.push(wit::Change {
                handle: record.handle.clone(),
                expected: record.version,
                value: Some(value.to_string()),
            });
        }
        let proposal = wit::Proposal {
            output: "null".into(),
            changes,
            effects: vec![],
        };
        effects.accept(&inputs, &reads, function, &delivery, handles, proposal)?;
        Ok((quest["title"].as_str().unwrap().to_owned(), count))
    })?;
    let settling = Settling {
        context: &host.context,
        active: &active,
        request: &request,
        reads: &reads,
        approval: None,
    };
    host.store.write(|tx| {
        reads.check(tx, host.network)?;
        effects.apply(tx, &settling, Value::Null, Timestamp::now())
    })?;
    Ok((title, count))
}

#[tokio::test]
async fn whoever_starts_after_a_publication_can_finish_beside_the_others() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let early = fixture::visitor(&store, network)?;
    let slow = fixture::visitor(&store, network)?;
    let late = fixture::visitor(&store, network)?;
    let mut quest = Quest::install(&store, network, early, counted()?).await?;
    let (host, _) = worker(&store, network);
    let is = |title: &str, count| (title.to_owned(), count);

    deliver(&host, &quest.interaction("accept"))?;
    quest.player = slow;
    deliver(&host, &quest.interaction("accept"))?;
    quest.player = early;
    assert_eq!(finish(&host, &quest)?, is("Light the beacon", 1));

    let new = quest.revise(&store, "Second evening")?;
    let old = std::mem::replace(&mut quest.pins, new.clone());
    quest.player = late;
    deliver(&host, &quest.interaction("accept"))?;
    assert_eq!(finish(&host, &quest)?, is("Second evening", 2));

    // Staff get the version of the player, or the one of today.
    let version = |player: PlayerRef| -> anyhow::Result<Pins> {
        let mut request = quest.interaction("reset");
        request.caller = Caller::Staff("helper".into());
        request.arguments = json!({"quest":quest.pins.root.id, "player":player});
        let active = host.active()?;
        let request = store.read(|tx| about::resolve(&store, tx, &active, &request))?;
        Ok(request.pins.unwrap())
    };
    assert_eq!(version(early)?, old);
    assert_eq!(version(late)?, new);
    assert_eq!(version(fixture::visitor(&store, network)?)?, new);

    // The terms of a player stay as they were, however late they finish.
    quest.player = slow;
    quest.pins = old;
    assert_eq!(finish(&host, &quest)?, is("Light the beacon", 3));
    Ok(())
}
