//! Whole jobs about one player, from the page to what the host was asked:
//! stop somebody, take it back, close a report, answer an appeal.
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

use atoll_auth::players::Subject;
use atoll_types::{
    InstanceId, Scope,
    moderation::SanctionId,
    players::{Destination, PlayerRef, Profile},
};
use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
    response::{IntoResponse, Response},
};

use super::*;

/// A host that writes down every change it was asked for. It can carry one
/// out and lose the answer.
pub(crate) struct Host {
    pub owner: Client,
    pub server: tokio::task::JoinHandle<()>,
    base: String,
    lost: Arc<Mutex<Option<String>>>,
    applied: Arc<Mutex<Vec<(String, Value)>>>,
    busy: Arc<Mutex<BTreeSet<String>>>,
}

impl Host {
    pub(crate) async fn start(store: &Store) -> Self {
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let token = auth.login("owner", &password, "fixture").unwrap().token;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let lost = Arc::new(Mutex::new(None::<String>));
        let applied = Arc::new(Mutex::new(Vec::new()));
        let busy = Arc::new(Mutex::new(BTreeSet::<String>::new()));
        let (losing, seen, refusing) = (lost.clone(), applied.clone(), busy.clone());
        let api = Api::new(atoll_auth::registry().unwrap(), store.clone())
            .with_origin(base.clone())
            .with_authenticator(auth);
        let router = api
            .router()
            .layer(from_fn(move |request: Request, next: Next| {
                let path = request.uri().path();
                let operation = path.strip_prefix("/v1/operations/").unwrap_or_default();
                let refused = refusing.lock().unwrap().remove(operation);
                let (lost, applied) = (losing.clone(), seen.clone());
                async move {
                    if refused {
                        return too_many();
                    }
                    pass(request, next, lost, applied).await
                }
            }));
        let svc = router.into_make_service_with_connect_info::<SocketAddr>();
        let server = tokio::spawn(async move { axum::serve(listener, svc).await.unwrap() });
        Self {
            owner: Client::new(&base).unwrap().cookie(token),
            server,
            base,
            lost,
            applied,
            busy,
        }
    }

    /// The next request for each of these comes when the host has too many.
    fn refuse(&self, operations: &[&str]) {
        let mut busy = self.busy.lock().unwrap();
        busy.extend(operations.iter().map(|name| (*name).to_owned()));
    }

    /// The next answer to this change does not arrive. The change does.
    pub(crate) fn lose(&self, operation: &str) {
        *self.lost.lock().unwrap() = Some(operation.into());
    }

    /// What was asked for since the last look.
    fn applied(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.applied.lock().unwrap())
    }

    fn names(&self) -> Vec<String> {
        self.applied().into_iter().map(|(name, _)| name).collect()
    }
}

fn too_many() -> Response {
    let mut error = atoll_types::ApiError::new(
        atoll_types::ErrorCode::RateLimited,
        "Request limit exceeded",
    );
    error.retryable = true;
    (StatusCode::TOO_MANY_REQUESTS, axum::Json(error)).into_response()
}

async fn pass(
    request: Request,
    next: Next,
    lost: Arc<Mutex<Option<String>>>,
    applied: Arc<Mutex<Vec<(String, Value)>>>,
) -> Response {
    let (parts, body) = request.into_parts();
    let operation = parts
        .uri
        .path()
        .strip_prefix("/v1/operations/")
        .unwrap_or_default()
        .to_owned();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    let call = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
    let writes = call["mode"] == "apply";
    if writes {
        let entry = (operation.clone(), call["input"].clone());
        applied.lock().unwrap().push(entry);
    }
    let answer = next
        .run(Request::from_parts(parts, Body::from(bytes)))
        .await;
    if writes
        && lost
            .lock()
            .unwrap()
            .take_if(|name| *name == operation)
            .is_some()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    answer
}

struct Job {
    host: Host,
    store: Store,
    network: NetworkId,
    /// The owner in this network.
    client: Client,
    player: PlayerRef,
    _tmp: tempfile::TempDir,
}

