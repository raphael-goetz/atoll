//! From a changed rule to the players, with a real host, its job worker and
//! bots that only pretend to play. The room sleeps, so it needs no server.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use atoll_ops::games::{Check, Finding};

use super::*;

struct Bots {
    runtime: atoll_store::BlobId,
    /// Keep playing until the test lets go.
    hold: AtomicBool,
    fail: AtomicBool,
    rounds: AtomicUsize,
    playing: Mutex<Vec<OperationId>>,
}

impl GameLab for Bots {
    fn runtime(&self) -> Runtime {
        Runtime {
            pin: self.runtime,
            version: "studio-test".into(),
        }
    }

    fn component(&self, template: Template) -> Result<Vec<u8>, ApiError> {
        Ok(template.name().as_bytes().to_vec())
    }

    fn check(&self, _: &GuestManifest, _: Vec<u8>) -> Result<Vec<String>, ApiError> {
        Ok(vec![])
    }

    fn start(&self, id: OperationId, _: Trial) -> Result<(), ApiError> {
        let mut playing = self.playing.lock().unwrap();
        if !playing.contains(&id) {
            playing.push(id);
            self.rounds.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }

    fn poll(&self, id: OperationId) -> Option<Progress> {
        if !self.playing.lock().unwrap().contains(&id) {
            return None;
        }
        if self.hold.load(Ordering::SeqCst) {
            return Some(Progress::Running(50));
        }
        let playability = if self.fail.load(Ordering::SeqCst) {
            Check::fail("nobody reached the finish")
        } else {
            Check::pass("a player finished")
        };
        Some(Progress::Done(Box::new(Finding {
            startup: Check::pass("a round started"),
            playability,
            limit: None,
            timeline: vec![],
        })))
    }

    fn cancel(&self, id: OperationId) {
        self.playing.lock().unwrap().retain(|run| *run != id);
    }
}

struct Stage {
    /// The owner, working in the network.
    owner: Client,
    /// The owner without a scope, as Studio signs in.
    session: Client,
    store: Store,
    base: String,
    network: NetworkId,
    bots: Arc<Bots>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl Drop for Stage {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

mod places;

const KEY: &str = "sky-steps";

fn rules(runs: u32) -> Value {
    json!({"template":"parkour","key":KEY,"name":"Sky Steps","values":{"numbers":{"runs":runs}}})
}

impl Stage {
    /// A network with a sleeping lobby and a game that no bot has played.
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let bots = Arc::new(Bots {
            runtime: store.blobs().put(b"studio test runtime").unwrap(),
            hold: AtomicBool::default(),
            fail: AtomicBool::default(),
            rounds: AtomicUsize::default(),
            playing: Mutex::default(),
        });
        let lab = Lab(bots.clone());
        let (session, server, base) = with_lab(&store, lab.clone()).await;
        let registry = Arc::new(atoll_auth::registry().unwrap());
        let auth = Authenticator::new(store.clone());
        let jobs = registry.run_jobs(store.clone(), move |who| {
            Ok(auth.job_context(who)?.with_service(lab.clone()))
        });
        let jobs = tokio::spawn(async move { jobs.await.unwrap() });
        let budget = json!({"cpu_millis":8000,"memory_mib":8192});
        let network = change(
            &session,
            "network.create",
            json!({"name":"pier","budget":budget}),
        )
        .await;
        let id = &network["id"];
        let network: NetworkId = serde_json::from_value(id.clone()).unwrap();
        let owner = session.clone().with_scope(Scope::Network(network));
        for (operation, input) in [
            (
                "environment.create",
                json!({"network_id":id,"name":"dev","production":false}),
            ),
            (
                "node.register",
                json!({
                    "network_id":id,"name":"local","credential_id":TokenId::generate(),
                    "capacity":{"cpu_millis":4000,"memory_mib":4096},
                    "ports":[{"first":27000,"last":27009}]
                }),
            ),
        ] {
            change(&owner, operation, input).await;
        }
        let hub = change(
            &owner,
            "template.create",
            json!({"network_id":id,"name":"hub"}),
        )
        .await;
        change(
            &owner,
            "template.publish",
            json!({"network_id":id,"template_id":hub["id"],"manifest":{
                "runtime_digest":bots.runtime,"protocol":779,
                "configuration":store.blobs().put(b"[server]").unwrap(),
                "distro":"lobby","capacity":{"players":16},
                "resources":{
                    "steady":{"cpu_millis":200,"memory_mib":256},
                    "startup":{"cpu_millis":300,"memory_mib":512}
                }
            }}),
        )
        .await;
        change(
            &owner,
            "group.create",
            json!({
                "network_id":id,"name":"lobby","kind":"lobby","environment":"dev",
                "template_id":hub["id"],"revision":1,"policy":{"fixed":{"replicas":0}}
            }),
        )
        .await;
        change(&owner, "game.scaffold", rules(2)).await;
        Self {
            owner,
            session,
            store,
            base,
            network,
            bots,
            tasks: vec![server, jobs],
            _dir: dir,
        }
    }

    /// The same with version 1 open to players.
    async fn open() -> Self {
        let stage = Self::new().await;
        change(&stage.owner, "game.test", json!({"key":KEY})).await;
        stage.passed().await;
        change(&stage.owner, "game.publish", json!({"key":KEY})).await;
        change(&stage.owner, "game.launch", json!({"key":KEY,"replicas":0})).await;
        assert_eq!(stage.published().await, 1);
        stage
    }

    async fn passed(&self) {
        timeout(Duration::from_secs(60), async {
            while self.game().await["releasable"] != true {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn game(&self) -> Value {
        self.owner
            .read::<Value>("game.get", &json!({"key":KEY}))
            .await
            .unwrap()
            .output
    }

    /// Number of versions that were ever published.
    async fn published(&self) -> u64 {
        let game = self.game().await;
        if game["release_id"].is_null() {
            return 0;
        }
        let input = json!({"release_id":game["release_id"]});
        let release = self
            .owner
            .read::<Value>("kraken.release.get", &input)
            .await
            .unwrap();
        release.output["generation"].as_u64().unwrap()
    }

    /// Whether new rounds use the newest published version.
    async fn players_have_it(&self) -> bool {
        let game = self.game().await;
        game["live"]["release_id"] == game["release_id"] && !game["release_id"].is_null()
    }

    fn rounds(&self) -> usize {
        self.bots.rounds.load(Ordering::SeqCst)
    }

    fn page(&self, client: &Client, tab: &str) -> VirtualDom {
        let path = Route::Game {
            network: Some(self.network.to_string()),
            game_key: KEY.parse().unwrap(),
            tab: Some(tab.into()),
        }
        .to_string();
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        dom
    }
}

/// The words on the page, without the shell around it.
fn words(html: &str) -> Vec<&str> {
    html.split_once("<main")
        .map_or(html, |(_, main)| main)
        .split('<')
        .filter_map(|part| part.split_once('>').map(|(_, text)| text.trim()))
        .filter(|text| !text.is_empty())
        .collect()
}

/// Bots, saving and publishing take longer than reading a page.
async fn reach(dom: &mut VirtualDom, what: &str, done: impl Fn(&str) -> bool) -> String {
    let found = timeout(Duration::from_secs(90), async {
        loop {
            let html = dioxus::ssr::render(dom);
            if done(&html) {
                return html;
            }
            dom.wait_for_work().await;
            dom.render_immediate(&mut NoOpMutations);
        }
    })
    .await;
    let html = found.unwrap_or_else(|_| {
        let html = dioxus::ssr::render(dom);
        panic!("the page never showed {what}: {:?}", words(&html));
    });
    assert_control_references(&html);
    html
}

/// The opening tag of a control.
fn tag<'a>(html: &'a str, id: &str) -> Option<&'a str> {
    let at = html.find(&format!("id=\"{id}\""))?;
    let start = html[..at].rfind('<')?;
    html[start..].split('>').next()
}

fn ready(html: &str, id: &str) -> bool {
    tag(html, id).is_some_and(|tag| !tag.contains("disabled"))
}

/// Leave a field the way the Tab key does.
pub(super) fn leave(dom: &mut VirtualDom, id: &str) {
    use dioxus_html::{
        PlatformEventData, SerializedFocusData, SerializedHtmlEventConverter, set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let target = control(dom, dom.base_scope().root_node(), id).unwrap();
    let data = PlatformEventData::new(Box::new(SerializedFocusData {}));
    dom.runtime().handle_event(
        "blur",
        Event::new(Rc::new(data) as Rc<dyn Any>, false),
        target,
    );
    dom.render_immediate(&mut NoOpMutations);
}

fn choose(dom: &mut VirtualDom, label: &str) {
    interact(dom, "game-more-trigger", None);
    let html = dioxus::ssr::render(dom);
    let row = html
        .split("id=\"game-more-menu-item-")
        .skip(1)
        .find(|row| row.split("</button>").next().unwrap().contains(label))
        .and_then(|row| row.split_once('"'))
        .unwrap_or_else(|| panic!("no {label} in the menu"))
        .0;
    interact(dom, &format!("game-more-menu-item-{row}"), None);
}

const RUNS: &str = "game-values-numbers-runs";
const PLACES: &str = "game-values-players";
const REWARD: &str = "game-values-rewards-win";
const UPDATE: &str = "game-update-start";
const YES: &str = "game-update-confirm";

/// Open the dialog of the blue button.
async fn ask(dom: &mut VirtualDom, button: &str) -> String {
    reach(dom, button, |html| ready(html, button)).await;
    interact(dom, button, None);
    reach(dom, "the dialog", |html| ready(html, YES)).await
}

#[tokio::test(flavor = "current_thread")]
async fn leaving_before_the_save_receipt_still_asks() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("3"));
    ask(&mut dom, UPDATE).await;
    // Keep the host paused between approval and navigation.
    interact(&mut dom, YES, None);
    choose(&mut dom, "View server");
    assert!(dioxus::ssr::render(&dom).contains("Waiting for your changes to save"));
}

#[tokio::test]
async fn one_dialog_takes_a_changed_rule_to_the_players() {
    let stage = Stage::open().await;
    let before = stage.rounds();
    let mut dom = stage.page(&stage.session, "rules");
    // The form is usable before the player count and history have arrived.
    let html = reach(&mut dom, "the rules and live status", |html| {
        ready(html, RUNS) && html.contains("Open, ")
    })
    .await;
    assert!(tag(&html, UPDATE).is_none());

    interact(&mut dom, RUNS, Some("3"));
    let html = ask(&mut dom, UPDATE).await;
    assert!(html.contains("Open · You have changes players don’t see yet"));
    for sentence in [
        "Bots play Sky Steps with your changes first. If every check passes, new rounds use them. Rounds in progress finish as they are.",
        "Runs per player: 2 → 3",
    ] {
        assert!(html.contains(sentence), "{sentence}: {:?}", words(&html));
    }
    assert!(!html.contains("This also publishes") && !html.contains("made in Content"));
    // Nothing happens before the answer.
    assert!(stage.game().await["draft_id"].is_null());

    stage.bots.hold.store(true, Ordering::SeqCst);
    interact(&mut dom, YES, None);
    let html = reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    // The rules were saved on the way, and the button is gone.
    assert!(!html.contains("Unsaved changes") && tag(&html, UPDATE).is_none());
    assert!(html.contains("aria-current=\"step\""));

    // The update belongs to the frame and goes on behind another page.
    choose(&mut dom, "View server");
    reach(&mut dom, "another page", |html| {
        tag(html, "game-more-trigger").is_none()
    })
    .await;
    stage.bots.hold.store(false, Ordering::SeqCst);
    reach(&mut dom, "the message", |html| {
        html.contains("Sky Steps: Players have version 2")
    })
    .await;
    assert!(stage.players_have_it().await);
    assert_eq!(stage.published().await, 2);
    assert_eq!(stage.rounds(), before + 1);
}

#[tokio::test]
async fn an_update_goes_on_while_nobody_looks_at_the_tab() {
    static HIDDEN: AtomicBool = AtomicBool::new(false);
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    let tab = stage
        .session
        .clone()
        .pause_reads_while(|| HIDDEN.load(Ordering::SeqCst));
    let mut dom = stage.page(&tab, "overview");
    ask(&mut dom, UPDATE).await;
    HIDDEN.store(true, Ordering::SeqCst);
    interact(&mut dom, YES, None);
    timeout(Duration::from_secs(90), async {
        while !stage.players_have_it().await || stage.published().await != 2 {
            tokio::select! {
                () = dom.wait_for_work() => dom.render_immediate(&mut NoOpMutations),
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn the_head_ends_with_the_version_that_players_have() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    let before = stage.rounds();
    // Two tabs of the same person at the same moment.
    let mut one = stage.page(&stage.session, "overview");
    let mut two = stage.page(&stage.session, "overview");
    ask(&mut one, UPDATE).await;
    ask(&mut two, UPDATE).await;
    interact(&mut one, YES, None);
    interact(&mut two, YES, None);
    let done = |html: &str| html.contains("Players have version 2");
    let (first, _) = tokio::join!(
        reach(&mut one, "version 2", done),
        reach(&mut two, "version 2 in the other tab", done),
    );
    assert!(tag(&first, UPDATE).is_none());
    assert_eq!(stage.rounds(), before + 1, "one test for both tabs");
    assert_eq!(stage.published().await, 2, "one version for both tabs");
    assert!(stage.players_have_it().await);
}

#[tokio::test]
async fn a_failed_check_changes_nothing_for_players() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    stage.bots.fail.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    let html = reach(&mut dom, "the problem", |html| {
        html.contains("The bots found a problem. Nothing changed for players.")
    })
    .await;
    // The failed check stands under it in the words of the test report.
    let stopped = html.split_once("id=\"game-stopped\"").unwrap().1;
    let stopped = stopped.split_once("</section>").unwrap().0;
    assert_eq!(stopped.matches("<p").count(), 2, "{:?}", words(stopped));
    assert_eq!(stage.published().await, 1);
    assert!(stage.players_have_it().await);
    interact(&mut dom, "game-stopped-close", None);
    reach(&mut dom, "the button and why", |html| {
        ready(html, UPDATE) && html.contains("Open · The bots found a problem in your changes")
    })
    .await;
}

#[tokio::test]
async fn a_change_by_somebody_else_stops_before_publishing() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    stage.bots.hold.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    change(&stage.owner, "game.scaffold", rules(5)).await;
    stage.bots.hold.store(false, Ordering::SeqCst);
    let html = reach(&mut dom, "the stop", |html| {
        html.contains("id=\"game-stopped\"")
    })
    .await;
    assert!(
        html.contains("Someone changed this game while the update ran."),
        "{:?}",
        words(&html)
    );
    assert_eq!(stage.published().await, 1);
    assert!(!stage.game().await["draft_id"].is_null());
}

#[tokio::test]
async fn rules_that_are_back_at_the_published_ones_still_arrive() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    change(&stage.owner, "game.scaffold", rules(2)).await;
    assert!(!stage.game().await["draft_id"].is_null());
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    // The game is the one that players have, so its version stays.
    reach(&mut dom, "version 1", |html| {
        html.contains("Players have version 1")
    })
    .await;
    assert!(stage.players_have_it().await && stage.game().await["draft_id"].is_null());
}

#[tokio::test]
async fn a_cancelled_bot_test_is_no_connection_problem() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    stage.bots.hold.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    change(&stage.owner, "job.cancel", stage.test_job().await).await;
    reach(&mut dom, "the reason", |html| {
        html.contains("The bot test ended without a result. Nothing changed for players.")
    })
    .await;
    assert_eq!(stage.published().await, 1);
}

#[tokio::test]
async fn stop_ends_the_bot_test_and_leaves_the_players_alone() {
    let stage = Stage::open().await;
    stage.bots.hold.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("3"));
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    interact(&mut dom, "game-update-stop", None);
    let html = reach(&mut dom, "the end", |html| {
        html.contains("You stopped this. Nothing changed for players, and the rules stay saved.")
    })
    .await;
    assert!(tag(&html, "game-update-stop").is_none());
    let job = stage.test_job().await;
    timeout(Duration::from_secs(30), async {
        loop {
            let now = stage.owner.read::<Value>("job.get", &job).await.unwrap();
            if now.output["state"] == "cancelled" {
                break;
            }
            tokio::select! {
                () = dom.wait_for_work() => dom.render_immediate(&mut NoOpMutations),
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(stage.published().await, 1);
    // The next click starts from the saved rules.
    stage.bots.hold.store(false, Ordering::SeqCst);
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "version 2", |html| {
        html.contains("Players have version 2")
    })
    .await;
}

/// The bots play until `meanwhile` is done. The chain must not undo it.
async fn undone(stage: &Stage, meanwhile: impl AsyncFnOnce(&Client)) -> String {
    change(&stage.owner, "game.scaffold", rules(4)).await;
    stage.bots.hold.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    meanwhile(&stage.owner).await;
    stage.bots.hold.store(false, Ordering::SeqCst);
    reach(&mut dom, "the stop", |html| {
        html.contains("id=\"game-stopped\"")
    })
    .await
}

#[tokio::test]
async fn a_game_closed_while_the_bots_play_stays_closed() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    stage.bots.hold.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    // The page of the update itself still offers to close the game.
    choose(&mut dom, "Close for players");
    reach(&mut dom, "the closing dialog", |html| {
        html.contains("No new players can join.")
    })
    .await;
    press(&mut dom, "Close for players");
    timeout(Duration::from_secs(30), async {
        while !stage.game().await["live"]["host"].is_null() {
            tokio::select! {
                () = dom.wait_for_work() => dom.render_immediate(&mut NoOpMutations),
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    })
    .await
    .unwrap();
    stage.bots.hold.store(false, Ordering::SeqCst);
    let html = reach(&mut dom, "the stop", |html| {
        html.contains("id=\"game-stopped\"")
    })
    .await;
    assert!(
        html.contains("Someone closed this game or opened another version while the update ran. Version 2 is published, but players don’t have it."),
        "{:?}",
        words(&html)
    );
    let game = stage.game().await;
    assert!(game["live"]["host"].is_null() && !stage.players_have_it().await);
}

#[tokio::test]
async fn a_game_taken_back_while_the_bots_play_stays_there() {
    let stage = Stage::open().await;
    let first = stage.game().await["release_id"].clone();
    change(&stage.owner, "game.scaffold", rules(3)).await;
    change(&stage.owner, "game.test", json!({"key":KEY})).await;
    stage.passed().await;
    change(&stage.owner, "game.publish", json!({"key":KEY})).await;
    change(&stage.owner, "game.launch", json!({"key":KEY})).await;
    let html = undone(&stage, async |owner| {
        change(owner, "game.launch", json!({"key":KEY,"release":first})).await;
    })
    .await;
    assert!(
        html.contains("Version 3 is published, but players don’t have it."),
        "{:?}",
        words(&html)
    );
    assert_eq!(stage.game().await["live"]["release_id"], first);
}

impl Stage {
    /// The newest bot test.
    async fn test_job(&self) -> Value {
        let jobs = self.owner.read::<Value>("job.list", &json!({})).await;
        let jobs = jobs.unwrap().output;
        let tests = |job: &&Value| job["operation"] == "game.test";
        let job = jobs.as_array().unwrap().iter().find(tests).unwrap();
        json!({"job_id":job["job_id"]})
    }

    async fn queue(&self) -> Value {
        self.owner
            .read::<Value>("queue.settings.get", &json!({"network_id":self.network}))
            .await
            .unwrap()
            .output
    }

    async fn set_queue(&self, settings: Value) {
        change(
            &self.owner,
            "queue.settings.set",
            json!({"network_id":self.network,"expected_revision":settings["revision"],
                "policy":settings["policy"]}),
        )
        .await;
    }

    /// Somebody in the waiting area who chose this game.
    async fn join_the_line(&self) {
        use atoll_auth::players::Subject;
        use atoll_control::{admission::Authority, queues::Entrance};
        use atoll_routing::seats::Member;
        use atoll_types::{
            InstanceId,
            players::{Destination, Profile},
        };

        let auth = Authenticator::new(self.store.clone());
        let raw: u128 = OperationId::generate().into_ulid().into();
        let player = format!("{raw:032x}").parse().unwrap();
        let proxy = InstanceId::generate();
        let session = auth
            .player_login(
                Subject {
                    network: self.network,
                    player,
                },
                Profile {
                    name: "Early".into(),
                    skin: None,
                },
                Destination {
                    proxy,
                    backend: proxy,
                    world: "atoll:holding".into(),
                },
            )
            .unwrap();
        let subject = auth.player_context(&session).unwrap().principal.id;
        let member = Member {
            player,
            reference: Some(subject.parse().unwrap()),
            epoch: session.session().epoch,
        };
        let group = self.game().await["live"]["group_id"].clone();
        let group = serde_json::from_value(group).unwrap();
        Authority::managed(self.store.clone(), self.network)
            .enqueue_at(member, &Entrance::Menu { group }, &[], Default::default())
            .unwrap();
    }
}

#[tokio::test]
async fn the_dialog_names_changes_that_no_rule_shows() {
    let stage = Stage::open().await;
    let written = change(&stage.owner, "game.scaffold", rules(3)).await;
    let id = |key: &str| {
        let entries = written["entries"].as_array().unwrap();
        let entry = entries.iter().find(|entry| entry["key"] == key);
        entry.unwrap_or_else(|| panic!("{key}: {entries:?}"))["id"].clone()
    };
    let draft = json!({"draft_id":written["draft_id"]});
    let draft = stage
        .owner
        .read::<Value>("kraken.draft.get", &draft)
        .await
        .unwrap()
        .output;
    change(
        &stage.owner,
        "kraken.draft.patch",
        json!({"draft_id":written["draft_id"],"expected":draft["edit_version"],
            "id":id("games:sky-steps/game"),"edits":[{"path":"/events","value":["fireworks"]}]}),
    )
    .await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, REWARD)).await;
    // Only what somebody changed has a line.
    let html = ask(&mut dom, UPDATE).await;
    for line in ["Runs per player: 2 → 3", "Other settings"] {
        assert!(html.contains(line), "{line}: {:?}", words(&html));
    }
    for line in ["The game’s program", "Map</li>", "Light</li>", "(removed)"] {
        assert!(!html.contains(line), "{line}: {:?}", words(&html));
    }
    press(&mut dom, "Cancel");
    interact(&mut dom, REWARD, Some("25"));
    let html = ask(&mut dom, UPDATE).await;
    for line in [
        "Tokens for a win: 10 → 25",
        "This replaces changes made in Content: Other settings.",
    ] {
        assert!(html.contains(line), "{line}: {:?}", words(&html));
    }
}

#[tokio::test]
async fn an_update_gets_through_to_people_in_line_and_keeps_their_room() {
    let stage = Stage::open().await;
    let mut settings = stage.queue().await;
    settings["policy"]["rooms"][0]["minimum"] = json!(3);
    settings["policy"]["rooms"][0]["countdown_seconds"] = json!(30);
    stage.set_queue(settings).await;
    let room = stage.queue().await;
    stage.join_the_line().await;

    change(&stage.owner, "game.scaffold", rules(3)).await;
    let mut dom = stage.page(&stage.session, "overview");
    let html = ask(&mut dom, UPDATE).await;
    assert!(!html.contains("nobody is in line"));
    interact(&mut dom, YES, None);
    reach(&mut dom, "version 2", |html| {
        html.contains("Players have version 2")
    })
    .await;
    assert!(stage.players_have_it().await);
    assert_eq!(stage.queue().await, room);

    // Other places make another room. The dialog says what that needs.
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, PLACES)).await;
    interact(&mut dom, PLACES, Some("6"));
    let html = ask(&mut dom, UPDATE).await;
    assert!(
        html.contains("it can only open while nobody is in line."),
        "{:?}",
        words(&html)
    );
}

#[tokio::test]
async fn a_question_on_the_way_says_that_its_yes_opens_the_version() {
    let stage = Stage::open().await;
    let owner = &stage.owner;
    // Send a draft on its way to a release of its own.
    let publish = async |draft: &Value| {
        let input = json!({"draft_id":draft});
        let current = owner
            .read::<Value>("kraken.draft.get", &input)
            .await
            .unwrap()
            .output;
        let input = json!({"draft_id":draft,"expected":current["edit_version"]});
        let sent = change(owner, "kraken.review.request", input).await;
        let input = json!({"draft_id":draft,"candidate":sent["candidate"]});
        change(owner, "kraken.release.publish", input).await;
    };
    // A game brings only the types it needs itself.
    change(owner, "kraken.schema.install_builtins", json!({})).await;
    let create = json!({"environment":"dev","name":"Greeting"});
    let draft = change(owner, "kraken.draft.create", create.clone()).await["draft_id"].clone();
    let greeting = change(
        owner,
        "kraken.draft.add",
        json!({"draft_id":draft,"expected":0,"key":"hub:greeting","schema":"atoll.message",
        "version":1,"payload":{
            "locales":{"network_default":"en","required":["en"]},"placeholders":{},
            "text":{"translations":{"en":"Welcome"},"packaged":"Welcome"}
        }}),
    )
    .await["entry_id"]
        .clone();
    publish(&draft).await;

    // The game starts to use the text, and then somebody publishes a new one.
    let written = change(owner, "game.scaffold", rules(3)).await;
    let game = written["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == "games:sky-steps/game")
        .unwrap();
    let input = json!({"draft_id":written["draft_id"]});
    let current = owner
        .read::<Value>("kraken.draft.get", &input)
        .await
        .unwrap()
        .output;
    change(
        owner,
        "kraken.draft.patch",
        json!({"draft_id":written["draft_id"],"expected":current["edit_version"],"id":game["id"],
            "edits":[{"path":"/dependencies","value":[{"id":greeting,"kind":"message"}]}]}),
    )
    .await;
    let draft = change(owner, "kraken.draft.create", create).await["draft_id"].clone();
    change(
        owner,
        "kraken.draft.patch",
        json!({"draft_id":draft,"expected":0,"id":greeting,
            "edits":[{"path":"/text/packaged","value":"Welcome aboard"}]}),
    )
    .await;
    publish(&draft).await;

    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    let html = reach(&mut dom, "the question", |html| {
        html.contains("The draft uses hub:greeting")
    })
    .await;
    assert!(
        html.contains("Publish this version and open it to players."),
        "{:?}",
        words(&html)
    );
    assert!(!html.contains("is a separate step"));
    assert!(!stage.game().await["draft_id"].is_null());
    press(&mut dom, "Publish and open");
    reach(&mut dom, "version 4", |html| {
        html.contains("Players have version 4")
    })
    .await;
    assert!(stage.players_have_it().await);
}

#[tokio::test]
async fn a_missing_right_hands_over_through_a_review_without_a_second_test() {
    let stage = Stage::open().await;
    let before = stage.rounds();
    // Somebody who makes games but does not publish.
    change(
        &stage.session,
        "role.create",
        json!({"name":"maker","capabilities":[
            "content.read","content.write","cms.write","maps.read","maps.write","maps.release",
            "network.read","network.write","jobs.read","jobs.cancel"
        ]}),
    )
    .await;
    let maker = member(
        &stage.session,
        &stage.store,
        &stage.base,
        stage.network,
        "maker",
    )
    .await;
    let scoped = maker.clone().with_scope(Scope::Network(stage.network));
    let written = change(&scoped, "game.scaffold", rules(3)).await;

    // Nobody else can publish the draft. The owner learns that before the
    // bots play for nothing.
    let mut dom = stage.page(&stage.session, "overview");
    reach(&mut dom, UPDATE, |html| ready(html, UPDATE)).await;
    interact(&mut dom, UPDATE, None);
    let html = reach(&mut dom, "the author", |html| {
        html.contains("These changes were saved by maker.")
    })
    .await;
    assert!(html.contains("Only maker can go on, or send them for review in Content."));
    assert!(tag(&html, "game-update-review").is_some() && tag(&html, YES).is_none());
    assert_eq!(stage.rounds(), before);

    let mut dom = stage.page(&maker, "overview");
    let html = ask(&mut dom, UPDATE).await;
    assert!(html.contains("Send this version for review in Content after the bot test"));
    interact(&mut dom, YES, None);
    reach(&mut dom, "who goes on", |html| {
        html.contains("This version is ready. Send it for review in Content, then someone who may publish can go on from here.")
    })
    .await;
    assert_eq!(stage.published().await, 1);
    assert_eq!(stage.rounds(), before + 1);
    let draft = json!({"draft_id":written["draft_id"]});
    let version = scoped
        .read::<Value>("kraken.draft.get", &draft)
        .await
        .unwrap()
        .output["edit_version"]
        .clone();
    let sent = change(
        &scoped,
        "kraken.review.request",
        json!({"draft_id":written["draft_id"],"expected":version}),
    )
    .await;
    assert_eq!(sent["status"], "approved", "this network asks no reviewer");

    // The owner goes on from the version that already passed.
    let mut dom = stage.page(&stage.session, "overview");
    let html = ask(&mut dom, UPDATE).await;
    assert!(html.contains("The bots already passed this version."));
    interact(&mut dom, YES, None);
    reach(&mut dom, "version 2", |html| {
        html.contains("Players have version 2")
    })
    .await;
    assert_eq!(stage.rounds(), before + 1);
    assert!(stage.players_have_it().await);
}

#[tokio::test]
async fn a_new_game_is_saved_and_tested_without_questions_and_opened_with_one() {
    let stage = Stage::new().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("4"));
    // A page that was just opened refuses every change until it is connected.
    // It says so and keeps what was typed, so a person presses again.
    loop {
        interact(&mut dom, "game-save", None);
        if !dioxus::ssr::render(&dom).contains("Reconnect and check") {
            break;
        }
        timeout(Duration::from_secs(60), dom.wait_for_work())
            .await
            .expect("the page never connected");
        dom.render_immediate(&mut NoOpMutations);
    }
    let quiet = |html: &str| {
        assert!(!html.contains("class=\"ui-modal"), "{:?}", words(html));
    };
    let html = reach(&mut dom, "the saved rules", |html| {
        quiet(html);
        !html.contains("Unsaved changes") && ready(html, "game-test")
    })
    .await;
    assert!(html.contains("Not open yet, needs a test"));
    interact(&mut dom, "game-test", None);
    // The real job worker can take the test before the page looks at it.
    reach(&mut dom, "the started test", |html| {
        quiet(html);
        html.contains("Waiting for a test server") || html.contains("Bots are playing")
    })
    .await;
    // A page only looks at the job again after a browser timer.
    stage.passed().await;
    let mut dom = stage.page(&stage.session, "overview");
    reach(&mut dom, "the passed test", |html| {
        ready(html, "game-open") && html.contains("Tests passed, ready to open")
    })
    .await;
    assert_eq!(stage.rounds(), 1);

    let html = ask(&mut dom, "game-open").await;
    assert!(html.contains("/play sky-steps or at play-sky-steps.localhost."));
    assert!(html.contains("players per round."));
    interact(&mut dom, YES, None);
    // No server starts here, so the last step stays on its way.
    reach(&mut dom, "the opening room", |html| {
        html.contains("Opening to players")
    })
    .await;
    timeout(Duration::from_secs(60), async {
        while !stage.players_have_it().await {
            dom.wait_for_work().await;
            dom.render_immediate(&mut NoOpMutations);
        }
    })
    .await
    .unwrap();
    assert_eq!(stage.published().await, 1);
}

#[tokio::test]
async fn an_update_that_was_left_behind_leaves_a_note() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    stage.bots.hold.store(true, Ordering::SeqCst);
    let mut dom = stage.page(&stage.session, "overview");
    ask(&mut dom, UPDATE).await;
    interact(&mut dom, YES, None);
    reach(&mut dom, "the bots", |html| {
        html.contains("Bots are playing · 50%")
    })
    .await;
    drop(dom);
    let note = "Sky Steps: The update stopped when you left. Look how far it came.";
    let mut dom = stage.page(&stage.session, "overview");
    reach(&mut dom, "the note", |html| html.contains(note)).await;
    drop(dom);
    // Once is enough.
    let mut dom = stage.page(&stage.session, "overview");
    let html = reach(&mut dom, "the page", |html| {
        tag(html, "game-more-trigger").is_some()
    })
    .await;
    assert!(!html.contains(note));
}

#[tokio::test]
async fn the_rules_hold_the_players_needed_and_the_wait() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    let html = reach(&mut dom, "the wait", |html| ready(html, "game-wait-time")).await;
    let first = html.find("Before a round starts").unwrap();
    assert!(first < html.find("game-wait-minimum").unwrap());
    assert!(html.contains("A round starts with"));
    assert!(tag(&html, "game-wait-save").is_none());
    interact(&mut dom, "game-wait-minimum", Some("3"));
    interact(&mut dom, "game-wait-time", Some("1 min 15 s"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("A round starts with 3 players after 75 seconds"));
    // These numbers are no part of a version, so no update is waiting.
    assert!(html.contains("New rounds use it at once.") && tag(&html, UPDATE).is_none());
    interact(&mut dom, "game-wait-save", None);
    reach(&mut dom, "the plan", |html| {
        html.contains("Save settings for Sky Steps") && html.contains("Players joining")
    })
    .await;
    press(&mut dom, "Save settings for Sky Steps");
    reach(&mut dom, "the saved wait", |html| {
        tag(html, "game-wait-save").is_none()
            && html.contains("A round starts with 3 players after 75 seconds")
            && !html.contains("Players joining")
    })
    .await;
    let room = stage.queue().await["policy"]["rooms"][0].clone();
    assert_eq!(room["minimum"], 3);
    assert_eq!(room["countdown_seconds"], 75);
    assert_eq!(stage.published().await, 1);
    // Servers leads there instead of a second form.
    let path = Route::queues(Some(stage.network)).to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(stage.session.clone());
    dom.rebuild_in_place();
    reach(&mut dom, "the servers", |html| {
        html.contains("Nobody is waiting.") && ready(html, "servers-more-trigger")
    })
    .await;
    interact(&mut dom, "servers-more-trigger", None);
    interact(&mut dom, "servers-more-menu-item-0", None);
    let html = reach(&mut dom, "the game", |html| {
        html.contains("Each game keeps these numbers in its rules.")
    })
    .await;
    assert!(html.contains("href=\"/games/sky-steps") && html.contains("tab=rules"));
    assert!(tag(&html, "queue-minimum").is_none());
}

#[tokio::test]
async fn a_refresh_cannot_turn_the_old_name_into_a_new_rename() {
    fn app() -> Element {
        let mut tick = use_signal(|| 0u64);
        use_context_provider(|| crate::games::TestClock(tick));
        rsx! { button { id:"tick", onclick:move |_| tick += 1 } App {} }
    }
    let stage = Stage::open().await;
    let path = Route::game_tab(stage.network, KEY, "overview").to_string();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(app)
        .with_root_context(history)
        .with_root_context(stage.session.clone());
    dom.rebuild_in_place();
    reach(&mut dom, "the game", |html| {
        ready(html, "game-more-trigger")
    })
    .await;
    choose(&mut dom, "Rename");
    let mut newer = rules(2);
    newer["name"] = json!("Cloud Steps");
    change(&stage.owner, "game.scaffold", newer).await;
    interact(&mut dom, "tick", None);
    let html = reach(&mut dom, "the new name", |html| {
        html.contains(">Cloud Steps</h1>")
    })
    .await;
    assert!(html.contains("This game changed"));
    assert!(tag(&html, "game-rename-save").unwrap().contains("disabled"));
    interact(&mut dom, "game-name", Some("Third name"));
    assert!(!ready(&dioxus::ssr::render(&dom), "game-rename-save"));
}

#[tokio::test]
async fn a_new_name_needs_no_visit_to_the_rules() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "overview");
    reach(&mut dom, "the page", |html| {
        tag(html, "game-more-trigger").is_some()
    })
    .await;
    choose(&mut dom, "Rename");
    interact(&mut dom, "game-name", Some(" "));
    assert!(!ready(&dioxus::ssr::render(&dom), "game-rename-save"));
    interact(&mut dom, "game-name", Some("Cloud Steps"));
    reach(&mut dom, "the button", |html| {
        ready(html, "game-rename-save")
    })
    .await;
    interact(&mut dom, "game-rename-save", None);
    let html = reach(&mut dom, "the new name", |html| {
        html.contains(">Cloud Steps</h1>")
    })
    .await;
    assert!(tag(&html, "game-rename-save").is_none());
    let game = stage.game().await;
    assert_eq!(game["name"], "Cloud Steps");
    // Players keep the version and see no difference.
    assert!(game["draft_id"].is_null() && stage.players_have_it().await);
}

