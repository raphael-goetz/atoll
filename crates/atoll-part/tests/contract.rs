//! Check author-visible behaviour including malformed inputs and partial sets.

#![cfg(test)]

use std::{fs, path::Path};

use atoll_part::{Manifest, check, list, page, parse, recipe, resolve};

fn header(id: &str) -> String {
    format!("format = 1\nid = \"{id}\"\nversion = \"1.0.0\"\nhost = \"^1\"\n")
}

fn part(id: &str, body: &str) -> Manifest {
    parse(&(header(id) + body)).unwrap()
}

#[test]
fn parser_property_only_portable_qualified_ids_survive_toml_round_trip() {
    // Enumerate the ASCII alphabet at the start and inside a segment with
    // JSON's TOML-compatible string escapes. Include some non-ASCII input.
    for ch in (' '..='~').chain(['é', '界', '🦀']) {
        for start in [false, true] {
            let id = if start {
                format!("team.{ch}a")
            } else {
                format!("team.a{ch}b")
            };
            let text =
                header("test.part").replace("\"test.part\"", &serde_json::to_string(&id).unwrap());
            let valid = ch.is_ascii_lowercase()
                || (!start && (ch.is_ascii_digit() || matches!(ch, '_' | '.')));
            match parse(&text) {
                Ok(manifest) => {
                    assert!(valid, "unexpectedly accepted {id}");
                    assert_eq!(manifest.id, id);
                    assert_eq!(manifest.version.to_string(), "1.0.0");
                }
                Err(errors) => {
                    assert!(!valid, "unexpected rejection of {id}: {errors:?}");
                    assert!(errors.iter().all(|e| e.line == 2));
                }
            }
        }
    }
}

#[test]
fn resolver_property_every_three_part_graph_agrees_with_a_permutation_oracle() {
    // All directed graphs, including self edges. Compare against exhaustive
    // valid startup orders, not another implementation of the graph walk.
    let ids = ["team.a", "team.b", "team.c"];
    let permutations = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for mask in 0..512 {
        let edge = |from: usize, to: usize| mask & (1 << (3 * from + to)) != 0;
        let mut parts: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let mut text = header(id);
                for (j, other) in ids.iter().enumerate() {
                    if edge(i, j) {
                        text.push_str(&format!(
                            "[[require]]\nid = \"{other}\"\nversion = \"^1\"\n"
                        ));
                    }
                }
                parse(&text).unwrap()
            })
            .collect();
        let expected = permutations.iter().find(|order| {
            order
                .iter()
                .enumerate()
                .all(|(i, &a)| order[i..].iter().all(|&b| !edge(a, b)))
        });
        let actual = resolve(&parts);
        assert_eq!(actual.is_ok(), expected.is_some(), "graph {mask}");
        if let Some(first) = expected {
            let order = actual.unwrap().order;
            assert_eq!(order, first.map(|i| ids[i]));
            parts.reverse();
            assert_eq!(resolve(&parts).unwrap().order, order);
        }
    }
}

#[test]
fn independent_declarations_report_their_own_lines() {
    let bad = header("Bad")
        + r#"rights = ["bad"]
[[provide]]
kind = "unknown"
id = "test.bad"
file = "none"
[[provide]]
kind = "type"
id = "test.type"
file = "../outside"
[[require]]
id = "test.base"
version = "^1"
git = { url = "https://example.org/team/project", commit = "main" }
"#;
    let errors = parse(&bad).unwrap_err();
    assert_eq!(errors.len(), 5, "{errors:?}");
    assert!(errors.iter().all(|e| e.file == "part.toml"));
    for line in [2, 5, 6, 10, 14] {
        assert!(errors.iter().any(|e| e.line == line), "{errors:?}");
    }
}

