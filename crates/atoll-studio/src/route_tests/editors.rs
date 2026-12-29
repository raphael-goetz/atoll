//! Whole jobs in the editors, over the real host: what a person presses and
//! types, and what the host then has.

use atoll_types::Scope;

use super::{content::select, *};
use crate::library::{Source, send};

mod font;
mod grid;
mod hud;
mod joining;
mod message;
mod network;
mod players;
mod sidebar;
mod world;

/// The control for a place of the document.
fn at(path: &str) -> String {
    use std::fmt::Write;
    path.bytes().fold("kr-value".into(), |mut id, byte| {
        let _ = write!(id, "{byte:02x}");
        id
    })
}

struct Desk {
    client: Client,
    staff: Client,
    network: NetworkId,
    lobby: Value,
    survival: Value,
    _dir: tempfile::TempDir,
    server: tokio::task::JoinHandle<()>,
}

/// A network with a lobby and a second server where content is made.
async fn desk() -> Desk {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let limits = Limits {
        requests_per_minute: 5000,
        ..Limits::default()
    };
    let (client, server) = serve(&store, limits).await;
    let network = sample_network(&client, &store).await;
    let staff = client.clone().with_scope(Scope::Network(network));
    change(&staff, "kraken.schema.install_builtins", json!({})).await;
    let harbor =
        crate::control::list::<Value>(&client, "group.list", json!({"network_id":network}))
            .await
            .unwrap()
            .remove(0);
    let dev = json!({"network_id":network,"name":"dev"});
    change(&client, "environment.create", dev).await;
    // A server that keeps its worlds needs a template of its own.
    let capacity = json!({"cpu_millis":1000,"memory_mib":1024});
    let worlds = json!({"network_id":network,"name":"worlds"});
    let worlds = change(&client, "template.create", worlds).await;
    let manifest = json!({
        "network_id":network,"template_id":worlds["id"],"manifest":{
            "runtime_digest":store.blobs().put(b"runtime").unwrap(),
            "configuration":store.blobs().put(b"config").unwrap(),
            "protocol":779,"distro":"survival","world":"writable","capacity":{"players":20},
            "resources":{"steady":capacity,"startup":capacity}
        }
    });
    change(&client, "template.publish", manifest).await;
    let mut groups = Vec::new();
    for (kind, template) in [
        ("lobby", &harbor["template_id"]),
        ("survival", &worlds["id"]),
    ] {
        let group = change(
            &client,
            "group.create",
            json!({
                "network_id":network,"name":kind,"environment":"dev","kind":kind,
                "template_id":template,"revision":1,"policy":{"fixed":{"replicas":0}}
            }),
        )
        .await;
        groups.push(group);
    }
    let survival = groups.pop().unwrap();
    let lobby = groups.pop().unwrap();
    Desk {
        client,
        staff,
        network,
        lobby,
        survival,
        _dir: dir,
        server,
    }
}

impl Desk {
    fn mount(&self, path: &str) -> (VirtualDom, Rc<dyn History>) {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history.clone())
            .with_root_context(self.client.clone());
        dom.rebuild_in_place();
        (dom, history)
    }

    fn library(&self) -> String {
        Route::kraken(Some(self.network)).to_string()
    }

    fn open(&self, draft_id: &Value, entry_id: &Value) -> VirtualDom {
        let mut page = Route::kraken(Some(self.network));
        if let Route::Kraken {
            screen,
            entry,
            draft,
            ..
        } = &mut page
        {
            *screen = Some("entry".into());
            *entry = entry_id.as_str().map(str::to_owned);
            *draft = draft_id.as_str().map(str::to_owned);
        }
        self.mount(&page.to_string()).0
    }

    /// Everything that is changed and not published yet.
    async fn drafts(&self) -> Vec<Value> {
        crate::kraken::collect(
            &self.staff,
            "kraken.draft.list",
            json!({"environment":"dev"}),
        )
        .await
        .unwrap()
    }

    /// The one draft and its entry of this kind.
    async fn made(&self, schema: &str) -> Value {
        let drafts = self.drafts().await;
        assert_eq!(drafts.len(), 1, "{drafts:?}");
        let id = &drafts[0]["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["schema"] == schema)
            .unwrap_or_else(|| panic!("no {schema} in {drafts:?}"))["id"];
        self.staff
            .read::<Value>(
                "kraken.draft.entry",
                &json!({"draft_id":drafts[0]["draft_id"],"id":id}),
            )
            .await
            .unwrap()
            .output
    }

    /// The host checks every reference again before players get it.
    async fn publish(&self) {
        let drafts = self.drafts().await;
        let draft = &drafts[0];
        let review = change(
            &self.staff,
            "kraken.review.request",
            json!({"draft_id":draft["draft_id"],"expected":draft["edit_version"]}),
        )
        .await;
        change(
            &self.staff,
            "kraken.release.publish",
            json!({"draft_id":draft["draft_id"],"candidate":review["candidate"]}),
        )
        .await;
    }
}

