#![cfg(not(target_arch = "wasm32"))]

use std::net::{Ipv4Addr, SocketAddr};

use atoll_api::Api;
use atoll_auth::{Authenticator, players::Subject};
use atoll_chat::{Audience, Enforcement, Pipeline, Preference};
use atoll_store::Store;
use atoll_types::{
    OperationId,
    chat::{Configuration, Message, Origin, Route as ChatRoute},
    moderation::{Check, CheckContext},
    players::{Destination, Profile},
};
use tokio::net::TcpListener;

use super::*;
use crate::route_tests::{change, open, sample_network};

struct Everyone(Vec<PlayerRef>);

impl Audience for Everyone {
    fn candidates(&self, _: &ChatRoute) -> &[PlayerRef] {
        &self.0
    }
    fn reply_target(&self, _: PlayerRef) -> Option<PlayerRef> {
        None
    }
    fn member(&self, _: PlayerRef, _: &ChatRoute) -> bool {
        true
    }
    fn muted(&self, _: PlayerRef, _: &ChatRoute) -> bool {
        false
    }
    fn blocked(&self, _: PlayerRef, _: PlayerRef) -> bool {
        false
    }
    fn visible(&self, _: PlayerRef, _: PlayerRef) -> bool {
        true
    }
    fn preference(&self, _: PlayerRef, _: &ChatRoute) -> Preference {
        Preference::Receive
    }
}

struct Served {
    owner: Client,
    base: String,
    store: Store,
    network: NetworkId,
    server: tokio::task::JoinHandle<()>,
}

async fn listen(
    store: &Store,
    history: Option<atoll_chat::evidence::History>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut api = Api::new(atoll_auth::registry().unwrap(), store.clone())
        .with_origin(base.clone())
        .with_authenticator(Authenticator::new(store.clone()));
    if let Some(history) = history {
        api = api.with_chat_history(history);
    }
    let svc = api
        .router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { axum::serve(listener, svc).await.unwrap() });
    (base, server)
}

// The route test host plus the listener's chat buffer, like `atoll up`. The
// buffer is bound to a network, so create the network first, then serve the
// same store again with that network's pipeline.
async fn serve(store: &Store) -> (Served, Pipeline) {
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let (base, first) = listen(store, None).await;
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let network = sample_network(&Client::new(&base).unwrap().cookie(token), store).await;
    first.abort();
    let pipeline = Pipeline::new(network, Configuration::default()).unwrap();
    let (base, server) = listen(store, Some(pipeline.history())).await;
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let served = Served {
        owner: Client::new(&base).unwrap().cookie(token),
        base,
        store: store.clone(),
        network,
        server,
    };
    (served, pipeline)
}

impl Served {
    async fn staff(&self, handle: &str, role: &str) -> Client {
        let password = OperationId::generate().to_string();
        let account = change(
            &self.owner,
            "account.create",
            json!({"handle":handle,"display_name":handle,"password":password}),
        )
        .await;
        change(
            &self.owner,
            "role.assign",
            json!({"account_id":account,"scope":{"network":self.network},"role":role}),
        )
        .await;
        let token = Authenticator::new(self.store.clone())
            .login(handle, &password, "fixture")
            .unwrap()
            .token;
        Client::new(&self.base).unwrap().cookie(token)
    }

    fn join(&self, name: &str, player: &str) -> atoll_auth::players::PlayerSession {
        Authenticator::new(self.store.clone())
            .player_login(
                Subject {
                    network: self.network,
                    player: player.parse().unwrap(),
                },
                Profile {
                    name: name.into(),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "harbor_world".into(),
                },
            )
            .unwrap()
    }
}

