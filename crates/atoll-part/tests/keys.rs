//! The declared function is the single source of record and port bindings.
use atoll_part::{Kind, parse};

#[test]
fn an_ordered_record_key_supports_an_exact_player_and_an_entry_page() {
    let source = r#"format=1
id="team.season"
version="1.0.0"
host="^1"

[[provide]]
kind="state"
id="team.score"
file="score.json"
retention_days=90
key=[{name="season",kind="entry",definition="team.season"},{name="player",kind="player"}]

[[provide]]
kind="service"
id="team.board"
file="board.wasm"
definitions=["team.season"]
[provide.functions.leaders]
inputs={season="team.season"}
reads={scores={state="team.score",key={season="season"},limit=100}}
"#;
    let manifest = parse(source).unwrap();
    let Kind::State { key, .. } = &manifest.provide[0].1.kind else {
        panic!()
    };
    assert_eq!(key[0].name, "season");
    let Kind::Service { functions, .. } = &manifest.provide[1].1.kind else {
        panic!()
    };
    assert_eq!(functions["leaders"].reads["scores"].limit, Some(100));
    assert!(parse(&source.replace("name=\"player\"", "name=\"season\"")).is_err());
    assert!(parse(&source.replace("team.score", "team.invalid-name")).is_err());
}

#[test]
fn no_optional_dependency_or_executable_test_declaration() {
    let head = "format=1\nid='team.example'\nversion='1.0.0'\nhost='^1'\n";
    for row in [
        "[[require]]\nid='team.other'\nversion='*'\noptional=true",
        "[[provide]]\nid='team.case'\nkind='test'\nfile='case.json'",
        "[[provide]]\nid='team.log'\nkind='state'\nfile='log.json'\nscope='network'\nretention_days=1",
    ] {
        assert!(parse(&format!("{head}{row}")).is_err());
    }
}