/// "New", the kind, a name, "Create". The page is saved at once.
async fn create(dom: &mut VirtualDom, history: &Rc<dyn History>, kind: &str, name: &str) -> String {
    settle(dom, "the library", |html| html.contains("kr-new")).await;
    interact(dom, "kr-new", None);
    interact(dom, &format!("kr-kind-{kind}"), None);
    interact(dom, "kr-new-name", Some(name));
    interact(dom, "kr-start", None);
    let html = settle(dom, "the new thing, saved", |html| {
        history.current_route().contains("draft=")
            && html.contains(name)
            && html.contains(">Saved<")
            && !html.contains("Opening the editor")
    })
    .await;
    assert!(!html.contains("ui-field-error"), "nothing is red");
    html
}

async fn saved(dom: &mut VirtualDom, what: &str, done: impl Fn(&str) -> bool) -> String {
    settle(dom, what, |html| html.contains(">Saved<") && done(html)).await
}

#[tokio::test]
async fn a_hologram_in_the_lobby_shows_how_many_play_and_sends_there() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "hologram", "Survival").await;
    for word in [
        "Line width",
        "Destination",
        "Placements",
        "cnt_",
        "grp_",
        "(required)",
    ] {
        assert!(!html.contains(word), "{word}");
    }
    let click = at("/on_click");
    settle(&mut dom, "the servers to choose from", |html| {
        html.contains("Choose a place")
    })
    .await;
    select(&mut dom, &format!("{click}-kind"), "transfer");
    let html = settle(&mut dom, "the question where to", |html| {
        html.contains("Choose a game or a server") && html.contains("Still missing")
    })
    .await;
    assert!(
        !html.contains("ui-field-error"),
        "nobody did anything wrong"
    );
    let survival = desk.survival["id"].as_str().unwrap();
    select(&mut dom, &at("/on_click/route"), survival);
    select(&mut dom, "kr-counting", "true");
    interact(&mut dom, &format!("{}-add", at("/placements")), None);
    saved(&mut dom, "the finished hologram", |html| {
        html.contains("Publish 2 changes") && html.contains("12 playing")
    })
    .await;

    let settings = desk.made("atoll.network_settings").await;
    assert_eq!(settings["payload"]["routes"], json!({"survival":survival}));
    let made = desk.made("atoll.hologram").await;
    let payload = &made["payload"];
    let route = json!({"network":settings["id"],"route":"survival"});
    assert_eq!(payload["on_click"]["kind"], "transfer");
    for field in ["network", "route"] {
        assert_eq!(payload["on_click"][field], route[field]);
        assert_eq!(payload["destination"][field], route[field]);
    }
    let lines = payload["lines"].as_array().unwrap();
    assert_eq!(lines[0]["translations"]["en"], "Survival");
    assert_eq!(lines[0]["packaged"], "Survival");
    assert_eq!(lines[1]["packaged"], "<destination_online:int> playing");
    assert_eq!(
        payload["placements"][0]["place"],
        json!({"kind":"template","template":desk.lobby["template_id"]})
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

/// A drawing of our own in the layout of a skin.
fn skin() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 64, 64);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels = (0..64_u32 * 64)
        .flat_map(|at| [(at % 251) as u8, (at / 64 * 4) as u8, 120, 255])
        .collect::<Vec<_>>();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