fn say(pipeline: &mut Pipeline, sender: PlayerRef, audience: &Everyone, text: &str) {
    let message = Message {
        sender,
        route: ChatRoute::Public,
        raw: text.into(),
        origin: Origin::Unsigned,
        client_timestamp: None,
    };
    let context = CheckContext::new(
        sender,
        Check::Chat {
            channel: "public".into(),
        },
    );
    let sent = pipeline.dispatch(
        &message,
        &context,
        Enforcement::Snapshot(&[]),
        audience,
        Timestamp::now(),
        |_| true,
    );
    assert!(sent.record.delivered > 0);
}

#[tokio::test]
async fn both_pages_are_reachable_from_the_shell_and_show_each_role_its_own_view() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (host, mut pipeline) = serve(&store).await;
    let network = host.network;
    let players = format!("/players/live?network={network}");
    let chat = format!("/chat?network={network}");
    let target = host.join("Mariner", "00000000-0000-4000-8000-0000000000d4");
    host.join("Lookout", "00000000-0000-4000-8000-0000000000d5");

    // The owner reaches both pages through the shell's navigation entries.
    open(
        &host.owner,
        &format!("/overview?network={network}"),
        &[
            &format!("href=\"{players}\""),
            &format!("href=\"{chat}\""),
            ">Live players<",
            ">Chat<",
        ],
    )
    .await;
    let supporter = host.staff("helper", "supporter").await;
    let moderator = host.staff("warden", "moderator").await;
    // A supporter sees who is online and where, but no session or actions,
    // and no chat page in the navigation.
    open(
        &supporter,
        &players,
        &[
            "Online players",
            "Mariner",
            "Lookout",
            "Live · 2 online",
            &format!("href=\"{players}\""),
        ],
    )
    .await;
    let html = render(&supporter, &players, "Mariner").await;
    assert!(
        !html.contains("Actions for"),
        "supporter must not see actions"
    );
    assert!(
        !html.contains("harbor_world"),
        "supporter must not see the world"
    );
    assert!(!html.contains(&format!("href=\"{chat}\"")));
    open(
        &supporter,
        &chat,
        &["Chat stream unavailable", "moderation.chat"],
    )
    .await;
    // A moderator sees the exact session and the observation actions.
    let short_epoch = short(&target.session().epoch.to_string());
    open(
        &moderator,
        &players,
        &[
            "Mariner",
            "harbor_world",
            "Actions for Mariner",
            short_epoch.as_str(),
            "Last confirmed",
            "Create link code",
        ],
    )
    .await;

    // Approved public chat reaches the moderator's stream page.
    let audience = Everyone(vec![PlayerRef::generate(), PlayerRef::generate()]);
    say(
        &mut pipeline,
        audience.0[0],
        &audience,
        "ahoy from the dock",
    );
    open(
        &moderator,
        &chat,
        &[
            "Public chat",
            "ahoy from the dock",
            "role=\"log\"",
            "chat-pause",
            "Live · 1 messages",
        ],
    )
    .await;
    host.server.abort();
}