async fn job() -> Job {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let host = Host::start(&store).await;
    let network = sample_network(&host.owner, &store).await;
    let client = host.owner.clone().with_scope(Scope::Network(network));
    Authenticator::new(store.clone())
        .player_login(
            Subject {
                network,
                player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
            },
            Profile {
                name: "Diver".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "cove".into(),
            },
        )
        .unwrap();
    let player = client
        .read("player.lookup", &json!({"name":"Diver"}))
        .await
        .unwrap()
        .output;
    host.applied();
    Job {
        host,
        store,
        network,
        client,
        player,
        _tmp: tmp,
    }
}

impl Job {
    fn show(&self, client: &Client, path: &str) -> VirtualDom {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client.clone());
        dom.rebuild_in_place();
        dom
    }

    async fn panel(&self, client: &Client) -> VirtualDom {
        let mut dom = self.show(client, &crate::player::permalink(self.network, self.player));
        settle(&mut dom, "the panel of the player", |html| {
            html.contains("profile-sanction") && html.contains("player-heading")
        })
        .await;
        dom
    }

    async fn decisions(&self) -> Vec<Value> {
        let page = self
            .client
            .read::<Value>("sanction.list", &json!({"subject":self.player}))
            .await
            .unwrap()
            .output;
        page["items"].as_array().unwrap().clone()
    }

    async fn cases(&self, status: &str) -> Vec<Value> {
        crate::control::list(
            &self.client,
            "moderation.case.list",
            json!({"status":status,"limit":100}),
        )
        .await
        .unwrap()
    }

    async fn report(&self) -> String {
        let filed = change(
            &self.client,
            "moderation.case.open",
            json!({"subject":self.player,"reason":"Diver is rude"}),
        )
        .await;
        self.host.applied();
        filed["case_id"].as_str().unwrap().to_owned()
    }
}

/// The button in the question, which has the same words as the one before it.
fn confirm(dom: &mut VirtualDom) {
    let html = dioxus::ssr::render(dom);
    let id = html
        .split("id=\"")
        .filter_map(|part| part.split_once('"').map(|(id, _)| id))
        .find(|id| id.starts_with("plan-review-") && id.ends_with("-confirm"))
        .expect("no question is open")
        .to_owned();
    interact(dom, &id, None);
}

/// Press a button as soon as a person can. A page that was just opened refuses
/// every change until it is connected.
async fn press(dom: &mut VirtualDom, id: &str) {
    settle(dom, &format!("a button {id} to press"), |html| {
        ready(html, id)
    })
    .await;
    interact(dom, id, None);
}

/// The button in the panel that takes a penalty back.
fn undo(html: &str) -> Option<String> {
    starting_with(html, "undo-san_")
}

/// The same button in the list of everybody who is stopped. The list stays
/// beside the panel.
fn undo_in_list(html: &str) -> Option<String> {
    starting_with(html, "stopped-undo-san_")
}

fn starting_with(html: &str, start: &str) -> Option<String> {
    html.split("id=\"")
        .filter_map(|part| part.split_once('"').map(|(id, _)| id))
        .find(|id| id.starts_with(start))
        .map(str::to_owned)
}

/// A panel that opens by its address asks for more at once than the host
/// answers one account. Nothing of it may stay empty.
#[tokio::test]
async fn a_busy_host_leaves_no_hole_in_a_panel() {
    let job = job().await;
    let reads = [
        "account.list",
        "moderation.case.list",
        "player.directory",
        "player.list",
        "player.resolve",
        "player.sessions",
        "sanction.list",
        "sanction.search",
    ];
    job.host.refuse(&reads);
    let mut dom = job.panel(&job.host.owner).await;
    interact(&mut dom, "profile-sanction", None);
    // The names of the team come last, after everything about the player.
    let left = || job.host.busy.lock().unwrap().clone();
    let page = settle(&mut dom, "the whole panel after every read", |html| {
        html.contains(">Mute for 10 minutes<")
            && html.contains("First seen")
            && html.contains("profile-visits")
            && left().is_empty()
    })
    .await;
    for hole in ["Try again", "Try loading", "Couldn’t"] {
        assert!(!page.contains(hole), "{hole}");
    }
    job.host.server.abort();
}

