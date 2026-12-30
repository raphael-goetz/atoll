//! Authoring, preview and semantic validation through the public Kraken API.

use atoll_kraken::{
    Kraken,
    builtin::{
        BindingCatalog, Kind, MENU, MESSAGE, MOTD, Preview, SERVER_LIST, SIDEBAR, Scope, TAB_LIST,
        VERSION, Value, Values, is_current, preview,
    },
};
use atoll_store::Store;
use atoll_types::{ErrorCode, NetworkId};
use serde_json::{Value as Json, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn locales() -> Json {
    json!({"required":["en","de"], "network_default":"en"})
}

fn text(en: &str, de: &str) -> Json {
    json!({"translations":{"en":en,"de":de}, "packaged":en})
}

fn message() -> Json {
    json!({
        "locales":locales(), "placeholders":{"player":"text","count":"int"},
        "text":text("Hello <player>! <count:int>", "Hallo <player>! <count:int>")
    })
}

fn sidebar() -> Json {
    json!({
        "locales":locales(), "refresh_ticks":5,
        "visible_if":{"binding":"spectator", "equals":false},
        "title":text("<bold>Harbor</bold>", "<bold>Hafen</bold>"),
        "lines":[
            {"text":text("Welcome <player>", "Hallo <player>")},
            {"text":text("Queue <queue_position:int>", "Platz <queue_position:int>"),
             "visible_if":{"binding":"rank","equals":"guest"}},
            {"text":text("Online <online:int>", "Online <online:int>")}
        ]
    })
}

fn tab() -> Json {
    json!({
        "locales":locales(), "refresh_ticks":1200,
        "header":text("Server <server>", "Welt <server>"),
        "footer":text("Time <time>", "Zeit <time>"),
        "name_format":text("Guest <player>", "Gast <player>"),
        "sorting_groups":["staff", "guest"]
    })
}

fn motd() -> Json {
    json!({
        "locales":locales(), "refresh_ticks":20,
        "lines":[text("Sail away", "Leinen los"), text("Playing: <online:int>", "Aktiv: <online:int>")],
        "maintenance":[text("Paused", "Wartung"), text("Back soon", "Bis bald")]
    })
}

fn server_list() -> Json {
    json!({
        "locales":locales(), "refresh_ticks":100,
        "normal":{
            "lines":motd()["lines"],
            "icon":{"path":"hub:icon.png", "hash":"0".repeat(64)},
            "players":{"online_binding":"online", "display_max":10},
            "version":text("<color:gold>Open</color>", "<color:gold>Offen</color>")
        },
        "maintenance":{"lines":motd()["maintenance"], "version":text("Closed", "Zu")}
    })
}

fn samples() -> Values {
    Values::from([
        ("player".into(), Value::Text("Sailor".into())),
        ("rank".into(), Value::Text("guest".into())),
        ("spectator".into(), Value::Bool(false)),
        ("queue_position".into(), Value::Int(3)),
        ("online".into(), Value::Int(12)),
        ("server".into(), Value::Text("Port".into())),
        ("time".into(), Value::Text("09:00".into())),
    ])
}

#[test]
fn registered_schemas_validate_all_locales_and_variants_on_create_and_update() -> TestResult {
    let dir = tempfile::tempdir()?;
    let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
    let catalog = BindingCatalog::default();
    cms.register_builtins(&catalog)?;
    cms.register_builtins(&catalog)?;
    for (schema, payload, pointer, bad) in [
        (
            MESSAGE,
            message(),
            "/text/translations/de",
            json!("Hallo <player>! <count>"),
        ),
        (
            SIDEBAR,
            sidebar(),
            "/lines/1/text/packaged",
            json!("<missing>"),
        ),
        (
            TAB_LIST,
            tab(),
            "/header/translations/de",
            json!("<online>"),
        ),
        (MOTD, motd(), "/maintenance/1/packaged", json!("<player>")),
        (
            SERVER_LIST,
            server_list(),
            "/normal/players/online_binding",
            json!("server"),
        ),
    ] {
        let key = format!("hub:{schema}").parse::<atoll_kraken::ContentKey>()?;
        let mut bad_payload = payload.clone();
        *bad_payload.pointer_mut(pointer).unwrap() = bad;
        let error = cms
            .create(key.clone(), schema, VERSION, bad_payload.clone())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(error.details["path"], pointer);
        assert!(cms.get_by_key(&key, None)?.is_none());
        let saved = cms.create(key, schema, VERSION, payload)?;
        let error = cms.update(saved.id, 1, VERSION, bad_payload).unwrap_err();
        assert_eq!(error.details["id"], json!(saved.id));
        assert_eq!(error.details["path"], pointer);
        assert_eq!(cms.get(saved.id, None)?, Some(saved));
    }
    let mut invalid = message();
    invalid["text"]["translations"]["de"] = json!("Ä<click:run_command>bad</click>");
    let error = cms
        .create("hub:unsafe".parse()?, MESSAGE, VERSION, invalid)
        .unwrap_err();
    assert_eq!(error.details["offset"], 2);
    assert!(!serde_json::to_string(&error)?.contains("run_command"));
    Ok(())
}

#[test]
fn schemas_pin_extensions_and_exclude_viewer_data_from_status() -> TestResult {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let mut catalog = BindingCatalog::default();
    catalog.register("score", Kind::Int, Scope::Viewer)?;
    catalog.register("event", Kind::Text, Scope::Public)?;
    assert!(
        catalog
            .register("online", Kind::Text, Scope::Public)
            .is_err()
    );
    assert!(
        catalog
            .register("click", Kind::Text, Scope::Public)
            .is_err()
    );
    let cms = Kraken::new(Store::open(dir.path())?, network);
    cms.register_builtins(&catalog)?;
    drop(cms);
    let cms = Kraken::new(Store::open(dir.path())?, network);
    assert_eq!(
        cms.register_builtins(&BindingCatalog::default())
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let mut board = sidebar();
    board["title"]["packaged"] = json!("<score:int>");
    cms.create("hub:board".parse()?, SIDEBAR, VERSION, board)?;
    let mut status = motd();
    status["lines"][0]["packaged"] = json!("<event>");
    let saved = cms.create("hub:motd".parse()?, MOTD, VERSION, status.clone())?;
    status["lines"][0]["packaged"] = json!("<score:int>");
    assert!(cms.update(saved.id, 1, VERSION, status).is_err());
    Ok(())
}

#[test]
fn preview_player_and_status_surfaces_in_two_locales() -> TestResult {
    let catalog = BindingCatalog::default();
    let values = samples();
    for (locale, title, hello, queue, header, footer, name, first, second, version) in [
        (
            "en_US",
            "Harbor",
            "Welcome Sailor",
            "Queue 3",
            "Server Port",
            "Time 09:00",
            "Guest Sailor",
            "Sail away",
            "Playing: 12",
            "Open",
        ),
        (
            "de-AT",
            "Hafen",
            "Hallo Sailor",
            "Platz 3",
            "Welt Port",
            "Zeit 09:00",
            "Gast Sailor",
            "Leinen los",
            "Aktiv: 12",
            "Offen",
        ),
    ] {
        let render = |id, payload: Json| preview(id, &payload, &catalog, locale, &values);
        let Preview::Sidebar(Some(board)) = render(SIDEBAR, sidebar())? else {
            panic!("sidebar")
        };
        let atoll_kraken::builtin::Presentation::Sidebar(template) =
            catalog.compile(SIDEBAR, &sidebar())?
        else {
            panic!("sidebar template")
        };
        assert_eq!(template.refresh_ticks(), board.refresh_ticks);
        let mut hidden = values.clone();
        hidden.insert("spectator".into(), Value::Bool(true));
        assert!(template.render(locale, &hidden)?.is_none());
        assert_eq!(board.title.component, json!({"bold":true,"text":title}));
        assert_eq!(
            board
                .lines
                .iter()
                .map(|line| line.plain.as_str())
                .collect::<Vec<_>>(),
            [hello, queue, "Online 12"]
        );
        let atoll_kraken::builtin::Presentation::TabList(template) =
            catalog.compile(TAB_LIST, &tab())?
        else {
            panic!("tab list")
        };
        let mut viewer = values.clone();
        viewer.remove("rank");
        viewer.remove("player");
        let [above, below] = template.captions(locale, &viewer)?;
        assert_eq!(
            (above.plain.as_str(), below.plain.as_str()),
            (header, footer)
        );
        assert_eq!(template.refresh_ticks(), 1200);
        let Preview::TabList(list) = render(TAB_LIST, tab())? else {
            panic!("tab list")
        };
        assert_eq!(
            (
                list.header.plain.as_str(),
                list.footer.plain.as_str(),
                list.name.plain.as_str()
            ),
            (header, footer, name)
        );
        assert_eq!(list.sort_index, 1);
        let Preview::Motd(description) = render(MOTD, motd())? else {
            panic!("MOTD")
        };
        assert_eq!(description.lines[0].plain, first);
        assert_eq!(description.lines[1].plain, second);
        assert_eq!(description.description()["extra"][1], json!({"text":"\n"}));
        let Preview::ServerList(status) = render(SERVER_LIST, server_list())? else {
            panic!("status")
        };
        assert_eq!(status.motd.description(), description.description());
        assert_eq!(status.version_name, format!("§6{version}"));
        let players = status.players.unwrap();
        assert_eq!((players.online, players.max), (12, 10));
        assert!(status.icon.is_some());
    }
    Ok(())
}

#[test]
fn audience_and_maintenance_select_only_the_required_values() -> TestResult {
    let catalog = BindingCatalog::default();
    let mut values = samples();
    values.remove("queue_position");
    let render = |values: &Values| preview(SIDEBAR, &sidebar(), &catalog, "en", values);
    assert_eq!(
        render(&values).unwrap_err().path,
        "/lines/1/text/translations/en"
    );
    values.insert("rank".into(), Value::Text("staff".into()));
    let Preview::Sidebar(Some(board)) = render(&values)? else {
        panic!("sidebar")
    };
    assert_eq!(board.lines.len(), 2);
    let spectator = Values::from([("spectator".into(), Value::Bool(true))]);
    assert_eq!(render(&spectator)?, Preview::Sidebar(None));
    let maintenance = Values::from([("maintenance".into(), Value::Bool(true))]);
    let Preview::ServerList(status) =
        preview(SERVER_LIST, &server_list(), &catalog, "de", &maintenance)?
    else {
        panic!("status")
    };
    assert!(status.icon.is_none() && status.players.is_none());
    assert_eq!(status.version_name, "Zu");
    let Preview::Motd(lines) = preview(MOTD, &motd(), &catalog, "de", &maintenance)? else {
        panic!("MOTD")
    };
    assert_eq!(lines.lines[0].plain, "Wartung");
    assert_eq!(lines.lines, status.motd.lines);
    Ok(())
}

#[test]
fn invalid_structure_types_refresh_and_layout_are_pointed_at_the_field() {
    let catalog = BindingCatalog::default();
    for (schema, mut payload, pointer, bad) in [
        (SIDEBAR, sidebar(), "/visible_if/equals", json!("false")),
        (
            SIDEBAR,
            sidebar(),
            "/lines/1/visible_if/binding",
            json!("unknown"),
        ),
        (
            SIDEBAR,
            sidebar(),
            "/lines",
            json!(vec![sidebar()["lines"][0].clone(); 16]),
        ),
        (SIDEBAR, sidebar(), "/refresh_ticks", json!(4)),
        (TAB_LIST, tab(), "/refresh_ticks", json!(1201)),
        (TAB_LIST, tab(), "/sorting_groups/1", json!("staff")),
        (MOTD, motd(), "/refresh_ticks", json!(19)),
        (MOTD, motd(), "/lines", json!([])),
        (SERVER_LIST, server_list(), "/refresh_ticks", json!(0)),
        (
            SERVER_LIST,
            server_list(),
            "/normal/players/display_max",
            json!(0),
        ),
        (
            SERVER_LIST,
            server_list(),
            "/normal/icon/path",
            json!("hub:icon.jpg"),
        ),
        (
            SERVER_LIST,
            server_list(),
            "/maintenance/version/packaged",
            json!("bad\nline"),
        ),
    ] {
        *payload.pointer_mut(pointer).unwrap() = bad;
        let error = preview(schema, &payload, &catalog, "de", &samples()).unwrap_err();
        assert_eq!(error.path, pointer);
    }
    for (source, reason) in [
        ("i".repeat(65), "UTF-16"),
        ("W".repeat(46), "px"),
        ("a\nb".into(), "lines"),
    ] {
        let mut payload = motd();
        payload["lines"][0]["translations"]["en"] = json!(source);
        let error = preview(MOTD, &payload, &catalog, "de", &samples()).unwrap_err();
        assert_eq!(error.path, "/lines/0/translations/en");
        assert!(error.message.contains(reason));
    }
    let mut values = samples();
    values.insert("player".into(), Value::Text("W".repeat(40)));
    let error = preview(SIDEBAR, &sidebar(), &catalog, "de", &values).unwrap_err();
    assert_eq!(error.path, "/lines/0/text/translations/de");
    assert!(error.message.contains("px"));
}

#[test]
fn preview_requires_object_fields_and_reports_missing_keys() -> TestResult {
    let catalog = BindingCatalog::default();
    let mut payload = message();
    let ready = catalog.compile(MESSAGE, &payload)?;
    let args = Values::from([
        ("player".into(), Value::Text("Sailor".into())),
        ("count".into(), Value::Int(4)),
    ]);
    for (locale, expected) in [("de", "Hallo Sailor! 4"), ("en", "Hello Sailor! 4")] {
        let Preview::Message(text) = ready.render(locale, &args)? else {
            panic!("message")
        };
        assert_eq!(text.plain, expected);
    }
    let text = payload["text"].take();
    // Serde accepts some structs as positional arrays. Kraken requires objects.
    payload["text"] = json!([text["translations"], text["packaged"]]);
    assert_eq!(
        catalog.compile(MESSAGE, &payload).unwrap_err().path,
        "/text"
    );
    payload["text"] = json!({"translations":text["translations"]});
    assert_eq!(
        catalog.compile(MESSAGE, &payload).unwrap_err().path,
        "/text/packaged"
    );
    Ok(())
}

#[test]
fn an_earlier_menu_definition_is_told_from_a_customised_one() -> TestResult {
    assert!(BindingCatalog::default().schemas().iter().all(is_current));
    let mut custom = BindingCatalog::default();
    custom.register("coins", Kind::Int, Scope::Viewer)?;
    let mut menu = custom
        .schemas()
        .into_iter()
        .find(|schema| schema.id == MENU)
        .ok_or("no menu schema")?;
    menu.json_schema["x-atoll-actions"] = json!({});
    assert!(is_current(&menu), "bindings and actions may differ");
    // A reworded doc comment changes no field.
    menu.json_schema["description"] = json!("Earlier words");
    menu.json_schema["properties"]["pages"]["description"] = json!("Earlier words");
    menu.json_schema["$defs"]["MenuSlot"]["properties"]["index"]["description"] = json!("Before");
    assert!(is_current(&menu), "descriptions may differ");
    // A field that happens to be called description is not an annotation.
    let mut field = menu.clone();
    field.json_schema["properties"]["description"] = json!({"type":"string"});
    assert!(!is_current(&field));
    // As installed before a menu could be opened by an item.
    let fields = menu.json_schema["properties"].as_object_mut();
    assert!(
        fields
            .and_then(|fields| fields.remove("opened_by"))
            .is_some()
    );
    assert!(!is_current(&menu));
    Ok(())
}
