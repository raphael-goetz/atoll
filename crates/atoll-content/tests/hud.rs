//! Release-local validation, layout budgets and viewer identity.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use atoll_content::{
    ContentId, ContentSet, Hud, HudCommand, HudError, HudHandle, HudHandleId, HudPaint,
    HudRegistry, HudScopeId, HudView, SPACE_FONT, bitmap_advance,
    rich_text::{Value, Values},
    space_advances,
};
use serde_json::{Value as Json, json};

fn id() -> ContentId {
    "cnt_00000000000000000000000001".parse().unwrap()
}

fn hud(data: Json) -> HudRegistry {
    let set = serde_json::from_value(json!({"entries":[
        {"id":id(), "key":"ui:test", "schema_version":1, "definition":{"kind":"hud","data":data}}
    ]}))
    .unwrap();
    HudRegistry::compile(&set, &BTreeMap::new(), &BTreeMap::new()).unwrap()
}

#[test]
fn absolute_and_relative_offsets_replay_to_the_exact_client_cursor() {
    let spaces = space_advances();
    assert_eq!(spaces.len(), 30);
    let registry = hud(json!({"width":60,"elements":[
        {"x":-32768,"parts":[{"kind":"space","advance":32767}, {"kind":"text","packaged":"i"}]},
        {"anchor":"center","x":-7,"parts":[{"kind":"text","packaged":"<bold>界</bold>"}]},
        {"anchor":"right","x":4,"parts":[{"kind":"text","packaged":"W"}]},
        {"x":-8500,"parts":[{"kind":"space","advance":-12345}, {"kind":"text","packaged":"!"}]}
    ]}));
    let preview = registry.preview(id(), "en", &Values::new()).unwrap();
    let mut x = 0.0;
    let mut positions = Vec::new();
    for (run, part) in preview
        .runs
        .iter()
        .zip(preview.component["extra"].as_array().unwrap())
    {
        assert_eq!(x, run.x);
        if part["font"] == SPACE_FONT {
            let advance: f32 = part["text"]
                .as_str()
                .unwrap()
                .chars()
                .map(|ch| spaces[&ch])
                .sum();
            assert_eq!(run.advance, advance);
            x += advance;
        } else {
            positions.push(x);
            x += run.advance;
        }
    }
    assert_eq!(positions, [-1.0, 18.0, 58.0, -20845.0]);
    assert_eq!(x, 60.0);
}

#[test]
fn exact_locale_then_language_then_packaged_with_literal_free_text() {
    let registry = hud(json!({"elements":[{"parts":[{
        "kind":"text","packaged":"A <name>",
        "translations":{"de":"B <name>","de-AT":"C <name>"}
    }]}]}));
    let name = "אב <bold>界</bold>";
    let values = Values::from([("name".into(), Value::Text(name.into()))]);
    for (locale, label) in [("de_at", "C"), ("de_CH", "B"), ("ja", "A")] {
        let row = registry.preview(id(), locale, &values).unwrap();
        assert_eq!(
            row.component["extra"][0],
            json!({
                "text":"","extra":[{"text":format!("{label} ")},{"text":name}]
            })
        );
        assert_eq!(
            row.runs[0].paint,
            HudPaint::Text {
                plain: format!("{label} {name}")
            }
        );
    }
    for value in [
        Value::Bool(true),
        Value::Text("x\ny".into()),
        Value::Text("§k".into()),
    ] {
        assert_eq!(
            registry.preview(id(), "de", &Values::from([("name".into(), value)])),
            Err(HudError::Values)
        );
    }
    assert_eq!(
        registry.preview(id(), "broken locale", &values),
        Err(HudError::Locale)
    );
    assert_eq!(
        registry.preview(id(), "en", &Values::new()),
        Err(HudError::Values)
    );
}

