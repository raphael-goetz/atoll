//! A second visit must work before the host can answer another request.
//! These tests deliberately inspect the synchronous render after a press.
use super::*;
use crate::workspace::Session;
use atoll_types::{ApiError, ErrorCode, Scope};

fn mount(client: Client, route: Route) -> VirtualDom {
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(route.to_string()));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(client);
    dom.rebuild_in_place();
    dom
}

fn page(html: &str) -> &str {
    html.split_once("<main ")
        .unwrap()
        .1
        .split_once("</main>")
        .unwrap()
        .0
}

fn frame(dom: &mut VirtualDom) -> String {
    dom.render_immediate(&mut NoOpMutations);
    let html = dioxus::ssr::render(dom);
    assert!(!html.contains("No connection."));
    let nav = html
        .split_once("aria-label=\"Primary\"")
        .unwrap()
        .1
        .split_once("</nav>")
        .unwrap()
        .0;
    assert_eq!(nav.matches("aria-current=\"page\"").count(), 1);
    page(&html).to_owned()
}

fn visit(dom: &mut VirtualDom, route: &impl ToString) -> String {
    use dioxus_html::{
        PlatformEventData, SerializedHtmlEventConverter, SerializedMouseData, set_event_converter,
    };
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let path = route.to_string();
    let target = control(dom, dom.base_scope().root_node(), &path)
        .unwrap_or_else(|| panic!("missing link to {path}"));
    let data = PlatformEventData::new(Box::<SerializedMouseData>::default());
    dom.runtime().handle_event(
        "click",
        Event::new(Rc::new(data) as Rc<dyn Any>, true),
        target,
    );
    frame(dom)
}

fn blue(body: &str, id: &str) {
    let tag = body
        .split('<')
        .filter_map(|s| s.split_once('>'))
        .map(|(tag, _)| tag)
        .find(|tag| tag.contains(&format!("id=\"{id}\"")))
        .unwrap_or_else(|| panic!("missing {id}"));
    assert!(
        tag.contains("data-variant=\"game\"") && !tag.contains("disabled"),
        "{tag}"
    );
}

async fn loaded(dom: &mut VirtualDom, label: &str) {
    settle(dom, label, |html| {
        html.contains("<main ")
            && page(html).contains(label)
            && !page(html).contains("ui-page-wait")
            && !page(html).contains("ui-skeleton")
    })
    .await;
}

#[tokio::test]
async fn returning_to_each_place_and_a_game_draws_real_rows_in_the_first_render() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = games::with_templates(&store).await;
    let id = sample_network(&client, &store).await;
    let scoped = client.clone().with_scope(Scope::Network(id));
    change(
        &scoped,
        "map.create",
        json!({"generator":"void","name":"Island"}),
    )
    .await;
    change(
        &scoped,
        "game.scaffold",
        json!({"template":"capture","key":"hill","name":"Hill","values":{}}),
    )
    .await;
    let home = Route::overview(Some(id));
    let games = Route::games(Some(id), None);
    let game = Route::games(Some(id), Some("hill".into()));
    let servers = Route::groups(Some(id));
    let players = Route::players(Some(id));
    let content = Route::kraken(Some(id));
    let maps = Route::maps(Some(id));
    let mut dom = mount(client, home.clone());
    loaded(&mut dom, "Network overview").await;
    let css = atoll_ui::stylesheet();
    assert!(css.contains("ui-show-loading 100ms ease-out 300ms backwards"));
    assert!(css.contains("ui-show-loading 0s 300ms backwards"));
    for (route, action, label) in [
        (&games, Some("game-new"), "Not open yet, needs a test"),
        (&game, None, "No player rounds yet"),
        (&servers, Some("add-servers"), "harbor"),
        (
            &players,
            None,
            "Players appear here after their first visit.",
        ),
        (&content, None, "k-shelf"),
        (&maps, Some("new-map"), "Island"),
    ] {
        let cold = visit(&mut dom, route);
        if let Some(id) = action {
            blue(&cold, id);
        }
        assert!(!cold.contains("Loading content…"));
        // The game overview always labels a station “Published”. Only
        // the status on a list card depends on the population read.
        if route == &games {
            assert!(!cold.contains(">Published<"));
        }
        loaded(&mut dom, label).await;
    }
    for (route, action, label) in [
        (&home, None, "Network overview"),
        (&games, Some("game-new"), "Not open yet, needs a test"),
        (&game, None, "No player rounds yet"),
        (&servers, Some("add-servers"), "harbor"),
        (
            &players,
            None,
            "Players appear here after their first visit.",
        ),
        (&content, None, "k-shelf"),
        (&maps, Some("new-map"), "Island"),
    ] {
        let body = visit(&mut dom, route);
        assert!(body.contains(label), "missing {label} on {route}");
        assert!(
            !body.contains("ui-page-wait") && !body.contains("ui-skeleton"),
            "wait on {route}"
        );
        if let Some(id) = action {
            blue(&body, id);
        }
    }
    let scope = workspace(&dom).0;
    dom.in_scope(scope, || router().go_back());
    assert!(frame(&mut dom).contains("k-shelf"));
    // The title and tabs can use the remembered game, but the form cannot.
    dom.in_scope(scope, || {
        router().push(Route::game_tab(id, "hill", "rules"))
    });
    let opening = frame(&mut dom);
    assert!(opening.contains("Hill") && !opening.contains("More rules"));
    loaded(&mut dom, "More rules").await;
    host.abort();
}

