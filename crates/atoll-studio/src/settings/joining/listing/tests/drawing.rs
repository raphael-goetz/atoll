//! What is drawn and what a change keeps, compared with the content types
//! that the proxy compiles.
use std::collections::BTreeMap;

use atoll_content::rich_text::Value as Binding;
use atoll_kraken::builtin::{BindingCatalog, CompiledServerList, Presentation, SERVER_LIST};
use serde_json::{Value, json};

use super::{
    super::{
        Form, State,
        around::Around,
        entry::{Change, Entry, LIST, MOTD, Published, problem},
        picture::{SIDE, cut, frame},
    },
    line, rich,
};

fn entry(schema: &str, payload: Value) -> Entry {
    Entry {
        id: "one".into(),
        schema: schema.into(),
        version: 1,
        revision: 1,
        payload,
    }
}

fn list(payload: Value) -> Published {
    Published {
        list: Some(entry(LIST, payload)),
        ..Published::default()
    }
}

fn motd(payload: Value) -> Published {
    Published {
        motd: Some(entry(MOTD, payload)),
        ..Published::default()
    }
}

fn compile(payload: &Value) -> CompiledServerList {
    match BindingCatalog::default().compile(SERVER_LIST, payload) {
        Ok(Presentation::ServerList(list)) => *list,
        other => panic!("not a server list: {:?}", other.err()),
    }
}

fn values(online: i64) -> BTreeMap<String, Binding> {
    BTreeMap::from([
        ("online".into(), Binding::Int(online)),
        ("server_online".into(), Binding::Int(online)),
        ("group_online".into(), Binding::Int(online)),
        ("server".into(), Binding::Text("proxy".into())),
        ("group".into(), Binding::Text("network".into())),
        ("time".into(), Binding::Text("12:00".into())),
        ("maintenance".into(), Binding::Bool(false)),
    ])
}

#[test]
fn the_drawing_shows_the_lines_that_the_proxy_answers_with() {
    let texts = |default: &str, fallbacks: Value, translations: Value| {
        json!({
            "locales":{"network_default":default,"required":[],"fallbacks":fallbacks},
            "refresh_ticks":20,
            "normal":{
                "lines":[{"translations":translations,"packaged":"Port"},line("<online:int> <bold>in</bold>")],
                "version":line(""),
                "players":{"online_binding":"online","display_max":50}
            }
        })
    };
    let both = json!({"en":"<color:red>Harbor</color>","de":"Hafen"});
    for payload in [
        rich(),
        texts("de-AT", json!({}), both.clone()),
        texts("fr", json!({"fr":"es","es":"en"}), both.clone()),
        texts("fr-CA", json!({"fr":"de"}), both.clone()),
        texts("it", json!({"fr":"de"}), both),
    ] {
        let compiled = compile(&payload);
        let expected = compiled
            .render(compiled.default_locale(), &values(7))
            .unwrap();
        let drawing = list(payload).drawing(Some(7), 20);
        for (drawn, line) in drawing.lines.iter().zip(&expected.motd.lines) {
            assert_eq!(drawn, &line.component);
        }
        let players = expected.players.map(|p| format!("{}/{}", p.online, p.max));
        assert_eq!(drawing.players, players);
    }
}

