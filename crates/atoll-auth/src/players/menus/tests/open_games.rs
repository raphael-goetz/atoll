//! The list behind `/play`, with the rooms and sessions of a real network.

use atoll_kraken::{DraftEdit, builtin::BindingCatalog};
use atoll_types::moderation::Explanation;

use super::*;
use crate::players::play::OpenGames;

/// The same record as `game.launch` writes, whose type is private.
const GAMES: Table<NetworkId, Value> = Table::new("ops.games", 1);

impl Host {
    fn launched(&self, games: &[(&str, &str, GroupId)]) {
        let blob = self.store.blobs().put(b"component").unwrap();
        let records: Map<String, Value> = games
            .iter()
            .map(|(key, name, group)| {
                let record = json!({
                    "name":name,"template":"capture","values":{},"seed":1,
                    "component":blob,"pushed":null,"draft":null,
                    "map":"map_01J00000000000000000000001",
                    "map_release":"mrel_01J00000000000000000000001",
                    "world":blob,"reports":[],"builds":[],"servers":null,"published":[],
                    "live":{"template_id":atoll_types::TemplateId::generate(),"group_id":group}
                });
                ((*key).to_owned(), record)
            })
            .collect();
        self.store
            .write(|tx| {
                let version = tx.get(GAMES, &self.network)?.map(|row| row.version);
                tx.put(GAMES, &self.network, &Value::Object(records), version)
            })
            .unwrap();
    }

    async fn rooms(&self, revision: u64, announce: bool, groups: &[(&str, GroupId)]) {
        let rooms: Vec<_> = groups
            .iter()
            .map(|(host, group)| {
                json!({"host":host,"group":group,"minimum":2,"shorten_at":2,"capacity":4,
                    "countdown_seconds":10,"short_seconds":5})
            })
            .collect();
        self.change(
            "queue.settings.set",
            json!({"network_id":self.network,"expected_revision":revision,"policy":{
                "lobby":self.home,"announce_games":announce,"rooms":rooms}}),
        )
        .await
        .unwrap();
    }

    /// Start one server of a group without waiting for a node.
    async fn server(&self, group: GroupId) -> InstanceId {
        let input = json!({"network_id":self.network,"group_id":group,"replicas":1});
        self.change("group.scale", input).await.unwrap();
        let servers = self
            .store
            .read(|tx| atoll_control::instance_groups(tx, self.network))
            .unwrap();
        *servers.iter().find(|(_, id)| **id == group).unwrap().0
    }

    async fn ban(&self, session: &PlayerSession, group: GroupId) {
        let subject = self.auth.player_context(session).unwrap().principal.id;
        let case = self
            .change(
                "moderation.case.open",
                json!({"subject":subject,"reason":"Cheating","evidence":["round 7"]}),
            )
            .await
            .unwrap();
        let now = Timestamp::now();
        self.change(
            "sanction.issue",
            json!({"subject":subject,"case_id":case["case_id"],"expected_revision":0,
                "kind":"ban","scope":{"group":group},"reason":"Cheating","starts_at":now,
                "expires_at":now.checked_add(Duration::from_secs(3600)).unwrap(),
                "explanation":Explanation::plain("Not in this game")}),
        )
        .await
        .unwrap();
    }

    /// Publish settings with these routes as the content of new groups.
    fn publish_routes(&mut self, routes: &Value) {
        let cms =
            Kraken::new(self.store.clone(), self.network).with_binding_permissions(["cms.write"]);
        cms.register_builtins(&BindingCatalog::default()).unwrap();
        let key = "hub:network".parse().unwrap();
        let settings = cms
            .create(key, NETWORK_SETTINGS, 1, json!({"routes":routes}))
            .unwrap();
        let author = atoll_types::AccountId::generate();
        let draft = cms.create_draft("dev", "Routes", author).unwrap();
        let pins = [DraftEdit::Pin(settings.reference())];
        let draft = cms.save_draft(draft.id, draft.edit_version, &pins).unwrap();
        let candidate = cms.submit_draft(draft.id, draft.edit_version).unwrap();
        let release = cms.publish(draft.id, candidate.digest, author).unwrap();
        self.release = Some(release.release);
    }
}

fn keys(open: &OpenGames) -> Vec<&str> {
    open.games.iter().map(|game| game.key.as_str()).collect()
}