#[test]
fn reject_invalid_drafts_before_localization_and_bound_combined_output() {
    for (data, path) in [
        (
            json!({"surface":"notice","elements":[{"parts":[{"kind":"number","value":1}]}]}),
            "/duration_ticks",
        ),
        (
            json!({"elements":[{"parts":[{"kind":"text","packaged":"<translate:gui.done>"}]}]}),
            "/elements/0/parts/0/packaged",
        ),
        (
            json!({"elements":[{"parts":[{"kind":"text","packaged":"<font:demo:icons>x</font>"}]}]}),
            "/elements/0/parts/0/packaged",
        ),
        (
            json!({"elements":[{"parts":[{"kind":"text","packaged":"<n:int>","translations":{"de":"<n>"}}]}]}),
            "/elements/0/parts/0/translations/de",
        ),
        (
            json!({"elements":[{"parts":[{"kind":"text","packaged":"<n>"},{"kind":"number","value":"n"}]}]}),
            "/elements/0/parts/1/value",
        ),
    ] {
        let draft: Hud = serde_json::from_value(data).unwrap();
        assert!(draft.analyze().1.iter().any(|d| d.path == path));
    }
    let registry = hud(json!({"elements":[{"parts":[
        {"kind":"text","packaged":"<s>"},{"kind":"text","packaged":"<s>"}
    ]}]}));
    let values = Values::from([("s".into(), Value::Text("x".repeat(3000)))]);
    assert_eq!(registry.preview(id(), "en", &values), Err(HudError::Limit));
    let gradient = hud(json!({"elements":[{"parts":[
        {"kind":"text","packaged":"<gradient:gold:blue><s></gradient>"}
    ]}]}));
    assert_eq!(gradient.preview(id(), "en", &values), Err(HudError::Limit));
}

#[test]
fn reject_retired_collisions_and_stale_measurements() {
    let content = ContentSet::default();
    let reservations = |ch| {
        BTreeMap::from([(
            id(),
            BTreeMap::from([("old".into(), '\u{e000}'), ("other".into(), ch)]),
        )])
    };
    for invalid in ['\u{e000}', 'A', '\u{f900}'] {
        assert_eq!(
            HudRegistry::compile(&content, &reservations(invalid), &BTreeMap::new()).unwrap_err(),
            HudError::Allocation
        );
    }
    let valid = reservations('\u{e001}');
    let registry = HudRegistry::compile(&content, &valid, &BTreeMap::new()).unwrap();
    assert!(registry.font(id()).is_none());
    let stale = BTreeMap::from([(id(), BTreeMap::from([("old".into(), 4)]))]);
    assert_eq!(
        HudRegistry::compile(&content, &valid, &stale).unwrap_err(),
        HudError::Metrics
    );
    assert_eq!(bitmap_advance(3, 2, 5), Ok(9));
    assert_eq!(bitmap_advance(0, 7, 3), Ok(1));
    assert_eq!(bitmap_advance(3, 0, 5), Err(HudError::Metrics));
}

#[test]
fn scope_viewer_and_handle_identity_are_independent_of_the_displayed_line() {
    let handle = HudHandle {
        scope: "hsc_00000000000000000000000001"
            .parse::<HudScopeId>()
            .unwrap(),
        id: "hud_00000000000000000000000001"
            .parse::<HudHandleId>()
            .unwrap(),
        viewer: "00000000-0000-0000-0000-000000000001".parse().unwrap(),
    };
    let other = HudHandle {
        viewer: "00000000-0000-0000-0000-000000000002".parse().unwrap(),
        ..handle
    };
    let view = HudView {
        release: "rel_00000000000000000000000001".parse().unwrap(),
        hud: id(),
        locale: "en".into(),
        values: Values::new(),
    };
    let mut localized = view.clone();
    localized.locale = "he".into();
    assert_ne!(other, handle);
    assert_ne!(
        handle,
        HudHandle {
            scope: "hsc_00000000000000000000000002".parse().unwrap(),
            ..handle
        }
    );
    for command in [
        HudCommand::Create { handle, view },
        HudCommand::Create {
            handle: other,
            view: localized.clone(),
        },
        HudCommand::Update {
            handle,
            view: localized,
        },
        HudCommand::Remove { handle },
    ] {
        let json = serde_json::to_value(&command).unwrap();
        assert_eq!(serde_json::from_value::<HudCommand>(json).unwrap(), command);
    }
}