#[tokio::test]
async fn an_owner_mutes_with_one_question_and_takes_it_back() {
    let job = job().await;
    let mut dom = job.panel(&job.host.owner).await;
    interact(&mut dom, "profile-sanction", None);
    settle(&mut dom, "the choice", |html| {
        html.contains(">Mute for 10 minutes<") && html.contains("For ever")
    })
    .await;
    interact(&mut dom, "profile-reason", Some("Please stop spamming"));
    press(&mut dom, "profile-review").await;
    let question = settle(&mut dom, "the one question", |html| {
        html.contains("Mute Diver for 10 minutes?")
    })
    .await;
    assert!(question.contains("can’t write to anybody until"));
    assert!(question.contains("Diver reads: “Please stop spamming”."));
    assert!(job.host.names().is_empty(), "a question changes nothing");
    // The mute happens, but its answer does not arrive.
    job.host.lose("sanction.issue");
    confirm(&mut dom);
    settle(&mut dom, "what exists and the way on", |html| {
        html.contains("The report is saved.") && html.contains("action-retry")
    })
    .await;
    interact(&mut dom, "action-retry", None);
    // The mute shows as soon as the page reads it again, and the page says how
    // long the rest of the decision takes.
    let muted = settle(&mut dom, "the mute under the name", |html| {
        html.contains("Muted until")
            && undo(html).is_some()
            && !html.contains("action-retry")
            && !html.contains("Saving the decision")
    })
    .await;
    assert!(muted.contains("“Please stop spamming”"));
    let applied = job.host.applied();
    let issued: Vec<_> = applied
        .iter()
        .filter(|(name, _)| name == "sanction.issue")
        .collect();
    assert_eq!(issued.len(), 1, "a lost answer never mutes twice");
    assert_eq!(
        issued[0].1["kind"]["mute"]["channels"],
        json!([
            "atoll:all",
            "clan",
            "direct",
            "global",
            "party",
            "public",
            "team"
        ])
    );
    let decided = job.decisions().await;
    assert_eq!(decided.len(), 1);
    assert_eq!(decided[0]["issuance"]["reason"], "Please stop spamming");
    let done = job.cases("resolved").await;
    assert_eq!(done.len(), 1, "the report stands under Done");
    assert_eq!(done[0]["case"]["id"], decided[0]["case_id"]);

    // The page of all players says so too, with the same way back.
    let mut players = job.show(
        &job.host.owner,
        &format!("/players?network={}", job.network),
    );
    let list = settle(&mut players, "who is stopped now", |html| {
        html.contains("1 person is muted") && undo_in_list(html).is_some()
    })
    .await;
    assert!(list.contains("“Please stop spamming”"));

    interact(&mut dom, &undo(&muted).unwrap(), None);
    let question = settle(&mut dom, "the question before", |html| {
        html.contains("Unmute Diver?")
    })
    .await;
    assert!(question.contains("Diver can write again at once. The mute stays in the history."));
    assert!(question.contains("You decided this yourself."));
    assert!(question.contains("value=\"Taken back\""));
    job.host.lose("sanction.revoke");
    interact(&mut dom, "undo-confirm", None);
    settle(&mut dom, "the lost answer", |html| {
        html.contains("Couldn’t confirm the result.") && ready(html, "undo-confirm")
    })
    .await;
    interact(&mut dom, "undo-confirm", None);
    let free = settle(&mut dom, "a player who writes again", |html| {
        undo(html).is_none()
            && undo_in_list(html).is_none()
            && html.contains("taken back by the same person")
    })
    .await;
    assert!(!free.contains("Muted until"));
    assert_eq!(job.host.names(), ["sanction.revoke"]);
    let decided = job.decisions().await;
    let changes = decided[0]["adjustments"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["own_decision"], true);
    assert_eq!(changes[0]["decision"]["reason"], "Taken back");
    job.host.server.abort();
}