#[test]
fn omitted_and_mistyped_headers_do_not_hide_issues_in_other_files() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("part.toml"),
        "id = 42\nversion = true\nrights = [7]\n[[provide]]\nkind='type'\nid='demo.quest'\nfile='quest.json'\n",
    ).unwrap();
    fs::write(dir.path().join("quest.json"), "{\n!}").unwrap();
    let errors = check(dir.path()).unwrap_err();
    for reason in [
        "format 1",
        "dotted ID",
        "exact version",
        "host version",
        "each right",
    ] {
        assert!(
            errors.iter().any(|e| e.message.contains(reason)),
            "{errors:?}"
        );
    }
    assert!(errors.iter().any(|e| e.file == "quest.json" && e.line == 2));
}

#[test]
fn dependencies_are_required_and_multiple_writers_are_not_silent() {
    let needs = part(
        "trail.quest",
        r#"
[[require]]
id = "maps.catalogue"
version = "^2"
[[provide]]
kind = "state"
key = []
id = "trail.totals"
retention_days = 7
file = "stats.json"
"#,
    );
    assert!(resolve(std::slice::from_ref(&needs)).is_err());
    assert!(
        parse(&(header("demo.test") + "[[require]]\nid='demo.extra'\nversion='*'\noptional=true"))
            .is_err()
    );
    assert!(
        parse(
            &(header("demo.test") + "[[provide]]\nid='demo.extra'\nkind='test'\nfile='test.json'")
        )
        .is_err()
    );
    let other = part(
        "maps.catalogue",
        r#"
[[provide]]
kind = "state"
key = [{name="owner", kind="player"}]
id = "trail.totals"
retention_days = 30
file = "other.json"
"#,
    );
    let errors = resolve(&[other, needs]).unwrap_err();
    assert!(errors.iter().any(|e| e.message.contains("^2")));
    assert!(errors.iter().any(|e| e.message.contains("already belongs")));
}

#[test]
fn reject_ambiguous_replacements_and_undeclared_state() {
    let unit = part(
        "demo.rules",
        r#"
[[provide]]
kind = "recipe"
id = "demo.key"
file = "key.json"
[[provide]]
kind = "service"
id = "demo.door"
file = "door.wasm"
definitions = []
functions = { open = { reads = { key = { state="demo.missing", key={} } } } }
[[replace]]
recipe = "demo.key"
step = "turn"
with = "demo.key"
[[replace]]
recipe = "demo.key"
step = "turn"
with = "demo.key"
"#,
    );
    let errors = resolve(&[unit]).unwrap_err();
    assert!(errors.iter().any(|e| e.message.contains("replacement")));
    assert!(errors.iter().any(|e| e.message.contains("demo.missing")));
}

#[test]
fn two_games_can_share_a_recipe_and_supply_their_own_typed_settings() {
    let rules = part(
        "demo.rules",
        r#"[[provide]]
kind = "recipe"
id = "demo.key_block"
file = "key-block.json"
"#,
    );
    let game = |id: &str, settings: &str| {
        part(
            &format!("demo.{id}"),
            &format!(
                r#"
[[require]]
id = "demo.rules"
version = "^1"
[[provide]]
kind = "type"
id = "demo.{id}_settings"
file = "settings.json"
[[provide]]
kind = "game"
id = "demo.{id}_game"
file = "game.wasm"
settings = "demo.{settings}_settings"
capabilities = []
start="open"
end="finish"
functions={{open={{}},finish={{}}}}
"#
            ),
        )
    };
    let room = game("room", "room");
    let maze = game("maze", "maze");
    let plan = resolve(&[room.clone(), rules.clone(), maze]).unwrap();
    assert_eq!(plan.order, ["demo.rules", "demo.maze", "demo.room"]);
    let undeclared = game("maze", "room");
    let errors = resolve(&[rules, room, undeclared]).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.message.contains("demo.room_settings"))
    );
}

