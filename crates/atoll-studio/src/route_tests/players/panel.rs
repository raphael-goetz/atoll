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
async fn click_a_name_then_escape_on_every_players_tab() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, network, reference, server) = crate::staff::tests::player_pages(&store).await;
    for (tab, text) in [
        ("/players/live", "Since"),
        ("/players", "Visits"),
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
        let before = history.current_route();
        interact(&mut dom, &first_id(&html, "open-player-"), None);
        let html = settle(&mut dom, &format!("the player panel on {tab}"), |html| {
            html.contains("Player link")
                && html.contains("Diver")
                && html.contains("World confirmed")
        })
        .await;
        assert!(html.contains(text), "{tab} should stay mounted");
        assert_eq!(
            html.matches("Technical details</summary>").count(),
            1,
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
            !html.contains("Player link") && html.contains(text)
        })
        .await;
        assert_eq!(history.current_route(), before, "{tab}");
    }
    server.abort();
}
