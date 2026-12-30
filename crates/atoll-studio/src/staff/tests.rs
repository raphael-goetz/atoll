#![cfg(not(target_arch = "wasm32"))]

use std::net::{Ipv4Addr, SocketAddr};

use atoll_api::Api;
use atoll_auth::{Authenticator, players::Subject};
use atoll_chat::{Audience, Enforcement, Pipeline, Preference};
use atoll_store::Store;
use atoll_types::{
    NetworkId, OperationId,
    chat::{Configuration, Message, Origin, Route as ChatRoute},
    moderation::{Check, CheckContext},
    players::{Destination, Profile},
};
use tokio::net::TcpListener;

use super::*;
use super::{
    chat::{Filter, Line, Page, Reader},
    observation::{proposal, stage_label},
};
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
        self.named_staff(handle, handle, role).await
    }

    async fn named_staff(&self, handle: &str, display_name: &str, role: &str) -> Client {
        let password = OperationId::generate().to_string();
        let account = change(
            &self.owner,
            "account.create",
            json!({"handle":handle,"display_name":display_name,"password":password}),
        )
        .await;
        change(
            &self.owner,
            "role.assign",
            json!({"account_id":account,"scope":{"network":self.network},"role":role}),
        )
        .await;
        let auth = Authenticator::new(self.store.clone());
        auth.reset_password(handle, &password).unwrap();
        let token = auth.login(handle, &password, "fixture").unwrap().token;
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

/// Use the same player in the live directory, public chat, a report and a ticket.
pub(crate) async fn player_pages(
    store: &Store,
) -> (Client, NetworkId, PlayerRef, tokio::task::JoinHandle<()>) {
    let (host, reference) = inbox_fixture(store).await;
    (host.owner, host.network, reference, host.server)
}

async fn inbox_fixture(store: &Store) -> (Served, PlayerRef) {
    use atoll_moderation::support;
    use atoll_store::Storage;

    let (host, mut pipeline) = serve(store).await;
    let network = host.network;
    host.join("Diver", "00000000-0000-4000-8000-000000000033");
    let scoped = host
        .owner
        .clone()
        .with_scope(atoll_types::Scope::Network(network));
    let reference = scoped
        .read::<PlayerRef>("player.lookup", &json!({"name":"Diver"}))
        .await
        .unwrap()
        .output;
    say(
        &mut pipeline,
        reference,
        &Everyone(vec![reference, PlayerRef::generate()]),
        "See you on the pier",
    );
    store
        .write(|tx| {
            support::send(
                tx,
                network,
                reference,
                OperationId::generate(),
                "My boat is gone",
                support::Via::Game,
                Timestamp::now(),
            )?;
            Ok(())
        })
        .unwrap();
    change(
        &scoped,
        "moderation.case.open",
        json!({"subject":reference, "reason":"Check the pier"}),
    )
    .await;
    (host, reference)
}

#[tokio::test]
async fn handover_and_limits_offer_the_right_people_by_name() {
    use crate::route_tests::{interact, settle};
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (host, _) = inbox_fixture(&store).await;
    let network = host.network;
    let moderator = host
        .named_staff("reviewer", "Harbor watch", "moderator")
        .await;
    host.named_staff("answerer", "Harbor desk", "supporter")
        .await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/support?network={network}"
    )));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(moderator);
    dom.rebuild_in_place();
    let inbox = settle(&mut dom, "the conversation", |html| {
        html.contains("open-tkt_") && html.contains("My boat is gone")
    })
    .await;
    let ticket = inbox
        .split("id=\"")
        .find_map(|s| {
            let (id, _) = s.split_once('"')?;
            id.starts_with("open-tkt_").then_some(id)
        })
        .unwrap();
    interact(&mut dom, ticket, None);
    settle(&mut dom, "conversation actions", |s| {
        s.contains("support-actions-trigger")
    })
    .await;
    interact(&mut dom, "support-actions-trigger", None);
    let menu = settle(&mut dom, "handover", |s| {
        s.contains("aria-label=\"Hand over\"")
    })
    .await;
    let handover = menu
        .split("<button ")
        .filter_map(|s| s.split_once('>'))
        .find(|(attrs, _)| attrs.contains("aria-label=\"Hand over\""))
        .and_then(|(attrs, _)| attrs.split_once("id=\"")?.1.split_once('"'))
        .unwrap()
        .0;
    interact(&mut dom, handover, None);
    let form = settle(&mut dom, "a colleague who can reply", |s| {
        s.contains("support-assignee") && s.contains("Harbor desk")
    })
    .await;
    assert!(!form.contains("answerer") && !form.contains("Staff account ID"));
    let choice = form
        .split_once("id=\"support-assignee\"")
        .unwrap()
        .1
        .split("<option ")
        .find(|s| s.contains(">Harbor desk</option>"))
        .unwrap();
    let value = choice
        .split_once("value=\"")
        .unwrap()
        .1
        .split_once('"')
        .unwrap()
        .0;
    interact(&mut dom, "support-assignee", Some(value));
    interact(&mut dom, "support-review-handover", None);
    settle(&mut dom, "the name in the review", |s| {
        s.contains("Pass the conversation to Harbor desk.")
    })
    .await;
    drop(dom);
    let settings = render(
        &host.owner,
        &format!("/settings/team?network={network}"),
        "staff-account",
    )
    .await;
    let picker = settings
        .split_once("id=\"staff-account\"")
        .unwrap()
        .1
        .split_once("</select>")
        .unwrap()
        .0;
    assert!(picker.contains("Harbor watch"));
    assert!(!picker.contains("reviewer") && !picker.contains("Harbor desk"));
    host.server.abort();
}