#[tokio::test]
async fn the_map_link_respects_edits_kept_across_game_tabs() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("3"));
    let overview = Route::game_tab(stage.network, KEY, "overview").to_string();
    press(&mut dom, &overview);
    reach(&mut dom, "the map", |html| {
        html.contains("games-map-link") && html.contains("You have unsaved rules")
    })
    .await;
    press(&mut dom, "Open map");
    assert!(dioxus::ssr::render(&dom).contains("Leave without saving?"));
}

#[tokio::test]
async fn cancelling_sign_out_keeps_unsaved_rules() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("3"));
    interact(&mut dom, "studio-account-trigger", None);
    press(&mut dom, "Sign out");
    assert!(dioxus::ssr::render(&dom).contains("Sign out anyway"));
    press(&mut dom, "Cancel");
    let html = dioxus::ssr::render(&dom);
    assert!(!html.contains("Sign out anyway"));
    assert!(tag(&html, RUNS).unwrap().contains("value=\"3\""));
}

#[tokio::test]
async fn unsaved_rules_ask_before_they_are_left_behind() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("3"));
    reach(&mut dom, "the save bar", |html| {
        html.contains("Unsaved changes")
    })
    .await;
    choose(&mut dom, "View server");
    reach(&mut dom, "the question", |html| {
        html.contains("Leave without saving?")
    })
    .await;
    press(&mut dom, "Cancel");
    let html = reach(&mut dom, "the rules again", |html| {
        !html.contains("Leave without saving?")
    })
    .await;
    assert!(tag(&html, RUNS).unwrap().contains("value=\"3\""));
}

