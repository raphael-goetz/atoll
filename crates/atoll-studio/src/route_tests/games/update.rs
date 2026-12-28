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
const UPDATE: &str = "game-update-start";
const YES: &str = "game-update-confirm";

/// Open the dialog of the blue button.
async fn ask(dom: &mut VirtualDom, button: &str) -> String {
    reach(dom, button, |html| ready(html, button)).await;
    interact(dom, button, None);
    reach(dom, "the dialog", |html| ready(html, YES)).await
}

#[tokio::test]
async fn one_dialog_takes_a_changed_rule_to_the_players() {
    let stage = Stage::open().await;
    let before = stage.rounds();
    let mut dom = stage.page(&stage.session, "rules");
    let html = reach(&mut dom, "the rules", |html| ready(html, RUNS)).await;
    assert!(html.contains("Open, ") && tag(&html, UPDATE).is_none());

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
async fn a_missing_right_hands_over_without_a_second_test() {
    let stage = Stage::open().await;
    change(&stage.owner, "game.scaffold", rules(3)).await;
    let before = stage.rounds();
    let member = member(
        &stage.session,
        &stage.store,
        &stage.base,
        stage.network,
        "developer",
    )
    .await;
    let mut dom = stage.page(&member, "overview");
    let html = ask(&mut dom, UPDATE).await;
    assert!(html.contains("You can’t publish content. This stops after the bot test"));
    interact(&mut dom, YES, None);
    reach(&mut dom, "who goes on", |html| {
        html.contains("Ask someone who may publish content to go on from here.")
    })
    .await;
    assert_eq!(stage.published().await, 1);
    assert_eq!(stage.rounds(), before + 1);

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
    interact(&mut dom, "game-save", None);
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
    reach(&mut dom, "the started test", |html| {
        quiet(html);
        html.contains("Waiting for a test server")
    })
    .await;
    // A page only looks at the job again after a browser timer.
    stage.passed().await;
    let mut dom = stage.page(&stage.session, "overview");
    let html = reach(&mut dom, "the passed test", |html| ready(html, "game-open")).await;
    assert!(html.contains("Tests passed, ready to open"));
    assert_eq!(stage.rounds(), 1);

    let html = ask(&mut dom, "game-open").await;
    assert!(html.contains("Players can join at play-sky-steps.localhost."));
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
}