#[tokio::test]
async fn a_player_sees_the_games_they_may_enter_from_here() {
    let host = Host::new().await;
    let hill = host.group_of("hill", "hub", "game").await;
    let sky = host.group_of("sky", "hub", "game").await;
    let shut = host.group_of("shut", "hub", "game").await;
    let hidden = host.group_of("secret", "secret", "game").await;
    let own = host.group_of("own", "hub", "game").await;
    host.launched(&[
        ("hill", "Hill", hill),
        ("sky", "Sky Steps", sky),
        ("shut", "Shut", shut),
        ("secret", "Secret", hidden),
    ]);
    let limbo: InstanceId = PROXY.parse().unwrap();
    let (_, first) = host.login(1, limbo);
    // Without rooms no game is open. The next lobby may ask again.
    let open = host.auth.open_games(&first, true).unwrap();
    assert!(open.games.is_empty() && open.barred.is_empty() && open.announce);
    // A room that nobody made with `game.launch` has no name to show.
    let all = [
        ("hill.example", hill),
        ("sky.example", sky),
        ("secret.example", hidden),
        ("own.example", own),
    ];
    host.rooms(0, true, &all).await;
    let open = host.auth.open_games(&first, true).unwrap();
    assert_eq!(open, OpenGames::default(), "this player is in no lobby");
    let open = host.auth.open_games(&first, false).unwrap();
    assert_eq!(keys(&open), ["hill", "sky"]);
    assert!(open.barred.is_empty() && open.busy == Some(false));
    assert_eq!(open.games[1].name, "Sky Steps");
    assert_eq!(open.games[1].host, "sky.example");
    assert_eq!((open.games[1].group, open.games[1].playing), (sky, 0));

    // The fuller game comes first.
    let arena = host.server(sky).await;
    let (_, second) = host.login(2, arena);
    tokio::time::sleep(SHARED).await;
    let open = host.auth.open_games(&first, false).unwrap();
    assert_eq!(keys(&open), ["sky", "hill"]);
    assert_eq!(open.games[0].playing, 1);
    // From inside a game the same games are open.
    let open = host.auth.open_games(&second, false).unwrap();
    assert_eq!(keys(&open), ["sky", "hill"]);

    // A ban from one game hides it from this player alone.
    host.ban(&first, hill).await;
    let open = host.auth.open_games(&first, false).unwrap();
    assert_eq!(keys(&open), ["sky"]);
    assert_eq!(open.barred, [("hill".to_owned(), "Hill".to_owned())]);
    let open = host.auth.open_games(&second, false).unwrap();
    assert_eq!(keys(&open), ["sky", "hill"]);

    // Closing the room closes the game for everybody.
    host.rooms(1, true, &[("hill.example", hill)]).await;
    let open = host.auth.open_games(&second, false).unwrap();
    assert_eq!(keys(&open), ["hill"]);
}

#[tokio::test]
async fn a_lobby_names_games_unless_it_leads_to_one_or_the_network_says_no() {
    let mut host = Host::new().await;
    let hill = host.group_of("hill", "hub", "game").await;
    host.launched(&[("hill", "Hill", hill)]);
    host.rooms(0, true, &[("hill.example", hill)]).await;
    // A lobby may lead to other lobbies and still name the games.
    host.publish_routes(&json!({"home":host.home}));
    let quiet = host.group_of("quiet", "hub", "lobby").await;
    let server = host.server(quiet).await;
    let (_, player) = host.login(1, server);
    let open = host.auth.open_games(&player, true).unwrap();
    assert!(open.announce);
    assert_eq!(keys(&open), ["hill"]);
    // Only a player who just arrived needs the hint.
    assert!(!host.auth.open_games(&player, false).unwrap().announce);
    // One switch turns it off. `/play` goes on.
    host.rooms(1, false, &[("hill.example", hill)]).await;
    let open = host.auth.open_games(&player, true).unwrap();
    assert_eq!(open, OpenGames::default());
    let open = host.auth.open_games(&player, false).unwrap();
    assert_eq!(keys(&open), ["hill"]);
}

#[tokio::test]
async fn a_lobby_with_its_own_way_to_a_game_stays_silent() {
    let mut host = Host::new().await;
    let hill = host.group_of("hill", "hub", "game").await;
    host.launched(&[("hill", "Hill", hill)]);
    host.rooms(0, true, &[("hill.example", hill)]).await;
    host.publish_routes(&json!({"home":host.home,"hill":hill}));
    let gate = host.group_of("gate", "hub", "lobby").await;
    let server = host.server(gate).await;
    let (_, player) = host.login(1, server);
    let open = host.auth.open_games(&player, true).unwrap();
    assert_eq!(open, OpenGames::default());
    let open = host.auth.open_games(&player, false).unwrap();
    assert_eq!(keys(&open), ["hill"]);
}

#[tokio::test]
async fn staff_who_watch_or_are_hidden_count_nowhere() {
    let host = Host::new().await;
    let hill = host.group_of("hill", "hub", "game").await;
    host.launched(&[("hill", "Hill", hill)]);
    host.rooms(0, true, &[("hill.example", hill)]).await;
    let arena = host.server(hill).await;
    let (_, player) = host.login(1, arena);
    let (_, watching) = host.login(2, arena);
    let (_, hidden) = host.login(3, arena);
    let playing = async || {
        tokio::time::sleep(SHARED).await;
        host.auth.open_games(&player, false).unwrap().games[0].playing
    };
    assert_eq!(playing().await, 3);
    let reference = |session| -> PlayerRef {
        let id = host.auth.player_context(session).unwrap().principal.id;
        id.parse().unwrap()
    };
    let target = reference(&hidden);
    let hide = atoll_social::Change::Hide(atoll_types::social::Hide {
        target,
        hidden: true,
    });
    let now = Timestamp::now();
    host.store
        .write(|tx| Ok(atoll_social::commit(tx, host.network, target, &hide, now)?))
        .unwrap();
    assert_eq!(playing().await, 2);
    host.store
        .write(|tx| {
            let (observation, _) = atoll_moderation::observe::Observation::start(
                atoll_moderation::observe::Mode::Spectate,
                reference(&player),
                arena,
                player.session().epoch,
                arena,
                Timestamp::now(),
            );
            let staff = reference(&watching);
            atoll_moderation::observe::save(tx, host.network, staff, &observation)?;
            Ok(())
        })
        .unwrap();
    assert_eq!(playing().await, 1);
    assert_eq!(host.auth.concealed_players(host.network).unwrap(), 2);
}
