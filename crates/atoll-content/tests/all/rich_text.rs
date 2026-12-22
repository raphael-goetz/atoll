//! Golden examples shared by the authoring and delivery paths.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use atoll_content::rich_text::{
    Decoration, Kind, MAX_CHARACTERS, MAX_SOURCE_BYTES, Part, Rendered, Style, Template, Value,
    Values, valid_placeholder,
};
use serde_json::json;

fn render(s: &str) -> Rendered {
    Template::parse(s).unwrap().render(&Values::new()).unwrap()
}

#[test]
fn tree_preserves_byte_offsets_and_nested_styles_without_bleeding() {
    let source = "お<bold>A<italic>B</italic>C</bold>!";
    let template = Template::parse(source).unwrap();
    let node = &template.nodes()[1];
    assert_eq!(node.offset, 3);
    let Part::Span(Style::Decoration(Decoration::Bold), children) = &node.part else {
        panic!("expected bold span");
    };
    assert_eq!(children[1].offset, 10);
    let result = template.render(&Values::new()).unwrap();
    assert_eq!(
        result.component,
        json!({"text":"","extra":[
            {"text":"お"},
            {"text":"","bold":true,"extra":[{"text":"A"},{"text":"B","italic":true},{"text":"C"}]},
            {"text":"!"}
        ]})
    );
    assert_eq!(result.plain, "おABC!");
    assert_eq!(result.legacy(), "お§lA§r§l§oB§r§lC§r!");
    assert_eq!(render("iiii\n<bold>WW</bold>").pixels, 14);
}

#[test]
fn gradient_measures_substitutions_before_interpolating_across_decorations() {
    let template =
        Template::parse("<gradient:#FF0000:#0000ff>A<bold><player></bold>Z</gradient>").unwrap();
    let values = Values::from([("player".into(), Value::Text("🌊".into()))]);
    let result = template.render(&values).unwrap();
    assert_eq!(
        result.component,
        json!({"text":"","extra":[
            {"text":"","extra":[{"text":"A","color":"#ff0000"}]},
            {"text":"","bold":true,"extra":[{"text":"🌊","color":"#800080"}]},
            {"text":"","extra":[{"text":"Z","color":"#0000ff"}]}
        ]})
    );
    assert_eq!(result, template.render(&values).unwrap());
    assert_eq!(
        render("<gradient:gold:blue>X</gradient>").component,
        json!({"text":"","extra":[{"text":"X","color":"#ffaa00"}]})
    );
    assert_eq!(
        render("<gradient:gold:blue></gradient>").component,
        json!({"text":""})
    );
}

#[test]
fn escapes_and_binding_values_are_data_even_inside_interactive_text() {
    let source = r"\<a\>\\<click:support><hover:Type \<here\>><player></hover></click>";
    let template = Template::parse(source).unwrap();
    let literal = "<click:help>\"x\"</click>";
    let values = Values::from([("player".into(), Value::Text(literal.into()))]);
    let result = template.render(&values).unwrap();
    assert_eq!(
        result.component,
        json!({"text":"","extra":[
            {"text":"<a>\\"},
            {"text":literal,
             "click_event":{"action":"suggest_command","command":"/support "},
             "hover_event":{"action":"show_text","value":{"text":"Type <here>"}}}
        ]})
    );
    assert_eq!(result.legacy(), format!("<a>\\{literal}"));
    assert_eq!(
        render("<click:help>?</click>").component,
        json!({"text":"?","click_event":{"action":"suggest_command","command":"/help"}})
    );
}

#[test]
fn font_color_client_tokens_and_legacy_palette() {
    let result = render(concat!(
        "<font:minecraft:uniform><color:gold><translate:gui.done></color></font>",
        "<color:#55FF55><underlined><keybind:key.jump></underlined></color>",
        "<strikethrough><obfuscated>XX</obfuscated></strikethrough>!"
    ));
    assert_eq!(
        result.component,
        json!({"text":"","extra":[
            {"translate":"gui.done","font":"minecraft:uniform","color":"gold"},
            {"keybind":"key.jump","color":"#55ff55","underlined":true},
            {"text":"XX","strikethrough":true,"obfuscated":true},
            {"text":"!"}
        ]})
    );
    assert_eq!(result.plain, "gui.donekey.jumpXX!");
    assert_eq!(result.legacy(), "§6gui.done§a§nkey.jump§r§k§mXX§r!");
}