#[tokio::test]
async fn applying_a_chat_filter_starts_the_stream_again_with_it() {
    use std::rc::Rc;

    use dioxus::dioxus_core::{AttributeValue, ElementId, Event, Mutation};
    use dioxus_html::{
        PlatformEventData, SerializedFormData, SerializedHtmlEventConverter, set_event_converter,
    };

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (host, mut pipeline) = serve(&store).await;
    let audience = Everyone(vec![PlayerRef::generate(), PlayerRef::generate()]);
    let (wanted, other) = (audience.0[0], audience.0[1]);
    say(&mut pipeline, wanted, &audience, "ahoy from the dock");
    say(&mut pipeline, other, &audience, "nothing to see here");

    let path = format!("/chat?network={}", host.network);
    let history: Rc<dyn dioxus_history::History> =
        Rc::new(dioxus_history::MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(host.owner.clone());
    let mut ids = std::collections::BTreeMap::<String, ElementId>::new();
    let mut note = |edits: Vec<Mutation>| {
        for edit in edits {
            if let Mutation::SetAttribute {
                name: "id",
                value: AttributeValue::Text(name),
                id,
                ..
            } = edit
            {
                ids.insert(name, id);
            }
        }
    };
    note(dom.rebuild_to_vec().edits);
    let limit = std::time::Duration::from_secs(8);
    tokio::time::timeout(limit, async {
        while !dioxus::ssr::render(&dom).contains("Live · 2 messages") {
            dom.wait_for_work().await;
            note(dom.render_immediate_to_vec().edits);
        }
    })
    .await
    .unwrap();

    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let fire = |dom: &mut VirtualDom, name: &str, control: &str, value: String| {
        let form = SerializedFormData::new(value, Vec::new());
        let data = PlatformEventData::new(Box::new(form));
        let event = Event::new(Rc::new(data) as Rc<dyn std::any::Any>, true);
        dom.runtime().handle_event(name, event, ids[control]);
        dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
    };
    fire(&mut dom, "input", "chat-player", wanted.to_string());
    fire(&mut dom, "submit", "chat-apply", String::new());
    let filtered = tokio::time::timeout(limit, async {
        while !dioxus::ssr::render(&dom).contains("Live · 1 messages") {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await;
    let html = dioxus::ssr::render(&dom);
    assert!(filtered.is_ok(), "the filter changed nothing: {html}");
    assert!(html.contains("ahoy from the dock"));
    assert!(!html.contains("nothing to see here"));
    host.server.abort();
}

async fn render(client: &Client, path: &str, wait_for: &str) -> String {
    use std::rc::Rc;
    let history: Rc<dyn dioxus_history::History> =
        Rc::new(dioxus_history::MemoryHistory::with_initial_path(path));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(client.clone());
    dom.rebuild_in_place();
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while !dioxus::ssr::render(&dom).contains(wait_for) {
            dom.wait_for_work().await;
            dom.render_immediate(&mut dioxus::dioxus_core::NoOpMutations);
        }
    })
    .await
    .unwrap();
    dioxus::ssr::render(&dom)
}

fn entry(session: bool, actions: &[&str]) -> Entry {
    let destination = Destination {
        proxy: InstanceId::generate(),
        backend: InstanceId::generate(),
        world: "reef".into(),
    };
    let now = Timestamp::now();
    Entry {
        reference: PlayerRef::generate(),
        name: "Diver".into(),
        server: destination.backend,
        online_since: now,
        session: session.then(|| Session {
            epoch: atoll_types::players::SessionEpoch::generate(),
            destination,
            proxy_confirmed_at: now,
            backend_confirmed_at: now,
            world_confirmed_at: now,
            started_at: now,
            ended_at: None,
        }),
        actions: actions.iter().map(|a| a.to_string()).collect(),
    }
}

#[test]
fn a_row_action_reviews_and_targets_the_exact_session_it_showed() {
    let scope = atoll_ui::Scope {
        network: "lagoon".into(),
        environment: "Current host".into(),
        target: String::new(),
    };
    let without = entry(false, &["observe.spectate"]);
    let listing = Listing {
        players: vec![without.clone()],
        total: 1,
    };
    assert!(directory_rows(&listing)[0].actions.is_empty());
    assert!(pending(&without, "observe.spectate", scope.clone()).is_none());
    let with = entry(true, &["observe.spectate", "observe.teleport", "unknown"]);
    let rows = directory_rows(&Listing {
        players: vec![with.clone()],
        total: 1,
    });
    assert_eq!(rows[0].actions.len(), 2);
    assert_eq!(rows[0].cells.len(), directory_columns(true).len());
    let review = pending(&with, "observe.teleport", scope).unwrap();
    let session = with.session.as_ref().unwrap();
    assert_eq!(review.input["target"]["epoch"], json!(session.epoch));
    assert_eq!(
        review.input["target"]["destination"],
        json!(session.destination)
    );
    assert_eq!(review.input["mode"], "teleport");
    // The scope shown before confirmation names network, server, world and session.
    assert_eq!(review.review.scope.network, "lagoon");
    assert!(review.review.scope.target.contains("reef"));
    assert!(
        review
            .review
            .scope
            .target
            .contains(&short(&session.epoch.to_string()))
    );
    assert!(
        review
            .review
            .effect
            .contains("only after the destination server confirms")
    );
    let html = dioxus::ssr::render_element(rsx! { Confirm { open: review.clone() } });
    for shown in [
        "lagoon",
        "Current host",
        "Diver on",
        "reef",
        "session ",
        "Teleport Diver?",
    ] {
        assert!(html.contains(shown), "{shown} missing from {html}");
    }
    let stale = ApiError::new(ErrorCode::Conflict, "Player session or destination changed");
    assert!(refusal(&stale).contains("Nothing was changed"));
    assert_eq!(
        stage_label(&json!("awaiting_ready")),
        "Waiting for the destination server to confirm"
    );
    assert_eq!(
        stage_label(&json!({"restoring":{"outcome":"rejected"}})),
        "Restoring your character"
    );
    let closed = |outcome: &str, restored: bool| {
        stage_label(&json!({"closed":{"outcome":outcome,"restored":restored}}))
    };
    assert!(closed("rejected", true).contains("refused"));
    assert!(!closed("failed", false).contains("restored"));
}

#[test]
fn pause_keeps_the_reading_position_and_revocation_forgets_it() {
    let line = |cursor| Line {
        cursor,
        at: Timestamp::now(),
        sender: PlayerRef::generate(),
        channel: "public".into(),
        texts: vec!["hello".into()],
        server: None,
    };
    let mut reader = Reader::default();
    reader.take(
        0,
        Page {
            messages: vec![line(1), line(2)],
            next: 4,
            gap: false,
        },
    );
    assert_eq!(reader.cursor, 4);
    reader.paused = true;
    reader.waiting += 3;
    // Paused: a reconnect that reads anyway changes nothing.
    let frozen = reader.clone();
    reader.take(
        4,
        Page {
            messages: vec![line(5)],
            next: 5,
            gap: true,
        },
    );
    assert_eq!(reader, frozen);
    reader.paused = false;
    // An older page can never move the saved position backwards.
    reader.take(
        1,
        Page {
            messages: vec![],
            next: 2,
            gap: true,
        },
    );
    assert_eq!(reader.cursor, 4);
    assert!(reader.gap);
    // After a host restart the history counts from one again. The reader
    // follows it, keeps what it showed and says that lines are missing.
    reader.gap = false;
    assert!(!reader.restarted() && !reader.gap);
    // While paused it keeps everything, notes the gap and waits for Resume.
    reader.paused = true;
    let lines = reader.lines.clone();
    assert!(reader.restarted() && reader.gap);
    assert_eq!((reader.cursor, &reader.lines), (4, &lines));
    reader.paused = false;
    reader.gap = false;
    reader.take(
        4,
        Page {
            messages: vec![line(1)],
            next: 1,
            gap: true,
        },
    );
    assert_eq!((reader.cursor, reader.lines.len()), (1, 3));
    assert!(reader.gap);
    reader.take(
        1,
        Page {
            messages: vec![line(2)],
            next: 2,
            gap: false,
        },
    );
    assert_eq!((reader.cursor, reader.lines.len()), (2, 4));
    reader.revoke();
    assert!(reader.revoked && reader.lines.is_empty() && reader.cursor == 0);
    let filter = Filter {
        channel: " public ".into(),
        server: "not-an-id".into(),
        player: String::new(),
    };
    assert_eq!(
        filter.input(9),
        json!({"after":9,"limit":100,"channel":"public"})
    );
}

#[component]
fn Confirm(open: Pending) -> Element {
    rsx! {
        ReviewDialog { id: "review", review: open.review.clone(), active: open.review.scope.clone(),
            connection: atoll_ui::Connection::Connected, permitted: true,
            on_confirm: |_| {}, on_dismiss: |_| {}, on_compare: |_| {} }
    }
}
