//! A list opens only where the release or a command leads to it, and a click
//! on a row reaches the part as the event that a slot would send.

use atoll_control::{
    ListRequest, ListRow, ListView, RowClick,
    settlement::interaction::{Interaction, Reading},
};
use atoll_kraken::{
    Schema,
    builtin::{BindingCatalog, INTERACTION_VERSION},
};
use atoll_store::{
    BlobId,
    parts::{InstalledPart, Offer, PlayerList},
};

use super::*;

struct Part {
    readings: Mutex<Vec<Reading>>,
    clicks: Mutex<Vec<Interaction>>,
}

impl Interactions for Part {
    fn read(&self, reading: &Reading) -> Result<ListView, ApiError> {
        self.readings.lock().unwrap().push(reading.clone());
        Ok(ListView {
            title: "Quests".into(),
            note: None,
            rows: vec![ListRow {
                entry: ContentId::generate(),
                picture: "minecraft:compass".into(),
                name: "First steps".into(),
                lines: vec!["2 of 3".into()],
                click: Some("accept".into()),
            }],
        })
    }

    fn handle(&self, interaction: &Interaction) -> Result<Vec<String>, ApiError> {
        self.clicks.lock().unwrap().push(interaction.clone());
        Ok(Vec::new())
    }
}

/// A part in which no place became free in time.
struct Crowd;

impl Interactions for Crowd {
    fn read(&self, _: &Reading) -> Result<ListView, ApiError> {
        Err(ApiError::new(ErrorCode::RateLimited, "Too many players"))
    }

    fn handle(&self, _: &Interaction) -> Result<Vec<String>, ApiError> {
        panic!("nobody clicked a row")
    }
}

fn quests() -> InstalledPart {
    let words = BTreeMap::from([("accept".to_owned(), "Accept a quest".to_owned())]);
    let list = PlayerList {
        title: "Quests".into(),
        entry: "trail.quest".into(),
        command: Some("quests".into()),
        words: BTreeSet::from(["accept".into()]),
    };
    InstalledPart {
        version: "1.0.0".into(),
        enabled: true,
        release: BlobId::digest(b"release"),
        git: None,
        issuer: "installer".into(),
        grants: Default::default(),
        defines: Default::default(),
        listens: Default::default(),
        exports: Default::default(),
        requires: Default::default(),
        choices: Default::default(),
        recipes: Default::default(),
        offers: Offer {
            words: BTreeMap::from([("trail.quest".into(), words)]),
            lists: BTreeMap::from([("trail.list".into(), list)]),
            figures: false,
        },
        muted: Default::default(),
    }
}

impl Host {
    /// Let the worker finish everything up to this click.
    async fn until(&self, parts: Arc<dyn Interactions>, key: Key) -> State {
        let mut changed = self.auth.clicks.changed.subscribe();
        let finished = async {
            while !matches!(self.state(key), State::Ended(_)) {
                changed.changed().await.unwrap();
            }
        };
        tokio::select! {
            () = run_clicks_with_parts(&self.registry, self.auth.clone(), parts) => unreachable!(),
            () = finished => self.state(key),
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("No answer"),
        }
    }

    fn installed(&self, change: impl FnOnce(&mut InstalledSet)) {
        self.store
            .write(|tx| {
                let row = tx.get(SETS, &self.network)?;
                let version = row.as_ref().map(|row| row.version);
                let mut set = row.map(|row| row.value).unwrap_or_default();
                change(&mut set);
                tx.put(SETS, &self.network, &set, version)
            })
            .unwrap();
    }
}