fn workspace(dom: &VirtualDom) -> (ScopeId, Session) {
    fn find(dom: &VirtualDom, node: &VNode) -> Option<(ScopeId, Session)> {
        node.dynamic_nodes
            .iter()
            .enumerate()
            .find_map(|(i, child)| match child {
                DynamicNode::Component(c) => {
                    let scope = c.mounted_scope(i, node, dom)?;
                    dom.runtime()
                        .has_context::<Session>(scope.id())
                        .map(|s| (scope.id(), s))
                        .or_else(|| find(dom, scope.try_root_node()?))
                }
                DynamicNode::Fragment(children) => {
                    children.iter().find_map(|child| find(dom, child))
                }
                _ => None,
            })
    }
    find(dom, dom.base_scope().root_node()).unwrap()
}

#[tokio::test]
async fn chat_and_inbox_wait_for_authorization_on_every_visit() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, id, _, host) = crate::staff::tests::player_pages(&store).await;
    let network = Some(id);
    let chat = Route::chat(network);
    let inbox = crate::staff::Tab::Inbox.href(id);
    let mut dom = mount(client, chat.clone());
    let message = "See you on the pier";
    loaded(&mut dom, message).await;
    visit(&mut dom, &inbox);
    loaded(&mut dom, "My boat is gone").await;
    let first = visit(&mut dom, &chat);
    assert!(first.contains("ui-page-wait") && !first.contains(message));
    loaded(&mut dom, message).await;
    let first = visit(&mut dom, &inbox);
    assert!(first.contains("ui-page-wait"));
    assert!(!first.contains("My boat is gone") && !first.contains("Check the pier"));
    loaded(&mut dom, "My boat is gone").await;
    let home = Route::overview(network);
    visit(&mut dom, &home);
    loaded(&mut dom, "My boat is gone").await;
    visit(&mut dom, &Route::groups(network));
    loaded(&mut dom, "harbor").await;
    let first = visit(&mut dom, &home);
    assert!(!first.contains("My boat is gone") && !first.contains("Check the pier"));
    loaded(&mut dom, "My boat is gone").await;
    host.abort();
}

#[tokio::test]
async fn refused_display_reads_drop_the_row_and_an_editor_always_starts_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let id = sample_network(&client, &store).await;
    let mut app = mount(client, Route::groups(Some(id)));
    loaded(&mut app, "harbor").await;
    let session = workspace(&app).1;
    let query = session.query("group.list", json!({"network_id":id}));
    fn probe() -> Element {
        let session = use_context::<Session>();
        let (rows, _) = live::reads::use_display(
            move || session.query("group.list", json!({"network_id":session.network})),
            || async { Err::<String, _>(ApiError::new(ErrorCode::Forbidden, "Access removed")) },
        );
        let (form, _) = live::use_check(std::future::pending::<Result<String, ApiError>>);
        assert!(form.read().value.is_none());
        rsx! { match &*rows.read() {
            Some(Ok(name)) => rsx! { p { "{name}" } },
            Some(Err(error)) => rsx! { p { "{error.message}" } },
            None => rsx! { "Waiting" },
        }}
    }
    query.run(async { Ok("harbor".to_owned()) }).await.unwrap();
    let mut dom = VirtualDom::new(probe).with_root_context(session);
    dom.rebuild_in_place();
    assert!(dioxus::ssr::render(&dom).contains("harbor"));
    let html = settle(&mut dom, "revoked access", |html| {
        html.contains("Access removed")
    })
    .await;
    assert!(!html.contains("harbor"));
    assert!(query.last::<String>().value.is_none());
    assert!(session.memory.empty_or_dropped());
    assert!(!frame(&mut app).contains("harbor"));
    host.abort();
}

