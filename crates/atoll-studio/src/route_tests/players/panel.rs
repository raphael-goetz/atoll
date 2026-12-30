//! Exercise actual buttons and the docked panel's keyboard handler.
use super::*;

fn first_id(html: &str, prefix: &str) -> String {
    html.split("id=\"")
        .skip(1)
        .filter_map(|s| s.split_once('"').map(|(id, _)| id))
        .find(|id| id.starts_with(prefix))
        .unwrap_or_else(|| panic!("missing {prefix} control"))
        .to_owned()
}

fn escape(dom: &mut VirtualDom, id: &str) {
    use dioxus_html::{Code, Key, Location, Modifiers, PlatformEventData, SerializedKeyboardData};
    let target = control(dom, dom.base_scope().root_node(), id).unwrap();
    let key = SerializedKeyboardData::new(
        Key::Escape,
        Code::Escape,
        Location::Standard,
        false,
        Modifiers::empty(),
        false,
    );
    let data = PlatformEventData::new(Box::new(key));
    dom.runtime().handle_event(
        "keydown",
        Event::new(Rc::new(data) as Rc<dyn Any>, true),
        target,
    );
    dom.render_immediate(&mut NoOpMutations);
}

#[tokio::test]
async fn click_a_name_then_escape_on_every_players_address() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, network, reference, server) = crate::staff::tests::player_pages(&store).await;
    for (tab, text) in [
        ("/players/live", "player-directory"),
        ("/players", "player-directory"),
        ("/chat", "See you on the pier"),
        ("/support", "My boat is gone"),
        ("/reports", "Check the pier"),
    ] {
        let path = format!("{tab}?network={network}");
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history.clone())
            .with_root_context(owner.clone());
        dom.rebuild_in_place();
        let html = settle(&mut dom, &format!("a named player on {tab}"), |html| {
            html.contains("open-player-") && html.contains("Diver") && html.contains(text)
        })
        .await;
        let tabs = html
            .split_once("class=\"ui-page-tabs\"")
            .unwrap()
            .1
            .split_once("</nav>")
            .unwrap()
            .0;
        for label in ["Players", "Chat", "Inbox"] {
            assert!(tabs.contains(label), "{tab} {label}");
        }
        assert_eq!(tabs.matches("class=\"ui-page-link\"").count(), 3);
        let before = history.current_route();
        interact(&mut dom, &first_id(&html, "open-player-"), None);
        let html = settle(&mut dom, &format!("the player panel on {tab}"), |html| {
            html.contains("class=\"players-profile\"")
                && html.contains("Diver")
                && html.contains("First seen")
        })
        .await;
        assert!(html.contains(text), "{tab} should stay mounted");
        assert!(
            html.matches("Technical details</summary>").count() <= 1,
            "{tab}"
        );
        assert!(
            history
                .current_route()
                .ends_with(&format!("#player={reference}")),
            "{tab}"
        );
        escape(&mut dom, &first_id(&html, "ui-side-"));
        settle(&mut dom, &format!("return to {tab} after Escape"), |html| {
            !html.contains("class=\"players-profile\"") && html.contains(text)
        })
        .await;
        assert_eq!(history.current_route(), before, "{tab}");
    }
    server.abort();
}

/// A colleague can close the report while somebody writes. The next report
/// about the same player is a new one then.
#[tokio::test]
async fn a_note_stays_with_the_report_it_was_begun_on() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, network, reference, server) = crate::staff::tests::player_pages(&store).await;
    let scoped = owner
        .clone()
        .with_scope(atoll_types::Scope::Network(network));
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(
        crate::player::permalink(network, reference),
    ));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner);
    dom.rebuild_in_place();
    settle(&mut dom, "both note fields of the profile", |html| {
        html.contains("id=\"profile-note\"") && html.contains("id=\"profile-support-note\"")
    })
    .await;
    let cases = || async {
        let input = json!({"subject":reference,"limit":10});
        crate::control::list::<Value>(&scoped, "moderation.case.list", input)
            .await
            .unwrap()
    };
    let first = cases().await[0]["case"]["id"].clone();
    interact(&mut dom, "profile-note", Some("Cleaned up the pier"));
    let input = json!({"id":first,"expected_revision":1,"change":"claim"});
    change(&scoped, "moderation.case.claim", input).await;
    let done = json!({"resolve":{"resolution":"no_action","note":"All tidy"}});
    let input = json!({"id":first,"expected_revision":2,"change":done});
    change(&scoped, "moderation.case.resolve", input).await;
    let input = json!({"subject":reference,"reason":"Loud in chat"});
    change(&scoped, "moderation.case.open", input).await;
    // The page reads the reports again after every change of this person.
    interact(&mut dom, "profile-support-note", Some("The boat is back"));
    interact(&mut dom, "profile-support-note-add", None);
    let html = settle(&mut dom, "the second report", |html| {
        html.contains("Loud in chat")
    })
    .await;
    assert!(html.contains("Cleaned up the pier"), "lost what was typed");
    interact(&mut dom, "profile-note-save", None);
    settle(&mut dom, "the saved note", |html| {
        html.contains("Staff notes</h3>")
    })
    .await;
    let reports = cases().await;
    let noted: Vec<_> = reports
        .iter()
        .filter(|row| row.to_string().contains("Cleaned up the pier"))
        .map(|row| &row["case"]["id"])
        .collect();
    assert_eq!(reports.len(), 2);
    assert_eq!(noted, [&first], "saved on the new report");
    server.abort();
}