#[tokio::test]
async fn an_npc_talks_in_three_steps_and_the_last_answer_opens_a_menu() {
    let desk = desk().await;
    let bytes = skin();
    let size = bytes.len() as u64;
    let source = Source::Bytes(Rc::new(bytes));
    let receipt = send(&desk.staff, "asset", "guide.png", size, &source, |_| {})
        .await
        .unwrap();
    let asset = change(
        &desk.staff,
        "asset.register",
        json!({"upload":receipt["upload"],"path":"demo:textures/guide.png","used_as":"texture"}),
    )
    .await;
    let (mut dom, history) = desk.mount(&desk.library());
    let html = create(&mut dom, &history, "npc", "Guide").await;
    assert!(html.contains("Hello!") && html.contains("What they say"));
    for word in [
        "Placements",
        "View range",
        "Dialogue",
        "Next",
        "cnt_",
        "(required)",
    ] {
        assert!(!html.contains(word), "{word}");
    }

    let field = at("/skin");
    let list = format!("id=\"{field}\"");
    settle(&mut dom, "the loaded library", |html| {
        html.split('<')
            .any(|tag| tag.contains(&list) && !tag.contains("aria-busy"))
    })
    .await;
    interact(&mut dom, &field, None);
    let option = format!("{field}-option-demo:textures/guide.png");
    settle(&mut dom, "the skin in the library", |html| {
        html.contains(&option)
    })
    .await;
    interact(&mut dom, &option, None);
    settle(&mut dom, "the figure with its skin", |html| {
        html.contains("Skin: guide.png") && html.contains("The figure with its skin")
    })
    .await;

    let text = |step: usize| at(&format!("/dialogue/{step}/text"));
    let answer = |step: usize| at(&format!("/dialogue/{step}/choices/0/label"));
    interact(&mut dom, &text(0), Some("Welcome, <player>!"));
    interact(&mut dom, "kr-add-answer", None);
    interact(&mut dom, &answer(0), Some("Who are you?"));
    interact(&mut dom, "kr-open-step-1", None);
    interact(&mut dom, &text(1), Some("I look after this place."));
    interact(&mut dom, "kr-add-answer", None);
    interact(&mut dom, &answer(1), Some("What is there to do?"));
    interact(&mut dom, "kr-open-step-2", None);
    interact(&mut dom, &text(2), Some("Look at this."));
    interact(&mut dom, "kr-add-answer", None);
    interact(&mut dom, &answer(2), Some("Show me"));
    let action = "/dialogue/2/choices/0/action";
    select(&mut dom, &format!("{}-kind", at(action)), "open_menu");
    let menu = at(&format!("{action}/menu"));
    let html = settle(&mut dom, "the question which menu", |html| {
        html.contains("Which menu") && html.contains("Still missing: a menu.")
    })
    .await;
    assert!(
        !html.contains("ui-field-error"),
        "nobody did anything wrong"
    );
    interact(&mut dom, &menu, None);
    interact(&mut dom, &format!("{menu}-new"), None);
    interact(&mut dom, &format!("{menu}-new-name"), Some("Games"));
    interact(&mut dom, &format!("{menu}-make"), None);
    let html = saved(&mut dom, "the finished talk", |html| {
        html.contains("Publish 3 changes") && html.contains("After “What is there to do?”")
    })
    .await;
    assert!(html.contains("Welcome, Alex!") && html.contains("goes on below"));

    let made = desk.made("atoll.npc").await;
    let menu = desk.made("atoll.menu").await;
    let item = desk.made("atoll.item").await;
    assert_eq!(menu["payload"]["pages"][0]["title"]["packaged"], "Games");
    assert_eq!(menu["payload"]["pages"][0]["slots"][0]["item"], item["id"]);
    let payload = &made["payload"];
    assert_eq!(payload["skin"]["hash"], asset["hash"]);
    let talk = payload["dialogue"].as_array().unwrap();
    assert_eq!(talk.len(), 3);
    assert_eq!(talk[0]["text"]["packaged"], "Welcome, <player>!");
    assert_eq!(talk[0]["choices"][0]["next"], talk[1]["id"]);
    assert_eq!(talk[1]["choices"][0]["next"], talk[2]["id"]);
    assert_eq!(
        talk[2]["choices"][0]["action"],
        json!({"kind":"open_menu","menu":menu["id"]})
    );
    drop(dom);
    desk.publish().await;
    desk.server.abort();
}