async fn game_versions(store: &Store) -> (VirtualDom, NetworkId, tokio::task::JoinHandle<()>) {
    let (client, host) = games::with_templates(store).await;
    let id = sample_network(&client, store).await;
    change(
        &client.clone().with_scope(Scope::Network(id)),
        "game.scaffold",
        json!({"template":"capture","key":"hill","name":"Hill","values":{}}),
    )
    .await;
    (
        mount(client, Route::game_tab(id, "hill", "versions")),
        id,
        host,
    )
}

#[tokio::test]
async fn tabbing_to_rules_during_the_refresh_keeps_the_focused_link_mounted() {
    use dioxus_html::{
        PlatformEventData, SerializedFocusData, SerializedHtmlEventConverter, set_event_converter,
    };
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (mut dom, id, host) = game_versions(&store).await;
    settle(&mut dom, "game controls", |s| ready(s, "game-deploy")).await;
    visit(&mut dom, &Route::groups(Some(id)));
    dom.in_scope(workspace(&dom).0, || router().go_back());
    assert!(!frame(&mut dom).contains("game-more-trigger"));
    let overview = Route::games(Some(id), Some("hill".into())).to_string();
    let rules = Route::game_tab(id, "hill", "rules").to_string();
    press_key(&mut dom, &overview, Key::Tab);
    // The test renderer has no browser tab order. Deliver the focus event
    // and check the actual mounted link, not its text or href alone.
    set_event_converter(Box::new(SerializedHtmlEventConverter));
    let link = |dom: &VirtualDom| control(dom, dom.base_scope().root_node(), &rules).unwrap();
    let focused = link(&dom);
    let action = control(&dom, dom.base_scope().root_node(), "game-test").unwrap();
    let data = PlatformEventData::new(Box::new(SerializedFocusData {}));
    dom.runtime().handle_event(
        "focus",
        Event::new(Rc::new(data) as Rc<dyn Any>, false),
        focused,
    );
    settle(&mut dom, "verified game controls", |s| {
        ready(s, "game-deploy") && s.contains("game-more-trigger")
    })
    .await;
    assert_eq!(focused, link(&dom));
    assert_eq!(
        Some(action),
        control(&dom, dom.base_scope().root_node(), "game-test")
    );
    host.abort();
}

#[tokio::test]
async fn remembered_versions_wait_for_this_visits_game_and_history_before_deploying() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (mut dom, id, host) = game_versions(&store).await;
    let versions = Route::game_tab(id, "hill", "versions");
    let verified = |html: &str| ready(html, "game-deploy");
    settle(&mut dom, "the current version", verified).await;
    visit(&mut dom, &Route::groups(Some(id)));
    dom.in_scope(workspace(&dom).0, || router().push(versions));
    let first = frame(&mut dom);
    assert!(first.contains("game-deploy") && first.contains("Checking…"));
    assert!(!verified(&first));
    settle(&mut dom, "the checked version", verified).await;
    host.abort();
}

#[tokio::test]
async fn a_smaller_catalog_rebuilds_the_game_and_cannot_reuse_its_server_details() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (mut dom, _, host) = game_versions(&store).await;
    loaded(&mut dom, "Hill").await;
    let mut before = workspace(&dom).1;
    let old = before.query("game.get", json!({"key":"hill"}));
    assert!(!before.memory.empty_or_dropped());
    before
        .catalog
        .write()
        .retain(|op| op.name != "instance.list");
    let first = frame(&mut dom);
    assert!(!first.contains("Hill"));
    let after = workspace(&dom).1;
    assert!(after.memory.empty_or_dropped());
    assert!(old != after.query("game.get", json!({"key":"hill"})));
    loaded(&mut dom, "Hill").await;
    host.abort();
}