#[tokio::test]
async fn an_owner_shortens_a_ban_from_the_list_of_players() {
    let job = job().await;
    let case = job.report().await;
    let issue = crate::staff::sanctions::issue_input(
        job.player,
        0,
        Some(case.parse().unwrap()),
        "Griefing",
        atoll_types::moderation::SanctionKind::Ban,
        None,
    );
    change(&job.client, "sanction.issue", issue).await;
    job.host.applied();
    let mut dom = job.show(
        &job.host.owner,
        &format!("/players?network={}", job.network),
    );
    let list = settle(&mut dom, "the ban without an end", |html| {
        html.contains("1 person is banned") && html.contains("Banned for ever")
    })
    .await;
    press(&mut dom, &undo_in_list(&list).unwrap()).await;
    settle(&mut dom, "the question", |html| {
        html.contains("Unban Diver?")
    })
    .await;
    interact(&mut dom, "undo-kind", Some("3600"));
    let later = settle(&mut dom, "the later end", |html| {
        html.contains("Unban in 1 hour")
    })
    .await;
    assert!(later.contains("Diver can join again in 1 hour."));
    interact(&mut dom, "undo-confirm", None);
    settle(&mut dom, "the new end", |html| {
        html.contains("Banned until") && !html.contains("undo-confirm")
    })
    .await;
    assert_eq!(job.host.names(), ["sanction.reduce"]);
    job.host.server.abort();
}

#[tokio::test]
async fn a_moderator_gets_no_offer_that_the_host_refuses() {
    let job = job().await;
    let moderator = member(
        &job.host.owner,
        &job.store,
        &job.host.base,
        job.network,
        "moderator",
    )
    .await;
    job.host.applied();
    let mut dom = job.panel(&moderator).await;
    interact(&mut dom, "profile-sanction", None);
    let form = settle(&mut dom, "the choice", |html| {
        html.contains(">Mute for 10 minutes<")
    })
    .await;
    assert!(form.contains("7 days") && !form.contains("For ever"));
    interact(&mut dom, "profile-kind", Some("ban"));
    interact(&mut dom, "profile-length", Some("604800"));
    interact(&mut dom, "profile-reason", Some("Griefing"));
    press(&mut dom, "profile-review").await;
    settle(&mut dom, "the question", |html| {
        html.contains("Ban Diver for 7 days?")
    })
    .await;
    confirm(&mut dom);
    let banned = settle(&mut dom, "the ban", |html| {
        html.contains("Banned until")
            && html
                .contains("You did this yourself, so somebody else from the team has to lift it.")
    })
    .await;
    assert!(undo(&banned).is_none() && undo_in_list(&banned).is_none());
    assert_eq!(
        job.host.names(),
        [
            "moderation.case.open",
            "moderation.case.claim",
            "sanction.issue",
            "moderation.case.resolve"
        ]
    );
    // Somebody else may, and the history does not call it their own.
    let mut dom = job.panel(&job.host.owner).await;
    let html = settle(&mut dom, "the way back for the owner", |html| {
        undo(html).is_some()
    })
    .await;
    press(&mut dom, &undo(&html).unwrap()).await;
    settle(&mut dom, "the question", |html| {
        html.contains("Unban Diver?") && !html.contains("You decided this yourself.")
    })
    .await;
    interact(&mut dom, "undo-confirm", None);
    settle(&mut dom, "the end of the ban", |html| {
        html.contains("The ban was taken back. Taken back")
    })
    .await;
    job.host.server.abort();
}

#[tokio::test]
async fn a_report_is_closed_with_the_reason_that_was_typed() {
    let job = job().await;
    let case = job.report().await;
    let mut dom = job.show(
        &job.host.owner,
        &format!("/support?network={}&case={case}", job.network),
    );
    let html = settle(&mut dom, "the report", |html| html.contains("report-close")).await;
    // Nobody shares the work, so nobody has to take it.
    for absent in ["I’ll take it", "Claim", "Nothing wrong", "has this"] {
        assert!(!html.contains(absent), "{absent}");
    }
    press(&mut dom, "report-close").await;
    let question = settle(&mut dom, "the question", |html| {
        html.contains("Close the report about Diver?")
    })
    .await;
    assert!(question.contains("Nothing happens to Diver. The report stays under Done."));
    assert!(question.contains("value=\"Nothing wrong\""));
    interact(
        &mut dom,
        "close-report-reason",
        Some("Talked to Diver, who stops"),
    );
    job.host.lose("moderation.case.resolve");
    interact(&mut dom, "close-report-confirm", None);
    settle(&mut dom, "the closed report", |html| {
        !html.contains("report-close") && html.contains("Talked to Diver, who stops")
    })
    .await;
    assert_eq!(
        job.host.names(),
        ["moderation.case.claim", "moderation.case.resolve"]
    );
    let done = job.cases("resolved").await;
    assert_eq!(done.len(), 1);
    assert!(job.decisions().await.is_empty());
    job.host.server.abort();
}