#[test]
fn declaration_and_runtime_type_errors_point_to_each_use() {
    let template = Template::parse("é<count:int><bold><flag:bool></bold><count:int>").unwrap();
    assert_eq!(
        template.placeholders().collect::<Vec<_>>(),
        [
            ("count", Kind::Int),
            ("flag", Kind::Bool),
            ("count", Kind::Int)
        ]
    );
    let mut signature = BTreeMap::from([("count".into(), Kind::Text)]);
    assert_eq!(template.validate(&signature).unwrap_err().offset, 2);
    signature.insert("count".into(), Kind::Int);
    assert_eq!(template.validate(&signature).unwrap_err().offset, 19);
    signature.insert("flag".into(), Kind::Bool);
    template.validate(&signature).unwrap();
    let mut values = Values::from([("count".into(), Value::Int(-9))]);
    assert_eq!(template.render(&values).unwrap_err().offset, 19);
    values.insert("flag".into(), Value::Text("true".into()));
    assert_eq!(template.render(&values).unwrap_err().offset, 19);
    values.insert("flag".into(), Value::Bool(true));
    assert_eq!(template.render(&values).unwrap().plain, "é-9true-9");
    for name in ["", "4th", "bold", "font", "click", "bad name", "bad:tag"] {
        assert!(!valid_placeholder(name));
    }
}

#[test]
fn malformed_tags_unsafe_clicks_and_bad_escapes_have_source_diagnostics() {
    for (source, offset) in [
        ("<color:#ff11>oops</color>", 0),
        ("<color:#zzzzzz>x</color>", 0),
        ("<gradient:gold:black><color:red>x</color></gradient>", 21),
        ("<gradient:gold:black><translate:gui.done></gradient>", 21),
        ("<font:bad:../escape>no</font>", 0),
        ("<hover:>no</hover>", 0),
        ("<hover:<bold>oops</bold>>no</hover>", 7),
        ("<click:open_url>no</click>", 0),
        ("<click:run_command:/say>no</click>", 0),
        ("<click:help:extra>no</click>", 0),
        ("<click:support\nextra>no</click>", 0),
        ("<keybind:jump>", 0),
        ("<translate:foo..bar>", 0),
        ("<count:number>", 0),
        ("é<bold>X</italic>", 9),
        ("é<bold>missing close", 2),
        ("e<bold", 1),
        ("a</bold>", 1),
        ("\\q", 0),
        ("x\\", 1),
        ("x\u{0}", 1),
        ("a§k", 1),
    ] {
        let diagnostic = Template::parse(source).unwrap_err();
        assert_eq!(diagnostic.offset, offset, "{source:?}");
        assert!(!diagnostic.message.is_empty());
    }
}

#[test]
fn each_resource_budget_is_enforced_before_amplification() {
    assert!(Template::parse(&"x".repeat(MAX_SOURCE_BYTES + 1)).is_err());
    assert!(Template::parse(&"<bold>".repeat(17)).is_err());
    assert!(Template::parse(&"<a>".repeat(513)).is_err());
    let tip = format!("<hover:{}>x</hover>", "x".repeat(257));
    assert!(Template::parse(&tip).is_err());
    let template = Template::parse("<gradient:black:white><line></gradient>").unwrap();
    for invalid in [
        "x".repeat(MAX_CHARACTERS + 1),
        "§r".to_owned(),
        "\r".to_owned(),
    ] {
        let data = Values::from([("line".into(), Value::Text(invalid))]);
        assert_eq!(template.render(&data).unwrap_err().offset, 22);
    }
}