#[tokio::test]
async fn a_persistent_refusal_rebuilds_once_even_when_a_sibling_read_succeeds() {
    fn observe<F: 'static>(session: Session, _loader: F, answer: Result<(), ApiError>) {
        session.checked_hook::<F, _>(&answer);
    }
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let id = sample_network(&client, &store).await;
    let mut dom = mount(client, Route::groups(Some(id)));
    loaded(&mut dom, "harbor").await;
    let first = workspace(&dom).1;
    let denied = || {};
    let sibling = || {};
    let refused = || Err(ApiError::new(ErrorCode::Forbidden, "Access removed"));
    observe(first, denied, refused());
    assert!(!frame(&mut dom).contains("harbor"));
    loaded(&mut dom, "harbor").await;
    let active = workspace(&dom).1;
    observe(active, sibling, Ok(()));
    let current = active.query("group.get", json!({"network_id":id}));
    let group = current
        .run(async {
            observe(active, denied, refused());
            Ok("harbor")
        })
        .await;
    assert_eq!(group.unwrap(), "harbor");
    assert!(frame(&mut dom).contains("harbor"));
    observe(active, denied, Ok(()));
    observe(active, denied, refused());
    assert!(!frame(&mut dom).contains("harbor"));
    host.abort();
}

#[tokio::test]
async fn a_revoked_player_directory_does_not_return_after_an_offline_retry() {
    fn directory() -> Element {
        let ((mut rows, _), revoke) = live::reads::use_revocable(
            || (),
            |_| live::Kept {
                value: Some("previous player"),
                ..Default::default()
            },
            |_| async { Err(ApiError::new(ErrorCode::Unavailable, "Offline")) },
        );
        rsx! {
            button { id: "deny", onclick: move |_| revoke.call(ApiError::new(ErrorCode::Forbidden, "Removed")), "Deny" }
            button { id: "again", onclick: move |_| rows.restart(), "Retry" }
            match &*rows.read() {
                Some(Ok(name)) => rsx! { "{name}" },
                Some(Err(error)) => rsx! { "{error.message}" },
                None => rsx! {},
            }
        }
    }
    let mut dom = VirtualDom::new(directory);
    dom.rebuild_in_place();
    assert!(dioxus::ssr::render(&dom).contains("previous player"));
    interact(&mut dom, "deny", None);
    assert!(dioxus::ssr::render(&dom).contains("Removed"));
    interact(&mut dom, "again", None);
    let html = settle(&mut dom, "an offline retry", |html| {
        html.contains("Offline")
    })
    .await;
    assert!(!html.contains("previous player"));
}

#[tokio::test]
async fn settings_keeps_all_six_rows_and_their_detail_lines_from_the_first_paint() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let id = sample_network(&client, &store).await;
    let route = Route::Settings {
        network: Some(id.to_string()),
    };
    let mut dom = mount(client, route.clone());
    let complete = settle(&mut dom, "the settings summaries", |html| {
        let Some((_, nav)) = html.split_once("class=\"settings-index\"") else {
            return false;
        };
        let rows = nav.split_once("</nav>").unwrap().0;
        assert_eq!(rows.matches("class=\"ui-page-row\"").count(), 6);
        assert_eq!(rows.matches("class=\"ui-page-detail\"").count(), 6);
        assert!(rows.contains("Parts") && rows.contains("What this network uses"));
        assert!(!rows.contains("Sign-ins and rights"));
        rows.contains("Just you") && rows.contains("Tern is off")
    })
    .await;
    visit(&mut dom, &Route::groups(Some(id)));
    let first = visit(&mut dom, &route);
    for label in [
        "Just you",
        "Tern is off",
        "This installation",
        "Developer console",
    ] {
        assert!(
            page(&complete).contains(label) && first.contains(label),
            "{label}"
        );
    }
    host.abort();
}