#[tokio::test]
async fn an_answer_to_an_appeal_takes_it_by_itself() {
    answer_appeal(false).await;
}

#[tokio::test]
async fn the_next_appeal_in_the_same_case_starts_with_an_empty_answer() {
    answer_appeal(true).await;
}

fn file_in_game(job: &Job, sanction: SanctionId, statement: &str) {
    use atoll_moderation::appeals;
    job.store
        .write(|tx| {
            Ok(appeals::file(
                tx,
                job.network,
                job.player,
                sanction,
                statement,
                appeals::Via::Game,
                atoll_types::Timestamp::now(),
            )?)
        })
        .unwrap();
}

async fn ban_for_appeal(job: &Job, another_pending: bool) -> (String, SanctionId) {
    use atoll_types::moderation::SanctionKind;
    let moderator = member(
        &job.host.owner,
        &job.store,
        &job.host.base,
        job.network,
        "moderator",
    )
    .await
    .with_scope(Scope::Network(job.network));
    let case = job.report().await;
    if another_pending {
        let mute = crate::staff::sanctions::issue_input(
            job.player,
            0,
            Some(case.parse().unwrap()),
            "Spam",
            SanctionKind::Mute {
                channels: ["public".into()].into(),
            },
            Some(600),
        );
        let issued = change(&moderator, "sanction.issue", mute).await;
        file_in_game(
            job,
            serde_json::from_value(issued["id"].clone()).unwrap(),
            "Wrong chat",
        );
    }
    let issue = crate::staff::sanctions::issue_input(
        job.player,
        u64::from(another_pending),
        Some(case.parse().unwrap()),
        "Griefing",
        SanctionKind::Ban,
        Some(604_800),
    );
    let issued = change(&moderator, "sanction.issue", issue).await;
    (case, serde_json::from_value(issued["id"].clone()).unwrap())
}

async fn answer_appeal(another_pending: bool) {
    let job = job().await;
    let (case, sanction) = ban_for_appeal(&job, another_pending).await;
    file_in_game(&job, sanction, "It was my brother");
    job.host.applied();
    if !another_pending {
        // The case can load even when the first workspace refresh is busy.
        job.host.refuse(&["network.join"]);
    }
    let mut dom = job.show(
        &job.host.owner,
        &format!("/support?network={}&case={case}", job.network),
    );
    // The menu is visible even while disconnected. Its trigger becomes
    // available when the workspace can accept changes. A question keeps the
    // name that the page knew when it was opened.
    settle(&mut dom, "the appeal and its answers", |html| {
        ready(html, "report-actions-trigger")
            && html.contains(">Diver</button></h2>")
            && html.contains("It was my brother")
            && html.contains(">Keep the ban<")
            && html.contains(">Take back the ban<")
    })
    .await;
    assert!(job.host.busy.lock().unwrap().is_empty());
    interact(&mut dom, "appeal-outcome", Some("uphold"));
    let form = dioxus::ssr::render(&dom);
    assert!(!form.contains("appeal-allow-another") && !form.contains("with the code"));
    interact(&mut dom, "appeal-outcome", Some("lift"));
    interact(&mut dom, "appeal-reason", Some("Believable"));
    interact(&mut dom, "appeal-response", Some("Welcome back"));
    press(&mut dom, "appeal-decide").await;
    settle(&mut dom, "the question", |html| {
        html.contains("Take back the ban?") && html.contains("Diver reads: “Welcome back”.")
    })
    .await;
    job.host.lose("moderation.appeal.decide");
    confirm(&mut dom);
    settle(&mut dom, "the lost answer", |html| {
        html.contains("action-retry") || html.contains("Taken back</strong>")
    })
    .await;
    if dioxus::ssr::render(&dom).contains("action-retry") {
        interact(&mut dom, "action-retry", None);
    }
    let page = settle(&mut dom, "the decided appeal", |html| {
        html.contains("Taken back</strong>")
            && if another_pending {
                html.contains("Wrong chat") && html.contains(">Keep the mute<")
            } else {
                !html.contains("appeal-decide")
            }
    })
    .await;
    assert!(page.contains("Welcome back"));
    if another_pending {
        assert!(!page.contains("value=\"Believable\""));
        assert!(!page.contains("value=\"Welcome back\""));
        assert!(!ready(&page, "appeal-decide"));
    }
    assert_eq!(
        job.host.names(),
        ["moderation.case.claim", "moderation.appeal.decide"]
    );
    let decided = job.decisions().await;
    let ban = decided
        .iter()
        .find(|row| row["original"]["id"] == json!(sanction))
        .unwrap();
    assert_eq!(ban["adjustments"].as_array().unwrap().len(), 1);
    job.host.server.abort();
}