#[test]
fn digests_cover_even_undeclared_source_files_and_detect_removal_or_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("part.toml"), header("demo.test")).unwrap();
    fs::write(root.join("lib.rs"), "// code").unwrap();
    let lock = check(root).unwrap().lock;
    assert_eq!(lock.files.len(), 2);
    fs::write(root.join("part.lock"), serde_json::to_vec(&lock).unwrap()).unwrap();
    assert_eq!(check(root).unwrap().lock, lock);
    fs::write(root.join("lib.rs"), "// changed").unwrap();
    fs::write(root.join("extra.json"), "{}").unwrap();
    assert_eq!(check(root).unwrap_err().len(), 2);
    fs::remove_file(root.join("lib.rs")).unwrap();
    assert!(
        check(root)
            .unwrap_err()
            .iter()
            .any(|e| e.message.contains("missing file lib.rs"))
    );
}

#[cfg(unix)]
#[test]
fn reject_linked_directories_and_files_including_the_manifest() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let part = dir.path().join("part");
    fs::create_dir(&part).unwrap();
    fs::write(dir.path().join("private"), header("demo.test")).unwrap();
    symlink("../private", part.join("part.toml")).unwrap();
    symlink("..", part.join("more")).unwrap();
    let errors = check(&part).unwrap_err();
    for file in ["part.toml", "more"] {
        assert!(
            errors
                .iter()
                .any(|e| e.file == file && e.message.contains("link"))
        );
    }
}

#[test]
fn multiple_bad_files_do_not_mask_missing_files_or_a_bad_component() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut text = header("demo.test");
    for kind in ["type", "recipe", "page", "service"] {
        text.push_str(&format!(
            "[[provide]]\nkind = \"{kind}\"\nid = \"demo.{kind}\"\nfile = \"{kind}\"\n"
        ));
    }
    text.push_str("definitions = []\nfunctions = { start={} }\n");
    fs::write(root.join("part.toml"), text).unwrap();
    fs::write(
        root.join("type"),
        r#"{"version":1,"json_schema":{"$ref":"https://example.org/schema"}}"#,
    )
    .unwrap();
    fs::write(root.join("page"), "{\n\"script\": \"no\"}").unwrap();
    fs::write(root.join("service"), b"\0asm\x0d\0\x01\0").unwrap();
    let errors = check(root).unwrap_err();
    for file in ["type", "page", "service", "part.toml"] {
        assert!(errors.iter().any(|e| e.file == file), "{errors:?}");
    }
    assert!(errors.iter().any(|e| e.file == "page" && e.line == 2));
}

#[test]
fn sizes_and_fan_out_are_bounded_before_resolving() {
    assert!(parse(&" ".repeat(65537)).is_err());
    let mut text = header("demo.root");
    for n in 0..33 {
        text.push_str(&format!(
            "[[require]]\nid = \"demo.part{n}\"\nversion = \"*\"\n"
        ));
    }
    assert!(
        parse(&text)
            .unwrap_err()
            .iter()
            .any(|e| e.message.contains("32 dependencies"))
    );
}

#[test]
fn json_schemas_match_the_public_rust_types_and_the_authors_documents() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (name, folder, schema) in [
        ("page", "studio", page::schema()),
        ("recipe", "recipes", recipe::schema()),
        ("list", "lists", list::schema()),
    ] {
        let file = root.join(format!("schema/{name}.json"));
        let encoded = serde_json::to_string_pretty(&schema).unwrap() + "\n";
        if std::env::var_os("ATOLL_WRITE_PART_SCHEMAS").is_some() {
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, &encoded).unwrap();
        }
        // Other workspace members can enable serde_json's preserve_order.
        // Object field order is immaterial to a JSON Schema.
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved, serde_json::to_value(&schema).unwrap());
        let schema = jsonschema::validator_for(&serde_json::to_value(schema).unwrap()).unwrap();
        for entry in
            fs::read_dir(root.join("../../examples/parts/beacon-quests").join(folder)).unwrap()
        {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            schema
                .validate(&serde_json::from_slice(&bytes).unwrap())
                .unwrap();
        }
    }
}