#[tokio::test]
async fn settings_marks_old_summaries_and_offers_a_retry_when_the_network_read_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let id = sample_network(&client, &store).await;
    let route = Route::Settings {
        network: Some(id.to_string()),
    };
    let mut dom = mount(client, route.clone());
    loaded(&mut dom, "Tern is off").await;
    visit(&mut dom, &Route::groups(Some(id)));
    let (scope, mut session) = workspace(&dom);
    let online = (session.client)();
    // Only the network reads fail. Installation discovery still succeeds.
    session.client.set(
        Client::new("http://127.0.0.1:0")
            .unwrap()
            .with_scope(Scope::Network(id)),
    );
    dom.in_scope(scope, || router().push(route));
    assert!(frame(&mut dom).contains("Tern is off"));
    let old = settle(&mut dom, "missed settings refresh", |s| {
        ready(s, "retry-connections")
    })
    .await;
    assert!(
        old.contains("Tern is off")
            && old.contains("The first missed update was")
            && old.contains("Try again")
    );
    session.client.set(online);
    interact(&mut dom, "retry-connections", None);
    settle(&mut dom, "fresh settings", |s| {
        s.contains("Tern is off") && !s.contains("retry-connections")
    })
    .await;
    host.abort();
}

#[tokio::test]
async fn late_reads_cannot_replace_the_newest_answer_or_a_different_page() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let id = sample_network(&client, &store).await;
    let mut dom = mount(client, Route::groups(Some(id)));
    loaded(&mut dom, "harbor").await;
    let session = workspace(&dom).1;
    let list = session.query("group.list", json!({"network_id":id, "page":1}));
    let other = session.query("group.list", json!({"network_id":id, "page":2}));
    let (send, receive) = tokio::sync::oneshot::channel::<()>();
    let slow = list.run(async {
        receive.await.unwrap();
        Ok("old")
    });
    tokio::pin!(slow);
    assert!(slow.as_mut().now_or_never().is_none());
    visit(&mut dom, &Route::maps(Some(id)));
    other.run(async { Ok("second") }).await.unwrap();
    list.run(async { Ok("new") }).await.unwrap();
    send.send(()).unwrap();
    assert_eq!(slow.await.unwrap(), "old");
    assert_eq!(list.last::<&str>().value, Some("new"));
    assert_eq!(other.last::<&str>().value, Some("second"));
    assert!(!page(&dioxus::ssr::render(&dom)).contains("harbor"));
    host.abort();
}

#[tokio::test]
async fn switching_networks_and_signing_out_drop_the_entire_workspace_memory() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let id = sample_network(&client, &store).await;
    let other = change(
        &client,
        "network.create",
        json!({"name":"reef","budget":{"cpu_millis":1000,"memory_mib":1024}}),
    )
    .await;
    let other = serde_json::from_value(other["id"].clone()).unwrap();
    let mut dom = mount(client, Route::groups(Some(id)));
    loaded(&mut dom, "harbor").await;
    visit(&mut dom, &Route::kraken(Some(id)));
    loaded(&mut dom, "Install built-in types").await;
    let (scope, first) = workspace(&dom);
    let places = first
        .query("kraken.environment.list", json!({}))
        .last::<Rc<[String]>>()
        .value
        .unwrap();
    assert!(places.iter().any(|name| name == "preview"));
    let names = Rc::downgrade(&places);
    drop(places);
    assert!(!first.memory.empty_or_dropped());
    dom.in_scope(scope, || router().push(Route::maps(Some(other))));
    loaded(&mut dom, "map-library-menu").await;
    assert!(first.memory.empty_or_dropped());
    assert!(names.upgrade().is_none());
    let second = workspace(&dom).1;
    assert_eq!(second.network, Some(other));
    assert!(!second.memory.empty_or_dropped());
    interact(&mut dom, "studio-account-trigger", None);
    crate::machines::tests::press(&mut dom, "Sign out");
    settle(&mut dom, "sign in", |html| {
        html.contains("First time here?")
    })
    .await;
    assert!(second.memory.empty_or_dropped());
    host.abort();
}

#[tokio::test]
async fn changing_pages_is_quiet_but_a_sustained_failure_still_shows_the_band() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (client, host) = serve(&store, Limits::default()).await;
    let network = Some(sample_network(&client, &store).await);
    let mut dom = mount(client, Route::groups(network));
    loaded(&mut dom, "harbor").await;
    visit(&mut dom, &Route::overview(network));
    loaded(&mut dom, "Network overview").await;
    let mut session = workspace(&dom).1;
    let earlier = atoll_types::Timestamp::now()
        .checked_sub(Duration::from_secs(8))
        .unwrap();
    session
        .live
        .write()
        .unavailable(ErrorCode::Unavailable, earlier);
    dom.render_immediate(&mut NoOpMutations);
    let html = dioxus::ssr::render(&dom);
    assert!(html.contains("No connection.") && html.contains("Trying again."));
    host.abort();
}