#[tokio::test]
async fn a_moderator_can_invite_one_more_appeal_from_the_code_holder() {
    use atoll_moderation::appeals::web::Issuer;
    use atoll_types::Timestamp;

    let job = job().await;
    let (case, sanction) = ban_for_appeal(&job, false).await;
    let issuer = Issuer::new(
        job.store.clone(),
        job.network,
        [42; 32],
        "https://example.org".into(),
    );
    let notice = issuer
        .issue(job.player, sanction, Timestamp::now())
        .unwrap()
        .unwrap();
    let (_, code) = notice.split_once("Code: ").unwrap();
    let file = |statement: &str, attempt| {
        job.store
            .write(|tx| Ok(issuer.file(tx, code, statement, attempt, Timestamp::now())?))
            .unwrap()
    };
    file("Please check the logs", 1);
    job.host.applied();
    let path = format!("/support?network={}&case={case}", job.network);
    let mut dom = job.show(&job.host.owner, &path);
    let html = settle(
        &mut dom,
        "the code notice in the inbox and the appeal",
        |html| {
            html.matches(">Sent on the web by someone with the code.<")
                .count()
                >= 2
                && html.contains("Please check the logs")
                && html.contains(">Keep the ban<")
        },
    )
    .await;
    assert!(!html.contains(code));
    interact(&mut dom, "appeal-outcome", Some("reduce"));
    interact(&mut dom, "appeal-allow-another", Some("true"));
    interact(&mut dom, "appeal-outcome", Some("lift"));
    assert!(!dioxus::ssr::render(&dom).contains("appeal-allow-another"));
    interact(&mut dom, "appeal-outcome", Some("uphold"));
    let html = dioxus::ssr::render(&dom);
    assert!(html.split('<').any(|part| {
        part.split_once('>').is_some_and(|(tag, _)| {
            tag.contains("id=\"appeal-allow-another\"") && tag.contains("aria-checked=\"false\"")
        })
    }));
    interact(&mut dom, "appeal-allow-another", Some("true"));
    interact(&mut dom, "appeal-reason", Some("Check the server time"));
    interact(
        &mut dom,
        "appeal-response",
        Some("Tell us when it happened"),
    );
    press(&mut dom, "appeal-decide").await;
    settle(
        &mut dom,
        "the answer and permission for a second appeal",
        |html| {
            html.contains("Anyone with the code can read “Tell us when it happened”.")
                && html.contains("The same code can be used to appeal once more.")
        },
    )
    .await;
    confirm(&mut dom);
    settle(&mut dom, "the recorded permission", |html| {
        html.contains("The team allowed one more appeal.") && !html.contains("appeal-decide")
    })
    .await;
    let applied = job.host.applied();
    assert_eq!(applied.len(), 2);
    assert_eq!(applied[1].0, "moderation.appeal.decide");
    assert_eq!(applied[1].1["allow_another"], true);
    drop(dom);
    file("Just before noon", 2);
    let mut dom = job.show(&job.host.owner, &path);
    settle(&mut dom, "the second appeal", |html| {
        html.contains("Just before noon") && html.contains(">Keep the ban<")
    })
    .await;
    interact(&mut dom, "appeal-outcome", Some("uphold"));
    assert!(!dioxus::ssr::render(&dom).contains("appeal-allow-another"));
    job.host.server.abort();
}