#[tokio::test]
async fn a_list_opens_from_its_menu_or_command_and_a_row_sends_its_word() {
    let mut host = Host::new().await;
    let cms = Kraken::new(host.store.clone(), host.network).with_binding_permissions(["cms.write"]);
    cms.register_builtins(&BindingCatalog::default()).unwrap();
    cms.register_schema(Schema::new("trail.quest", 1, json!({"type":"object"})))
        .unwrap();
    let quest = cms
        .create("hub:first".parse().unwrap(), "trail.quest", 1, json!({}))
        .unwrap();
    let locales = json!({"network_default":"en","required":[]});
    let menu = |key: &str, list: &str| {
        let payload = json!({"locales":locales,"list":list});
        cms.create(key.parse().unwrap(), MENU, INTERACTION_VERSION, payload)
            .unwrap()
    };
    let board = menu("hub:board", "trail.list");
    let other = menu("hub:other", "trail.other");
    let (server, generation, node) = host.publish_clicks(&cms, &[&board, &other, &quest]).await;
    host.installed(|set| {
        set.generation = 1;
        set.parts.insert("trail.quests".into(), quests());
    });
    // The host of the parts says which commands open a list.
    let offer = |name: &str| {
        let commands = BTreeMap::from([(name.to_owned(), "trail.list".to_owned())]);
        host.auth.offer_commands(host.network, commands);
    };
    let (player, session) = host.login(1, server);
    let ask = |sequence, menu, row| MenuClick {
        arrival: session.transferred_from(),
        release: host.release,
        instance_id: server,
        generation,
        sequence,
        player,
        menu,
        list: Some(ListRequest {
            list: "trail.list".into(),
            locale: "de".into(),
            row,
        }),
        page: 0,
        slot: DIRECT_CLICK,
        at: Timestamp::now(),
    };
    let row = |entry, word: &str| {
        Some(RowClick {
            entry,
            word: word.into(),
        })
    };
    offer("quests");
    let part = Arc::new(Part {
        readings: Mutex::default(),
        clicks: Mutex::default(),
    });
    let sent = host.send_clicks(
        &node,
        vec![
            ask(1, Some(board.id), None),
            ask(2, None, None),
            // This menu shows another list.
            ask(3, Some(other.id), None),
            ask(4, Some(board.id), row(quest.id, "accept")),
            // Nobody declared this word for the list.
            ask(5, Some(board.id), row(quest.id, "win")),
            ask(6, Some(board.id), row(board.id, "accept")),
        ],
    );
    assert_eq!(sent[0].commands["quests"], "trail.list");
    // An agent of an earlier version refuses an answer with this field.
    let old = json!({"network_id":host.network,"node_id":host.node,"sent_at":Timestamp::now()});
    let old = serde_json::from_value(old).unwrap();
    let values = serde_json::to_value(host.auth.live(&node, &old).unwrap()).unwrap();
    assert!(values[0]["server"].is_string() && values[0].get("commands").is_none());
    let key = |sequence| (server, generation, sequence);
    host.until(part.clone(), key(4)).await;
    let failed = State::Ended(ClickOutcome::Failed);
    for sequence in [3, 5, 6] {
        assert_eq!(host.state(key(sequence)), failed, "{sequence}");
    }
    {
        let readings = part.readings.lock().unwrap();
        assert_eq!(readings.len(), 2);
        assert_eq!(readings[0].locale, "de");
        assert_eq!(Some(readings[0].release), host.release);
        let clicks = part.clicks.lock().unwrap();
        assert_eq!(clicks.len(), 1);
        let body = json!({"action":"accept","entry":quest.id});
        assert_eq!(clicks[0].event.body, body);
        assert_eq!(clicks[0].pins.root, quest.reference());
        assert_eq!(clicks[0].player, readings[0].player);
    }

    // The rows come a few times, so a lost file does not matter, and then
    // they take no more room.
    let shown = |live: &[LiveValues]| {
        let lists = live[0].lists.iter();
        lists.map(|list| list.sequence).collect::<Vec<_>>()
    };
    let first = host.send_clicks(&node, vec![]);
    assert_eq!(shown(&first), [1, 2]);
    assert_eq!(first[0].lists[0].view.rows[0].lines, ["2 of 3"]);
    for _ in 0..3 {
        assert_eq!(shown(&host.send_clicks(&node, vec![])), [1, 2]);
    }
    assert!(shown(&host.send_clicks(&node, vec![])).is_empty());

    // Without the command nothing opens from the chat. The menu still works.
    host.auth.offer_commands(host.network, BTreeMap::new());
    let sent = host.send_clicks(
        &node,
        vec![ask(7, None, None), ask(8, Some(board.id), None)],
    );
    assert!(sent[0].commands.is_empty());
    assert_eq!(host.state(key(7)), failed);
    assert_eq!(host.until(part.clone(), key(8)).await, State::Ended(Done));

    // Too many others are reading. The player learns that and tries again.
    host.send_clicks(&node, vec![ask(9, Some(board.id), None)]);
    let busy = host.until(Arc::new(Crowd), key(9)).await;
    assert_eq!(busy, State::Ended(ClickOutcome::Busy));

    // One player cannot keep the part busy.
    let many = (10..60).map(|n| ask(n, Some(board.id), None)).collect();
    host.send_clicks(&node, many);
    assert_eq!(host.state(key(59)), State::Ended(TooSoon));
}