#[tokio::test]
async fn privacy_staff_can_export_but_only_owners_see_erase_in_studio() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (host, reference) = inbox_fixture(&store).await;
    let path = crate::player::permalink(host.network, reference);
    let helper = host.staff("helper", "supporter").await;
    let accounts = host
        .owner
        .read::<Vec<serde_json::Value>>("account.list", &json!({}))
        .await
        .unwrap()
        .output;
    let id = &accounts
        .iter()
        .find(|row| row["handle"] == "helper")
        .unwrap()["id"];
    change(
        &host.owner,
        "role.assign",
        json!({
            "account_id":id,"role":"duty.privacy","scope":{"network":host.network}
        }),
    )
    .await;
    let staff = render(&helper, &path, "player-privacy-reason").await;
    assert!(staff.contains(">Export<") && staff.contains("Only an Owner can erase"));
    assert!(!staff.contains(">Erase<"));
    let owner = render(&host.owner, &path, "player-privacy-reason").await;
    assert!(owner.contains(">Export<") && owner.contains(">Erase<"));
    assert!(!owner.contains("Only an Owner can erase"));
    host.server.abort();
}

#[tokio::test]
async fn offline_inbox_profiles_do_not_need_identity_access_or_expose_private_visits() {
    use crate::route_tests::{interact, settle};
    use dioxus_history::{History, MemoryHistory};
    use std::rc::Rc;
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (host, reference) = inbox_fixture(&store).await;
    let network = host.network;
    let owner = host
        .owner
        .clone()
        .with_scope(atoll_types::Scope::Network(network));
    let live = listing(&owner, "Diver", "").await.unwrap();
    let epoch = live.players[0].session.as_ref().unwrap().epoch;
    Authenticator::new(store.clone())
        .player_disconnect(
            Subject {
                network,
                player: "00000000-0000-4000-8000-000000000033".parse().unwrap(),
            },
            epoch,
        )
        .unwrap();
    assert!(
        listing(&owner, "Diver", "")
            .await
            .unwrap()
            .players
            .is_empty()
    );
    let moderator = host.staff("reviewer", "moderator").await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/support?network={network}"
    )));
    let mut dom = VirtualDom::new(crate::App)
        .with_root_context(history)
        .with_root_context(moderator);
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the offline player in the Inbox", |s| {
        s.contains("Diver") && s.contains("Check the pier")
    })
    .await;
    let id = html
        .split("id=\"")
        .filter_map(|s| s.split_once('"').map(|(id, _)| id))
        .find(|id| id.starts_with("open-player-"))
        .unwrap();
    interact(&mut dom, id, None);
    let profile = settle(
        &mut dom,
        "the offline name, report and moderation action",
        |s| {
            s.contains("id=\"player-heading\"")
                && s.contains(">Diver</h2>")
                && s.contains("profile-sanction")
                && s.contains("Last here")
                && s.contains("Reported for Check the pier")
        },
    )
    .await;
    let case = profile
        .split_once("id=\"open-case_")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let history = profile.split_once("class=\"players-history\"").unwrap().1;
    assert!(history.contains(&format!("case=case_{case}")));
    assert!(history.contains(">Reported for Check the pier</a>"));
    assert!(!history.contains(">Open report<"));
    interact(&mut dom, "profile-sanction", None);
    let form = settle(&mut dom, "the next step for the open case", |s| {
        s.contains("profile-review") && s.contains("Mute for 10 minutes")
    })
    .await;
    assert!(form.contains("Open reports"));
    assert!(
        !form.contains("For ever"),
        "the server refuses it to moderators"
    );
    let supporter = host.staff("answerer", "supporter").await;
    let page = render(
        &supporter,
        &crate::player::permalink(network, reference),
        "Last here",
    )
    .await;
    assert!(page.contains("Diver"));
    for hidden in [
        "First seen",
        "No visits",
        "0 visits",
        "profile-sanction",
        "harbor_world",
    ] {
        assert!(!page.contains(hidden), "{hidden}");
    }
    host.server.abort();
}