#[tokio::test]
async fn what_cannot_be_saved_yet_is_still_there_after_a_reload() {
    let desk = desk().await;
    let (mut dom, history) = desk.mount(&desk.library());
    create(&mut dom, &history, "hologram", "Rules").await;
    let page = history.current_route();
    let line = at("/lines/0");
    interact(&mut dom, &line, Some(""));
    let html = settle(&mut dom, "what is missing, once and in words", |html| {
        html.contains("Still missing: line 1.") && html.contains("This text is empty.")
    })
    .await;
    assert!(!html.contains("nonblank") && !html.contains("/lines"));
    interact(&mut dom, &format!("{}-add", at("/lines")), None);
    interact(&mut dom, &at("/lines/1"), Some("Be kind"));
    settle(&mut dom, "the second line", |html| html.contains("Be kind")).await;
    // Closing the tab. The host never saw the second line.
    drop(dom);
    let made = desk.made("atoll.hologram").await;
    assert_eq!(made["payload"]["lines"].as_array().unwrap().len(), 1);

    let (mut dom, _) = desk.mount(&page);
    settle(&mut dom, "the kept changes", |html| {
        html.contains("These are your changes from last time")
            && html.contains("Be kind")
            && html.contains("Still missing: line 1.")
    })
    .await;
    interact(&mut dom, &line, Some("Rules of this place"));
    saved(&mut dom, "both lines on the host", |html| {
        html.contains("Be kind") && !html.contains("from last time")
    })
    .await;
    drop(dom);
    let made = desk.made("atoll.hologram").await;
    assert_eq!(made["payload"]["lines"][1]["packaged"], "Be kind");

    // Saved means that the browser has nothing left of it.
    let (mut dom, _) = desk.mount(&page);
    let html = saved(&mut dom, "the saved hologram", |html| {
        html.contains("Be kind")
    })
    .await;
    assert!(!html.contains("from last time"));
    interact(&mut dom, &line, Some(""));
    settle(&mut dom, "a new gap", |html| html.contains("Still missing")).await;
    drop(dom);
    let (mut dom, _) = desk.mount(&page);
    settle(&mut dom, "the gap again", |html| {
        html.contains("from last time")
    })
    .await;
    interact(&mut dom, "kr-forget", None);
    saved(&mut dom, "the saved text again", |html| {
        html.contains("Rules of this place") && !html.contains("from last time")
    })
    .await;
    desk.server.abort();
}

#[tokio::test]
async fn a_change_keeps_every_field_that_nobody_touched() {
    let desk = desk().await;
    let draft = change(
        &desk.staff,
        "kraken.draft.create",
        json!({"environment":"dev","name":"By hand"}),
    )
    .await;
    let text = |words: &str, other: &str| json!({"translations":{"en":words,"de-AT":words},"packaged":other});
    let payload = json!({
        "locales":{"network_default":"en","required":["en"],"fallbacks":{"de-AT":"en"}},
        "lines":[text("Welcome","Hi there"),text("<bold>To the harbor</bold>","Harbor")],
        "line_width":333,"view_range":61,"hidden":true,"follow_viewer":false,"on_click":null,
        "placements":[{"place":{"kind":"template","template":desk.lobby["template_id"]},
            "world":"minecraft:the_nether","position":[1.25,64.5,-3.0],"yaw":12.5}]
    });
    let added = change(&desk.staff,"kraken.draft.add",json!({
        "draft_id":draft["draft_id"],"expected":0,"key":"dock:welcome","schema":"atoll.hologram",
        "version":atoll_kraken::builtin::HOLOGRAM_VERSION,"payload":payload
    })).await;
    let stored = desk.made("atoll.hologram").await["payload"].clone();
    let mut dom = desk.open(&draft["draft_id"], &added["entry_id"]);
    let html = saved(&mut dom, "the hologram", |html| html.contains("Hi there")).await;
    assert!(html.contains("For players with another language"));
    interact(&mut dom, &at("/lines/1"), Some("<bold>To the pier</bold>"));
    settle(&mut dom, "an open change", |html| !html.contains(">Saved<")).await;
    saved(&mut dom, "the saved change", |html| {
        html.contains("To the pier")
    })
    .await;
    drop(dom);
    let mut expected = stored;
    expected["lines"][1]["translations"]["en"] = json!("<bold>To the pier</bold>");
    assert_eq!(desk.made("atoll.hologram").await["payload"], expected);
    desk.server.abort();
}