#[tokio::test]
async fn removing_a_refused_checkpoint_unblocks_the_remaining_edits() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("3"));
    interact(
        &mut dom,
        "game-values-markers-checkpoint_2-min-1",
        Some("0"),
    );
    interact(&mut dom, UPDATE, None);
    reach(&mut dom, "the refused checkpoint", |html| {
        html.contains("1 rule needs a look")
    })
    .await;
    interact(&mut dom, "game-remove-checkpoints", None);
    let html = dioxus::ssr::render(&dom);
    assert!(ready(&html, "game-save") && ready(&html, UPDATE));
    assert!(tag(&html, RUNS).unwrap().contains("value=\"3\""));
    interact(&mut dom, UPDATE, None);
    reach(&mut dom, "review", |html| ready(html, YES)).await;
}

#[tokio::test]
async fn a_wrong_number_has_one_message_and_a_way_back_to_it() {
    let stage = Stage::open().await;
    let mut dom = stage.page(&stage.session, "rules");
    reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    interact(&mut dom, RUNS, Some("23"));
    // Nobody is interrupted while typing.
    assert!(!dioxus::ssr::render(&dom).contains("Choose 1 to 10"));
    leave(&mut dom, RUNS);
    let html = reach(&mut dom, "the message", |html| {
        html.contains("Choose 1 to 10")
    })
    .await;
    assert_eq!(html.matches("Choose 1 to 10").count(), 1);
    let links = words(&html)
        .into_iter()
        .filter(|text| *text == "1 rule needs a look");
    assert_eq!(links.count(), 1);
    assert!(!html.contains("Error details") && !html.contains("/values/"));
    assert!(tag(&html, UPDATE).unwrap().contains("disabled"));
    assert!(tag(&html, "game-save").unwrap().contains("disabled"));
    interact(&mut dom, "game-look", None);
    interact(&mut dom, RUNS, Some("3"));
    let html = reach(&mut dom, "the button", |html| ready(html, UPDATE)).await;
    assert!(!html.contains("needs a look") && !html.contains("Choose 1 to 10"));
    // The dialog shows the rules of the click. Typing waits for it.
    interact(&mut dom, UPDATE, None);
    let html = dioxus::ssr::render(&dom);
    assert!(tag(&html, RUNS).unwrap().contains("readonly=true"));
    reach(&mut dom, "the dialog", |html| ready(html, YES)).await;
    // The tokens for a win have a limit that only the server knows.
    press(&mut dom, "Cancel");
    interact(&mut dom, REWARD, Some("0"));
    interact(&mut dom, UPDATE, None);
    let html = reach(&mut dom, "the refused reward", |html| {
        html.contains("1 rule needs a look")
    })
    .await;
    assert!(
        tag(&html, YES).is_none()
            && tag(&html, REWARD)
                .unwrap()
                .contains("aria-invalid=\"true\"")
    );
}