#[test]
fn a_change_keeps_everything_that_the_form_does_not_show() {
    let icon = json!({"path":"studio:textures/server/list.png","hash":"a".repeat(64)});
    let before = list(rich());
    assert!(before.text().is_err());
    let change = Change {
        lines: None,
        icon: Some(icon.clone()),
    };
    let mut expected = rich();
    expected["normal"]["icon"] = icon;
    assert_eq!(before.with(&change, 20), expected);

    let mut payload = rich();
    payload["locales"] = json!({"network_default":"en","required":["en"]});
    let same = json!({"translations":{"en":"Harbor"},"packaged":"Harbor"});
    let other = json!({"translations":{"en":"Come in"},"packaged":"Welcome"});
    payload["normal"]["lines"] = json!([same, other]);
    let before = list(payload.clone());
    assert_eq!(
        before.text().unwrap(),
        ["Harbor".to_owned(), "Come in".to_owned()]
    );
    let change = Change {
        lines: Some(["Pier \\ <1>".into(), "Open".into()]),
        icon: None,
    };
    let after = before.with(&change, 20);
    payload["normal"]["lines"] = json!([
        {"translations":{"en":"Pier \\\\ \\<1\\>"},"packaged":"Pier \\\\ \\<1\\>"},
        {"translations":{"en":"Open"},"packaged":"Welcome"}
    ]);
    assert_eq!(after, payload);
    assert_eq!(list(after).text().unwrap()[0], "Pier \\ <1>");
}

#[test]
fn a_first_entry_takes_over_the_older_text() {
    let text = |de: &str| json!({"translations":{"de":de},"packaged":"Harbor"});
    let old = motd(json!({
        "locales":{"network_default":"de","required":["de"]},
        "refresh_ticks":60,
        "lines":[text("<color:gold>Hafen</color>"),text("<online:int> da")],
        "maintenance":[text("Bald zurück"),text("")]
    }));
    let icon = json!({"path":"studio:textures/server/list.png","hash":"a".repeat(64)});
    let change = Change {
        lines: None,
        icon: Some(icon),
    };
    let next = old.with(&change, 40);
    compile(&next);
    let source = &old.motd.as_ref().unwrap().payload;
    assert_eq!(next["locales"], source["locales"]);
    assert_eq!(next["refresh_ticks"], 60);
    assert_eq!(next["normal"]["lines"], source["lines"]);
    assert_eq!(next["maintenance"]["lines"], source["maintenance"]);
    assert_eq!(next["normal"]["players"]["display_max"], 40);
    let (before, after) = (old.drawing(Some(3), 40), list(next).drawing(Some(3), 40));
    assert_eq!(before, after);
    // Without any entry the configured text is the start.
    let first = Published::default().with(&Change::default(), 20);
    compile(&first);
    assert_eq!(
        list(first).drawing(None, 20),
        Published::default().drawing(None, 20)
    );
}

#[test]
fn a_form_keeps_typed_work_and_knows_its_own_publication() {
    let state = |name: &str, revision: u64| {
        let payload = Published::default().with(
            &Change {
                lines: Some([name.into(), "Come in".into()]),
                icon: None,
            },
            20,
        );
        let mut now = list(payload);
        now.list.as_mut().unwrap().revision = revision;
        State {
            now,
            around: Around::default(),
            installed: true,
        }
    };
    let form = Form::new(&state("Harbor", 1));
    assert_eq!(form.follow(&state("Harbor", 1)), None);
    // Nothing typed: simply the new state.
    let next = state("Pier", 2);
    assert_eq!(form.follow(&next), Some(Form::new(&next)));
    // The answer to our own change got lost, and it is published.
    let mut typed = form.clone();
    typed.name = "Pier".into();
    assert_eq!(typed.follow(&next), Some(Form::new(&next)));
    // Somebody else changed the name. The typed line and the picture stay.
    let mut typed = form.clone();
    typed.second = "Open".into();
    typed.picture = Some(cut(&png(64, 64, |_, _| [1, 2, 3, 255])).unwrap());
    let kept = typed.follow(&next).unwrap();
    assert_eq!((&*kept.name, &*kept.second), ("Pier", "Open"));
    assert!(kept.moved && kept.picture == typed.picture);
    assert_eq!(kept.order(20, false).seen, next.now.pins());

    // A refresh also discovers a new draft in another tab.
    let mut elsewhere = next;
    elsewhere.around.replaces.push("other".into());
    elsewhere.around.mine = Some(Change {
        lines: Some(["Beach".into(), "Visit".into()]),
        icon: None,
    });
    assert_eq!(typed.follow(&elsewhere), Some(kept));
}