#[test]
fn independently_checked_branches_must_agree_on_the_bytes_of_shared_dependencies() {
    let base = tempfile::tempdir().unwrap();
    let middle = tempfile::tempdir().unwrap();
    let top = tempfile::tempdir().unwrap();
    let needs = |id| format!("[[require]]\nid='{id}'\nversion='^1'\n");
    fs::write(base.path().join("part.toml"), header("demo.base")).unwrap();
    fs::write(
        middle.path().join("part.toml"),
        header("demo.middle") + &needs("demo.base"),
    )
    .unwrap();
    fs::write(
        top.path().join("part.toml"),
        header("demo.top") + &needs("demo.middle") + &needs("demo.base"),
    )
    .unwrap();
    let mut set = vec![check(base.path()).unwrap()];
    set.push(atoll_part::check_with(middle.path(), &set).unwrap());
    assert!(atoll_part::check_with(top.path(), &set).is_ok());
    fs::write(base.path().join("new.txt"), "Another build").unwrap();
    set[0] = check(base.path()).unwrap();
    let errors = atoll_part::check_with(top.path(), &set).unwrap_err();
    assert!(errors.iter().any(|e| e.file == "demo.middle/part.lock"));
}

#[test]
fn a_listener_needs_the_event_version_a_direct_dependency_and_its_own_right() {
    let source = tempfile::tempdir().unwrap();
    let listener = tempfile::tempdir().unwrap();
    fs::write(
        source.path().join("part.toml"),
        header("game.rounds")
            + r#"rights = ["game.events"]
[[provide]]
id = "game.finished"
kind = "event"
right = "game.events"
file = "finished.json"
"#,
    )
    .unwrap();
    fs::write(
        source.path().join("finished.json"),
        r#"{"version":2,"json_schema":{"type":"object","properties":{},"additionalProperties":false}}"#,
    )
    .unwrap();
    let checked = [check(source.path()).unwrap()];
    let parent = listener.path().join("part.toml");
    let text = header("demo.listener")
        + r#"rights = ["game.events","messages.send"]
[[require]]
id = "game.rounds"
version = "^1"
[[provide]]
id = "demo.listen"
kind = "recipe"
file = "listen.json"
"#;
    let recipe = r#"{
        "version":1,"on":{"event":"game.finished","version":2},
        "inputs":{},"outputs":{},"connections":[],
        "steps":[{"id":"notice","uses":"atoll.notify","constants":{"message":"Done"}}]
    }"#;
    let file = listener.path().join("listen.json");
    fs::write(&parent, &text).unwrap();
    fs::write(&file, recipe).unwrap();
    let inspect = || atoll_part::check_with(listener.path(), &checked);
    assert_eq!(
        inspect().unwrap().resolution.order,
        ["game.rounds", "demo.listener"]
    );
    fs::write(&file, recipe.replace("\"version\":2", "\"version\":3")).unwrap();
    assert!(inspect().is_err());
    fs::write(&file, recipe).unwrap();
    fs::write(&parent, text.replace("game.events", "another.right")).unwrap();
    assert!(inspect().is_err());
    fs::write(&parent, text.replace("game.rounds", "studio.other")).unwrap();
    assert!(inspect().is_err());
}