#[tokio::test]
async fn players_paginates_offline_visits_and_starts_a_prefix_on_the_first_page() {
    use atoll_auth::players::Subject;
    use atoll_types::{
        InstanceId,
        players::{Destination, Profile},
    };
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    let auth = Authenticator::new(store.clone());
    for i in 1..=26 {
        let subject = Subject {
            network,
            player: format!("00000000-0000-4000-8000-{i:012x}").parse().unwrap(),
        };
        let login = auth
            .player_login(
                subject,
                Profile {
                    name: format!("Sailor{i:02}"),
                    skin: None,
                },
                Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "beach".into(),
                },
            )
            .unwrap();
        auth.player_disconnect(subject, login.session().epoch)
            .unwrap();
    }
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/players?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner);
    dom.rebuild_in_place();
    let first = settle(&mut dom, "the most recent visits", |html| {
        html.contains("players-next") && html.contains("Sailor26")
    })
    .await;
    assert!(!first.contains("Sailor01"));
    assert!(!first.contains("First seen"));
    for label in ["Last here", "just now", "player-directory"] {
        assert!(first.contains(label), "{label}");
    }
    interact(&mut dom, "players-next", None);
    settle(&mut dom, "the earlier visit", |html| {
        html.contains("Sailor01") && !html.contains("Sailor26")
    })
    .await;
    interact(&mut dom, "player-name", Some("sAILor2"));
    let filtered = settle(&mut dom, "offline prefix matches", |html| {
        html.contains("Sailor20") && html.contains("Sailor26")
    })
    .await;
    for absent in [
        "Sailor01",
        "Sailor19",
        "players-previous",
        "Enter a full name",
    ] {
        assert!(!filtered.contains(absent), "{absent}");
    }
    interact(&mut dom, &first_id(&filtered, "open-player-"), None);
    let profile = settle(&mut dom, "the offline player from the list", |html| {
        html.contains("Last here") && html.contains("First seen")
    })
    .await;
    assert!(!profile.contains("for 0 seconds"));
    server.abort();
}

#[tokio::test]
async fn only_the_players_tab_has_the_search() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, network, _, server) = crate::staff::tests::player_pages(&store).await;
    for (tab, text, search) in [
        ("/players", "player-directory", true),
        ("/chat", "See you on the pier", false),
        ("/support", "My boat is gone", false),
    ] {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
            "{tab}?network={network}"
        )));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(owner.clone());
        dom.rebuild_in_place();
        let html = settle(&mut dom, tab, |html| html.contains(text)).await;
        assert_eq!(html.contains("find-player"), search, "{tab}");
    }
    server.abort();
}

#[tokio::test]
async fn both_inbox_addresses_keep_reports_and_conversations_in_one_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, network, _, server) = crate::staff::tests::player_pages(&store).await;
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/reports?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history.clone())
        .with_root_context(owner.clone());
    dom.rebuild_in_place();
    let html = settle(
        &mut dom,
        "the older conversation beside both items",
        |html| {
            html.contains("inbox-show")
                && html.contains("Check the pier")
                && html.contains("My boat is gone")
                && html.contains("support-reply-send")
        },
    )
    .await;
    for label in [">Open<", ">Mine<", ">Done<"] {
        assert!(html.contains(label), "{label}");
    }
    assert!(html.contains("data-detail=\"list\""));
    assert!(!html.contains("inbox-back"));
    let report = first_id(&html, "open-case_");
    interact(&mut dom, "support-reply", Some("Unsent answer"));
    interact(&mut dom, &report, None);
    let html = settle(&mut dom, "the unsent reply warning", |html| {
        html.contains("kr-unsaved")
    })
    .await;
    assert!(!ready(&html, "inbox-show"));
    super::super::settings::press(&mut dom, "Cancel");
    assert!(dioxus::ssr::render(&dom).contains("Unsent answer"));
    interact(&mut dom, "support-reply", Some(""));
    assert!(ready(&dioxus::ssr::render(&dom), "inbox-show"));
    interact(&mut dom, &report, None);
    let html = settle(&mut dom, "report decisions in the same inbox", |html| {
        html.contains(">Close report<")
            && html.contains("Kick, mute or ban")
            && html.contains("My boat is gone")
            && html.contains("Reported by")
    })
    .await;
    assert!(!html.contains("support-reply-send"));
    assert!(html.contains("Add a note for the team"));
    assert!(html.contains("data-detail=\"open\""));
    let copied = history.current_route();
    let id = report.strip_prefix("open-").unwrap();
    assert_eq!(copied, format!("/support?network={network}&case={id}"));
    // A cold load must not silently open the older conversation.
    open(
        &owner,
        &copied,
        &[">Close report<", "Check the pier", "Reported by"],
    )
    .await;
    interact(&mut dom, "inbox-back", None);
    let list = settle(&mut dom, "the full list after Back", |html| {
        html.contains("data-detail=\"list\"") && html.contains("My boat is gone")
    })
    .await;
    assert!(!list.contains("inbox-back"));
    server.abort();
}