#[test]
fn a_line_that_the_check_would_refuse_is_named_while_typing() {
    assert_eq!(problem("Harbor – come in <3"), None);
    assert!(problem(&"i".repeat(65)).unwrap().contains("64"));
    assert!(problem(&"W".repeat(60)).unwrap().contains("too wide"));
    assert!(problem("§6Harbor").unwrap().contains('§'));
}

fn png(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    let pixels: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .flat_map(|(x, y)| color(x, y))
        .collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn any_picture_becomes_the_square_that_the_list_shows() {
    let red = [200, 0, 0, 255];
    let blue = [0, 0, 200, 255];
    // The middle of a wide picture is red, its ends are cut away.
    let wide = cut(&png(300, 100, |x, _| {
        if (100..200).contains(&x) { red } else { blue }
    }))
    .unwrap();
    let shown = frame(&wide.png).unwrap();
    assert_eq!((shown.width, shown.height), (64, 64));
    assert!(shown.rgba.as_chunks::<4>().0.iter().all(|p| *p == red));
    assert!(wide.note.unwrap().contains("not square"));

    let exact = cut(&png(SIDE, SIDE, |x, y| [x as u8, y as u8, 9, 255])).unwrap();
    assert_eq!(exact.note, None);
    assert_eq!(frame(&exact.png).unwrap().pixel(5, 60), [5, 60, 9, 255]);

    let small = cut(&png(16, 16, |x, _| if x < 8 { red } else { blue })).unwrap();
    let shown = frame(&small.png).unwrap();
    assert_eq!((shown.pixel(31, 0), shown.pixel(32, 0)), (red, blue));
    assert!(small.note.unwrap().contains("16 × 16"));

    // Clear pixels fade the edge but never lend it their hidden colour.
    let half = cut(&png(128, 128, |x, _| {
        if x % 2 == 0 { red } else { [0, 255, 0, 0] }
    }))
    .unwrap();
    assert_eq!(frame(&half.png).unwrap().pixel(3, 3), [200, 0, 0, 128]);

    // Even noise stays below what the proxy takes.
    let noise = |x: u32, y: u32| {
        let hash = blake3::hash(&[x.to_le_bytes(), y.to_le_bytes()].concat());
        *hash.as_bytes().first_chunk::<4>().unwrap()
    };
    assert!(cut(&png(SIDE, SIDE, noise)).unwrap().png.len() <= 24 * 1024);
    assert!(cut(b"GIF89a").unwrap_err().contains("PNG"));
}

#[test]
fn a_picture_beside_very_colourful_lines_may_not_fit() {
    // Every picture that this page makes fits beside plain texts.
    let plain = Published::default().with(&Change::default(), 20);
    let most = SIDE as usize * SIDE as usize * 4 + 1024;
    assert!(list(plain.clone()).room() > most);
    // A picture of 24 KiB, which the library takes, never does.
    assert!(Published::default().room() < 24 * 1024);
    let mut payload = plain;
    let letters: String = (0..64)
        .map(|n| format!("<bold><italic><underlined><strikethrough><color:#aa{n:02}cc>i</color></strikethrough></underlined></italic></bold>"))
        .collect();
    payload["normal"]["lines"] = json!([line(&letters), line(&letters)]);
    compile(&payload);
    assert!(list(payload).room() < most);
}

#[test]
fn the_notice_names_the_servers_whose_players_notice_something() {
    let quiet = Around::default();
    assert!(quiet.notice().is_empty());
    let loud = Around {
        restarts: vec!["lobby".into()],
        rounds: vec!["Islands".into(), "Race".into()],
        ..Around::default()
    };
    let lines = loud.notice();
    assert!(lines[0].starts_with("The server lobby starts again"));
    assert!(lines[1].starts_with("New servers start for Islands and Race."));
}
