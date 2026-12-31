//! A table of a page can show every entry of a type, and a page can be about
//! one player whom staff choose above it.
#![cfg(test)]
#![cfg(unix)]

use std::fs;

use atoll_part::{check_draft, page::cell};
use serde_json::{Value, json};
use tempfile::TempDir;

const RIGHTS: &str = r#""club.read","content.read","players.read""#;

fn folder(rights: &str, output: &Value, page: &Value) -> TempDir {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let manifest = format!(
        r#"
format=1
id="club.passes"
version="1.0.0"
host="^1"
rights=[{rights}]
provide=[
  {{kind="type",id="club.course",file="course.json"}},
  {{kind="service",id="club.desk",file="desk.wasm",definitions=[],functions={{
    look={{inputs={{member="atoll.player"}},outputs={{courses="atoll.list"}}}}
  }}}},
  {{kind="operation",id="club.look",file="look.json"}},
  {{kind="page",id="club.staff",file="page.json"}}
]
"#
    );
    fs::write(dir.path().join("part.toml"), manifest).unwrap();
    let look = json!({
        "version":1,"summary":"Look up the courses of one member","uses":"club.desk.look",
        "right":"club.read","risk":"read",
        "input":{"type":"object","additionalProperties":false,"required":["member"],"properties":{
            "member":{"type":"string","x-atoll-type":"atoll.player"}
        }},
        "output":output
    });
    let course = json!({"version":1,"json_schema":{"type":"object"}});
    for (name, data) in [
        ("course.json", &course),
        ("look.json", &look),
        ("page.json", page),
    ] {
        fs::write(dir.path().join(name), data.to_string()).unwrap();
    }
    dir
}

fn output() -> Value {
    json!({
        "type":"object","additionalProperties":false,"required":["courses"],"properties":{
            "courses":{"type":"array","items":{
                "type":"object","additionalProperties":false,"required":["course","members"],
                "properties":{
                    "course":{"type":"string","x-atoll-type":"club.course"},
                    "members":{"type":"integer"}
                }
            }}
        }
    })
}

fn page() -> Value {
    json!({
        "version":1,"address":"courses","title":"Courses",
        "reads":{"all":{"operation":"club.look","arguments":{"member":"selection.player"}}},
        "blocks":[{"id":"courses","label":"Courses","widget":{
            "kind":"table","read":"all","rows":"courses","entries":"club.course",
            "columns":[
                {"id":"course","label":"Course","field":"course"},
                {"id":"members","label":"Members","field":"members"}
            ]
        }}]
    })
}

/// The messages about the page, or none if everything fits.
fn messages(rights: &str, output: &Value, page: &Value) -> Vec<String> {
    let dir = folder(rights, output, page);
    let problems = check_draft(dir.path(), &[]).err();
    let problems = problems.into_iter().flatten();
    problems
        .map(|problem| format!("{}: {}", problem.file, problem.message))
        .collect()
}

#[test]
fn a_table_shows_the_entries_of_a_type_beside_the_rows_of_a_read() {
    assert_eq!(messages(RIGHTS, &output(), &page()), [""; 0]);
    let rows = output();
    let course = cell(&rows, Some("courses"), "course").unwrap();
    assert_eq!(course["x-atoll-type"], "club.course");
    assert!(cell(&rows, Some("courses"), "other").is_none());
    assert!(cell(&rows, None, "course").is_none());

    let hint = "Let the first column hold the entry, a field with the x-atoll-type club.course";
    let mut turned = page();
    let columns = &mut turned["blocks"][0]["widget"]["columns"];
    columns.as_array_mut().unwrap().reverse();
    let mut plain = output();
    let row = &mut plain["properties"]["courses"]["items"]["properties"]["course"];
    *row = json!({"type":"string"});
    for (output, page) in [(output(), turned), (plain, page())] {
        let messages = messages(RIGHTS, &output, &page);
        assert!(messages.iter().any(|m| m.ends_with(hint)), "{messages:?}");
    }
    let mut unknown = page();
    unknown["blocks"][0]["widget"]["entries"] = json!("club.guest");
    let messages = messages(RIGHTS, &output(), &unknown);
    let hint = "Choose an editable content type";
    assert!(messages.iter().any(|m| m.contains(hint)), "{messages:?}");
}

#[test]
fn names_on_a_page_need_the_right_to_read_them() {
    for (rights, wanted) in [
        (
            r#""club.read","players.read""#,
            "Request content.read in part.toml to offer",
        ),
        (
            r#""club.read","content.read""#,
            "Request players.read in part.toml to offer",
        ),
    ] {
        let messages = messages(rights, &output(), &page());
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains(wanted), "{messages:?}");
    }
}