#[test]
fn nested_references_and_reordering_follow_the_declared_array_and_stable_key() {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
    let root = tempfile::tempdir().unwrap();
    let text = header("trail.edit")
        + r#"rights=["content.read"]
[[provide]]
kind="type"
id="trail.place"
file="place.json"
[[provide]]
kind="type"
id="trail.quest"
file="quest.json"
[[provide]]
kind="page"
id="trail.edit"
file="form.json"
"#;
    fs::write(root.path().join("part.toml"), &text).unwrap();
    let write = |name, data: &str| fs::write(root.path().join(name), data).unwrap();
    let quest = fs::read_to_string(example.join("types/quest.json")).unwrap();
    let form = fs::read_to_string(example.join("studio/quest-form.json")).unwrap();
    write(
        "place.json",
        &fs::read_to_string(example.join("types/place.json")).unwrap(),
    );
    write("quest.json", &quest);
    write("form.json", &form);
    let denied = check(root.path()).unwrap_err();
    assert!(
        denied
            .iter()
            .any(|e| e.file == "form.json" && e.message.contains("cms.write"))
    );
    write(
        "part.toml",
        &text.replace(r#""content.read""#, r#""content.read","cms.write""#),
    );
    let staged = check(root.path()).unwrap();
    let t = &staged.documents.definitions["trail.quest"];
    assert!(t.field("/steps/*/map").is_some());
    assert!(t.field("/steps/map").is_none());
    assert!(t.field("/steps/*/*/map").is_none());
    write("quest.json", &quest.replace("/steps/*/map", "/steps/map"));
    write(
        "form.json",
        &form.replace(r#""reorder_by": "id""#, r#""reorder_by": "place""#),
    );
    let errors = check(root.path()).unwrap_err();
    for reason in ["string ID or list", "picker", "required permanent"] {
        assert!(
            errors.iter().any(|e| e.message.contains(reason)),
            "{errors:?}"
        );
    }
}

#[test]
fn a_form_can_edit_a_named_read_but_missing_sources_and_read_cycles_are_errors() {
    let mut page: page::Page = serde_json::from_str(
        r#"{
        "version":1,"title":"Edit","address":"quest",
        "states":{"loading":"Loading","empty":"No entries","error":"Retry","stale":"Out of date"},
        "reads":{"draft":{"operation":"example.get","arguments":{"id":"selection.id"}}},
        "blocks":[
            {"id":"editor","label":"Edit","widget":{"kind":"form","definition":"example.quest",
             "source":"draft.payload","fields":[{"path":"/title","label":"Title"}]}},
            {"id":"save","label":"Save","widget":{"kind":"action",
             "call":{"operation":"example.save","arguments":{"patch":"editor.changes"}}}}
        ]
    }"#,
    )
    .unwrap();
    page.validate(&mut |_, reason| panic!("{reason}"));
    let call = page.reads.remove("draft").unwrap();
    page.reads.insert("other".into(), call);
    page.reads
        .get_mut("other")
        .unwrap()
        .arguments
        .insert("id".into(), "other.id".into());
    let mut errors = Vec::new();
    page.validate(&mut |_, reason| errors.push(reason.to_owned()));
    assert!(errors.iter().any(|e| e.contains("cycle")));
    assert!(errors.iter().any(|e| e.contains("initial value")));
}

// The control of each text that `shop` takes.
const PLACES: [&str; 5] = ["title", "goods", "goods", "order", "states"];

fn shop(words: [&str; 5]) -> page::Page {
    let [title, label, column, field, empty] = words;
    serde_json::from_value(serde_json::json!({
        "version":1,"title":title,"address":"shop","states":{"empty":empty},
        "reads":{"goods":{"operation":"example.list"}},
        "blocks":[
            {"id":"goods","label":label,"widget":{"kind":"table","read":"goods","rows":null,
             "columns":[{"id":"price","label":column,"field":"price"}]}},
            {"id":"order","label":"Order","widget":{"kind":"operation_form",
             "operation":"example.order","fields":[{"path":"/code","label":field}]}}
        ]
    }))
    .unwrap()
}

fn refused(page: &page::Page) -> Vec<String> {
    let mut refused = Vec::new();
    page.validate(&mut |id, reason| refused.push(format!("{id}: {reason}")));
    refused
}

#[test]
fn every_text_of_a_page_has_a_length_limit() {
    let limits = [80, 80, 80, 80, 200];
    let longest = limits.map(|limit| "ä".repeat(limit));
    let words = longest.each_ref().map(String::as_str);
    assert_eq!(refused(&shop(words)), [""; 0]);
    for (place, id) in PLACES.into_iter().enumerate() {
        let long = format!("{}!", words[place]);
        let mut words = words;
        words[place] = &long;
        let limit = limits[place];
        assert_eq!(
            refused(&shop(words)),
            [format!("{id}: Use at most {limit} characters in this text")]
        );
    }
}

#[test]
fn no_text_of_a_page_can_ask_for_a_password_or_a_sign_in_code() {
    // Players pay with tokens here, and doors in a game have codes.
    let honest = ["Tokens", "Door codes", "Price in tokens", "Code", "Signs"];
    assert_eq!(refused(&shop(honest)), [""; 0]);
    for (place, id) in PLACES.into_iter().enumerate() {
        for words in [
            "Your Password",
            "Pass\u{200b}phrase",
            "Recovery codes",
            "Enter the sign-in code",
            "Passwort eingeben",
        ] {
            let mut texts = honest;
            texts[place] = words;
            let refused = refused(&shop(texts));
            assert_eq!(refused.len(), 1, "{words}: {refused:?}");
            assert!(refused[0].starts_with(&format!("{id}: Choose other words.")));
        }
    }
}

// Studio shows the descriptions of a type and of an operation below its
// fields. A name can be anything, for example for a door in the game.
#[test]
fn no_description_of_a_field_can_ask_for_a_password() {
    let check = |word: &str, usual: &str| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let part =
            header("trail.doors") + r#"provide = [{kind="type",id="trail.door",file="door.json"}]"#;
        fs::write(root.join("part.toml"), part).unwrap();
        // The second field has a name that means something in a schema.
        let door = format!(
            r##"{{"version":1,"json_schema":{{"type":"object",
                "properties":{{"password":{{"$ref":"#/$defs/word"}},
                    "default":{{"type":"string","description":"{usual}"}}}},
                "$defs":{{"word":{{"type":"string","enum":["password"],
                    "description":"{word}"}}}}}}}}"##
        );
        fs::write(root.join("door.json"), door).unwrap();
        atoll_part::check(root).map(|_| ())
    };
    let (open, ask) = ("The word that opens this door.", "Your password for Atoll");
    check(open, open).unwrap();
    for (line, found) in [(3, check(open, ask)), (5, check(ask, open))] {
        let errors = found.unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].message.starts_with("Choose other words."));
        assert_eq!(
            (errors[0].file.as_str(), errors[0].line),
            ("door.json", line)
        );
    }
}