#[tokio::test]
async fn inbox_only_shows_work_the_reader_may_see() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (host, _) = inbox_fixture(&store).await;
    let network = host.network;
    let help = host.staff("helper", "supporter").await;
    let lookup = host.staff("lookup", "duty.identity").await;

    // A user following the old reports address can still reach their own
    // queue. The report, its preview and its actions must be absent.
    let path = format!("/reports?network={network}");
    let visible = render(&help, &path, "support-reply-send").await;
    assert!(visible.contains("My boat is gone"));
    for hidden in ["Check the pier", "report-dismiss", "open-case_"] {
        assert!(!visible.contains(hidden), "{hidden}");
    }
    let directory = render(&lookup, &format!("/players?network={network}"), "Diver").await;
    assert!(!directory.contains(">Inbox<"));
    let denied = render(&lookup, &path, "Inbox unavailable").await;
    for hidden in ["inbox-show", "My boat is gone", "Check the pier"] {
        assert!(!denied.contains(hidden), "{hidden}");
    }
    host.server.abort();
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

    // The legacy online route opens Players. The frame test also covers Chat in search.
    open(
        &host.owner,
        &format!("/overview?network={network}"),
        &[&format!("href=\"{players}\""), ">Players<"],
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
            "player-directory",
            "Mariner",
            "Lookout",
            "Find a player",
            &format!("href=\"{players}\""),
        ],
    )
    .await;
    let html = render(&supporter, &players, "Mariner").await;
    assert!(
        !html.contains("Kick, mute or ban"),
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
        &["Chat unavailable", "Ask an administrator"],
    )
    .await;
    // A moderator sees the exact session and the observation actions.
    let scoped = host
        .owner
        .clone()
        .with_scope(atoll_types::Scope::Network(network));
    let reference = scoped
        .read::<PlayerRef>("player.lookup", &json!({"name":"Mariner"}))
        .await
        .unwrap()
        .output;
    let profile = crate::player::permalink(network, reference);
    let known = moderator
        .clone()
        .with_scope(atoll_types::Scope::Network(network))
        .read::<serde_json::Value>("player.list", &json!({"reference":reference,"limit":1}))
        .await
        .unwrap()
        .output;
    assert_eq!(known["items"][0]["visits"], json!(1), "{known}");
    open(
        &moderator,
        &profile,
        &[
            "Mariner",
            "Lookout",
            "harbor_world",
            ">Watch<",
            "First seen",
        ],
    )
    .await;
    let limited = render(&supporter, &profile, "class=\"players-profile\"").await;
    assert!(!limited.contains("harbor_world") && !limited.contains("Kick, mute or ban"));
    assert!(!limited.contains(&target.session().epoch.to_string()));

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
            "Hide system lines",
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
        while !dioxus::ssr::render(&dom).contains("nothing to see here") {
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
    fire(&mut dom, "change", "chat-player", wanted.to_string());
    fire(&mut dom, "submit", "chat-apply", String::new());
    let filtered = tokio::time::timeout(limit, async {
        while !dioxus::ssr::render(&dom).contains("ahoy from the dock")
            || dioxus::ssr::render(&dom).contains("nothing to see here")
        {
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
    let mut dom = VirtualDom::new(crate::route_tests::DetailedApp)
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

#[test]
fn revisiting_the_directory_restores_names_but_no_session_actions() {
    let active = entry(true, &["kick"]);
    let display = desk::display_only(Listing {
        players: vec![active.clone()],
        total: 1,
        bedrock: 0,
    });
    assert_eq!(display.players[0].name, active.name);
    assert!(display.players[0].actions.is_empty());
    assert!(display.players[0].session.is_none());
    assert!(active.session.is_some());
}

fn entry(session: bool, actions: &[&str]) -> Entry {
    let destination = Destination {
        proxy: InstanceId::generate(),
        backend: InstanceId::generate(),
        world: "reef".into(),
    };
    let now = Timestamp::now();
    Entry {
        edition: Default::default(),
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
    assert!(proposal(&without, "observe.spectate", scope.clone()).is_none());
    let with = entry(true, &["observe.teleport", "unknown"]);
    assert!(proposal(&with, "observe.spectate", scope.clone()).is_none());
    assert!(proposal(&with, "unknown", scope.clone()).is_none());
    let draft = proposal(&with, "observe.teleport", scope).unwrap();
    let session = with.session.as_ref().unwrap();
    assert_eq!(draft.input["target"]["epoch"], json!(session.epoch));
    assert_eq!(
        draft.input["target"]["destination"],
        json!(session.destination)
    );
    assert_eq!(draft.input["mode"], "teleport");
    assert_eq!(draft.scope.network, "lagoon");
    assert!(draft.scope.target.contains("Diver"));
    assert!(
        draft
            .scope
            .target
            .contains("only after the destination server confirms")
    );
    assert!(!draft.scope.target.contains(&session.epoch.to_string()));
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
        id: atoll_types::chat::MessageId::generate(),
        masked_by: None,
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

#[test]
fn the_mask_marker_requires_the_matching_delivery_and_an_actual_mask() {
    use atoll_types::chat::{DeliveryRecord, MessageId, Outcome};
    let now = Timestamp::now();
    let mut report = DeliveryRecord {
        id: MessageId::generate(),
        at: now,
        sender: PlayerRef::generate(),
        channel: "public".into(),
        configuration_revision: 2,
        filter: "language".into(),
        filter_revision: 1,
        outcomes: vec![Outcome::Delivered],
        delivered: 1,
    };
    let mut lines = [Line {
        id: report.id,
        sender: report.sender,
        cursor: 1,
        at: now,
        channel: "public".into(),
        texts: vec!["***".into()],
        server: None,
        masked_by: None,
    }];
    chat::annotate(&mut lines, &[report.clone()]);
    assert!(lines[0].masked_by.is_none());
    report.outcomes.push(Outcome::Transformed);
    lines[0].id = MessageId::generate();
    chat::annotate(&mut lines, &[report.clone()]);
    assert!(lines[0].masked_by.is_none());
    lines[0].id = report.id;
    lines[0].texts[0] = "hello".into();
    chat::annotate(&mut lines, &[report.clone()]);
    assert!(lines[0].masked_by.is_none());
    lines[0].texts[0] = "***".into();
    chat::annotate(&mut lines, &[report]);
    assert_eq!(lines[0].masked_by.as_deref(), Some("language"));
}
