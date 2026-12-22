// Own test program: a `harness = false` [[test]] target that also builds for WASM.
//! Run this identical golden test natively and as a WASM start function.
//! See `docs/development/fonts-and-hud.md` for the browser-target command.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use atoll_content::{
    ContentId, ContentSet, HudPaint, HudRegistry, HudSurface, SPACE_FONT, bitmap_advance,
    rich_text::{Value, Values},
    space_advances,
};
use serde_json::json;

fn render_matrix() -> String {
    let font: ContentId = "cnt_00000000000000000000000001".parse().unwrap();
    let hud: ContentId = "cnt_00000000000000000000000002".parse().unwrap();
    let full = json!({"font":font,"glyph":"full"});
    let empty = json!({"font":font,"glyph":"empty"});
    let hash = "a".repeat(64);
    let source = json!({"path":"ui:meter.png","hash":hash});
    let image = json!({"kind":"bitmap","source":source,"height":8,"ascent":7,"advance":99});
    let mut matrix = Vec::new();
    let offsets = space_advances();
    for surface in [
        HudSurface::ActionBar,
        HudSurface::BossBar,
        HudSurface::Title,
        HudSurface::Subtitle,
        HudSurface::Sidebar,
        HudSurface::Notice,
    ] {
        let duration = (surface == HudSurface::Notice).then_some(60);
        let data = json!({
            "surface":surface, "width":180, "duration_ticks":duration,
            "layers":[{"glyph":full,"x":4,"y":-2}],
            "elements":[
                {"anchor":"center","parts":[
                    {"kind":"text","packaged":"<color:gold>Go</color> <name>",
                     "translations":{"he":"<color:gold>שלום</color> <name>"}},
                    {"kind":"space","advance":-3},
                    {"kind":"icon","glyph":full,"y":2}
                ]},
                {"anchor":"right","x":-4,"parts":[
                    {"kind":"bar","filled":full,"empty":empty,"segments":3,"value":"score","maximum":"total"},
                    {"kind":"space","advance":2},
                    {"kind":"number","value":"score"}
                ]},
                {"anchor":"left","x":2,"parts":[{"kind":"text","packaged":"<bold>界</bold>"}]}
            ]
        });
        // The narrow cell uses a second source with a different right edge.
        let mut blank = image.clone();
        blank["source"]["path"] = json!("ui:empty.png");
        blank["source"]["hash"] = json!("b".repeat(64));
        let content: ContentSet = serde_json::from_value(json!({
            "assets":{"ui:meter.png":hash, "ui:empty.png":"b".repeat(64)},
            "entries":[
                {"id":hud,"key":"ui:status","schema_version":1,
                 "definition":{"kind":"hud","data":data}},
                {"id":font,"key":"ui:cells","schema_version":1,
                 "definition":{"kind":"font","data":{"glyphs":{"full":image,"empty":blank}}}}
            ]
        }))
        .unwrap();
        let registry = HudRegistry::compile(
            &content,
            &BTreeMap::from([(
                font,
                BTreeMap::from([("empty".into(), '\u{e000}'), ("full".into(), '\u{e001}')]),
            )]),
            &BTreeMap::from([(
                font,
                BTreeMap::from([
                    ("empty".into(), bitmap_advance(2, 8, 8).unwrap()),
                    ("full".into(), bitmap_advance(4, 8, 8).unwrap()),
                ]),
            )]),
        )
        .unwrap();
        let editor = HudRegistry::for_preview(
            registry.hud(hud).unwrap().clone(),
            registry.fonts().cloned(),
        )
        .unwrap();
        for (locale, name, label) in [("en_us", "海", "Go"), ("he_il", "ים", "שלום")] {
            let values = Values::from([
                ("name".into(), Value::Text(name.into())),
                ("score".into(), Value::Int(7)),
                ("total".into(), Value::Int(9)),
            ]);
            let row = registry.preview(hud, locale, &values).unwrap();
            assert_eq!(editor.preview(hud, locale, &values).unwrap(), row);
            assert_eq!(row.surface, surface);
            assert_eq!(row.duration_ticks, duration);
            let extra = row.component["extra"].as_array().unwrap();
            assert_eq!(extra.len(), row.runs.len());
            assert_eq!(
                extra[1]["font"],
                "atoll:shift/cnt_00000000000000000000000001/-2"
            );
            assert_eq!(
                extra[3],
                json!({"text":"","extra":[
                    {"text":label,"color":"gold"},{"text":" "},{"text":name}
                ]})
            );
            assert_eq!(row.runs[1].x, 4.0);
            assert_eq!(row.runs[1].advance, 5.0);
            assert_eq!(row.runs[4].advance, -3.0);
            assert_eq!(row.runs[5].x, row.runs[3].x + row.runs[3].advance - 3.0);
            assert_eq!(row.runs[7].x, 153.0);
            assert_eq!(extra[7]["text"], "\u{e001}");
            assert_eq!(extra[8]["text"], "\u{e001}");
            assert_eq!(extra[9]["text"], "\u{e000}");
            let mut cursor = 0.0;
            for (child, run) in extra.iter().zip(&row.runs) {
                assert_eq!(cursor, run.x);
                if child["font"] == SPACE_FONT {
                    let actual: f32 = child["text"]
                        .as_str()
                        .unwrap()
                        .chars()
                        .map(|ch| offsets[&ch])
                        .sum();
                    assert_eq!(actual, run.advance);
                    assert_eq!(run.paint, HudPaint::Space);
                }
                cursor += run.advance;
            }
            assert_eq!(cursor, 180.0);
            assert!(row.runs.iter().any(|r| r.x == 2.0 && r.advance == 9.5));
            matrix.push(row);
        }
        for (score, total, cell) in [
            (0, 9, Some('\u{e000}')),
            (9, 9, Some('\u{e001}')),
            (-1, 9, None),
            (1, 0, None),
            (10, 9, None),
        ] {
            let values = Values::from([
                ("name".into(), Value::Text("x".into())),
                ("score".into(), Value::Int(score)),
                ("total".into(), Value::Int(total)),
            ]);
            let result = registry.preview(hud, "en", &values);
            if let Some(ch) = cell {
                let preview = result.unwrap();
                let cells: Vec<_> = preview.component["extra"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|child| child["font"] == "ui:cells")
                    .map(|child| child["text"].clone())
                    .collect();
                assert_eq!(cells, vec![json!(ch); 3]);
            } else {
                assert_eq!(result, Err(atoll_content::HudError::Ratio));
            }
        }
    }
    let mut canonical = serde_json::to_value(matrix).unwrap();
    canonical.sort_all_objects();
    blake3::hash(&serde_json::to_vec(&canonical).unwrap())
        .to_hex()
        .to_string()
}

fn main() {
    check_digest();
}

/// The generated bindings call this on module initialization.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn check_digest() {
    assert_eq!(
        render_matrix(),
        "9b359ed94db654afc25eb7f9d951dbb60d6b0ccf9a9da516627f5c0339f47d78"
    );
}