#[test]
fn a_read_cannot_hide_a_mutation_and_a_picker_must_match_its_reference() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let text = header("trail.quest_page")
        + r#"rights = ["content.read"]
[[provide]]
kind = "type"
id = "trail.quest"
file = "quest.json"
[[provide]]
kind = "page"
id = "trail.form"
file = "form.json"
"#;
    fs::write(root.join("part.toml"), text).unwrap();
    fs::write(root.join("quest.json"),r#"{"version":1,"json_schema":{"type":"object","properties":{"map":{"type":"string"}}},"references":{"/map":"atoll.map"}}"#).unwrap();
    fs::write(
        root.join("form.json"),
        r#"{
        "version":1,"address":"quest","title":"Quest",
        "states":{"loading":"Loading","empty":"No entries","error":"Retry","stale":"Out of date"},
        "reads":{"list":{"operation":"kraken.release.publish"}},
        "blocks":[{"id":"form","label":"Map","widget":{"kind":"form","definition":"trail.quest",
        "fields":[{"path":"/map","label":"Map","picker":"atoll.reward"}]}}]
    }"#,
    )
    .unwrap();
    let errors = check(root).unwrap_err();
    for message in ["read operation", "content.publish", "picker"] {
        assert!(
            errors.iter().any(|e| e.message.contains(message)),
            "{errors:?}"
        );
    }
}

#[test]
fn replacement_is_checked_by_step_id_and_signature_and_cannot_recurse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let text = header("demo.game")
        + r#"rights=["messages.send"]
[[provide]]
kind="recipe"
id="demo.lock"
file="lock.json"
[[provide]]
kind="recipe"
id="demo.other"
file="other.json"
[[replace]]
recipe="demo.lock"
step="turn"
with="demo.other"
"#;
    let recipe = r#"{
      "version":1,"inputs":{"message":"atoll.text"},"outputs":{},
      "steps":[{"id":"turn","uses":"atoll.notify"}],
      "connections":[{"id":"start","from":"input.message","to":"turn.message"}]
    }"#;
    fs::write(root.join("part.toml"), text).unwrap();
    fs::write(root.join("lock.json"), recipe).unwrap();
    let path = root.join("other.json");
    fs::write(&path, recipe).unwrap();
    assert_eq!(
        check(root).unwrap().resolution.bindings["demo.lock"]["turn"],
        "demo.other"
    );
    fs::write(&path, recipe.replace("atoll.text", "atoll.number")).unwrap();
    assert!(
        check(root)
            .unwrap_err()
            .iter()
            .any(|e| e.message.contains("inputs"))
    );
    fs::write(&path, recipe.replace("atoll.notify", "demo.lock")).unwrap();
    assert!(
        check(root)
            .unwrap_err()
            .iter()
            .any(|e| e.message.contains("cycle"))
    );
}

#[test]
fn same_version_dependency_with_different_bytes_invalidates_its_consumer_lock() {
    let source = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    fs::write(source.path().join("part.toml"), header("demo.rules")).unwrap();
    fs::write(user.path().join("part.toml"),header("demo.user")+r#"[[require]]
id = "demo.rules"
version = "^1"
git = { url = "https://example.org/team/project", commit = "0123456789abcdef0123456789abcdef01234567" }
"#).unwrap();
    let inspect = || atoll_part::check_with(user.path(), &[check(source.path()).unwrap()]);
    let lock = inspect().unwrap().lock;
    let dep = &lock.dependencies["demo.rules"];
    assert_eq!(dep.version.to_string(), "1.0.0");
    assert_eq!(dep.git.as_ref().unwrap().commit.len(), 40);
    fs::write(
        user.path().join("part.lock"),
        serde_json::to_vec_pretty(&lock).unwrap(),
    )
    .unwrap();
    assert_eq!(lock, inspect().unwrap().lock);
    fs::write(source.path().join("README.md"), "Changed").unwrap();
    assert!(
        inspect()
            .unwrap_err()
            .iter()
            .any(|e| e.file == "part.lock" && e.message.contains("dependency changed"))
    );
}

#[test]
fn a_bound_cycle_across_two_parts_is_refused() {
    let base = tempfile::tempdir().unwrap();
    let replacement = tempfile::tempdir().unwrap();
    let recipe = r#"{"version":1,"inputs":{"message":"atoll.text"},"outputs":{},"connections":[{"id":"wire","from":"input.message","to":"lamp.message"}],"steps":[
        {"id":"lamp","uses":"atoll.notify"}
    ]}"#;
    let export = "[[provide]]\nkind='recipe'\nid='demo.lights'\nfile='recipe.json'\n";
    fs::write(
        base.path().join("part.toml"),
        header("demo.base") + "rights=['messages.send']\n" + export,
    )
    .unwrap();
    fs::write(base.path().join("recipe.json"), recipe).unwrap();
    let text = header("demo.change")
        + &export.replace("demo.lights", "demo.cycle")
        + r#"
[[require]]
id = "demo.base"
version = "^1"
[[replace]]
recipe = "demo.lights"
step = "lamp"
with = "demo.cycle"
"#;
    fs::write(replacement.path().join("part.toml"), text).unwrap();
    fs::write(
        replacement.path().join("recipe.json"),
        recipe.replace("atoll.notify", "demo.lights"),
    )
    .unwrap();
    let errors =
        atoll_part::check_with(replacement.path(), &[check(base.path()).unwrap()]).unwrap_err();
    assert!(errors.iter().any(|e| e.message.contains("cycle")));
}
