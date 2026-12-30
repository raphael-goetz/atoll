//! Upload states and naming rules. Host tests live with the Kraken pages.

use atoll_ui::FileStatus;
use serde_json::json;

use super::*;

#[test]
fn only_the_host_answer_marks_a_file_uploaded() {
    let file = |phase: Phase| phase.entry().pop().map(|e| (e.size, e.status));
    let name = "lantern.bbmodel".to_owned();
    assert_eq!(Phase::Idle.entry(), Vec::new());
    for phase in [
        Phase::Chosen {
            name: name.clone(),
            size: 900,
        },
        Phase::Sending {
            name: name.clone(),
            size: 900,
            percent: 40,
        },
        Phase::Confirming {
            name: name.clone(),
            size: 900,
        },
        Phase::Failed {
            name: name.clone(),
            size: 900,
            message: "Rejected".into(),
        },
    ] {
        let (size, status) = file(phase).unwrap();
        assert_eq!(size, 900);
        assert_ne!(status, FileStatus::Complete);
    }
    let done = Phase::Done {
        name,
        size: 900,
        result: json!({}),
    };
    assert_eq!(file(done), Some((900, FileStatus::Complete)));
    assert_eq!(
        suggest_path("custom", "models", "My Lantern.BBMODEL"),
        "custom:models/my_lantern.bbmodel"
    );
    assert_eq!(used_as("a.png", "item"), "item_texture");
    assert_eq!(used_as("a.bbmodel", ""), "blockbench");
    assert_eq!(kinds_for("/model").2, "models");
    assert_eq!(kinds_for("/textures/all").2, "textures");
}

#[test]
fn a_named_texture_or_glyph_uses_the_image_picker_regardless_of_its_name() {
    for path in ["/textures/model", "/glyphs/sound/source", "/textures/asset"] {
        assert_eq!(kinds_for(path).1, ".png");
    }
    assert_eq!(kinds_for("/shape/model").1, ".bbmodel,.json");
    assert_eq!(kinds_for("/sounds/0/asset").1, ".ogg");
    assert_eq!(kinds_for("/rig").0, &["blockbench"]);
    assert_eq!(kinds_for("/block_model").0, &["model", "texture"]);
}

#[tokio::test]
async fn unrelated_files_cannot_hide_a_model_beyond_the_first_page() {
    let rows = gather(&["model", "blockbench"], async |kind: Option<&str>| {
        let (kind, path, total) = match kind {
            None => ("texture", "demo:textures/apple.png", 3),
            Some("model") => ("model", "demo:models/torch.json", 1),
            Some("blockbench") => ("blockbench", "demo:models/lantern.bbmodel", 1),
            _ => panic!("unexpected filter"),
        };
        Ok(Files {
            items: vec![Asset {
                path: path.into(),
                kind: kind.into(),
                hash: "a".repeat(64),
            }],
            total,
        })
    })
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(file_name(&rows[0].path), "lantern.bbmodel");
    assert_eq!(file_name(&rows[1].path), "torch.json");
    assert_eq!(
        binding(&rows[0]),
        json!({
            "path": "demo:models/lantern.bbmodel",
            "hash": "a".repeat(64)
        })
    );
}

#[test]
fn stored_textures_and_left_out_files_are_listed_by_path() {
    let stored = dioxus::ssr::render_element(rsx! {
        EmbeddedTextures { entry: json!({"textures":[{"path":"demo:textures/lantern/wood.png"}]}) }
    });
    assert!(
        stored.contains("demo:textures/lantern/wood.png"),
        "{stored}"
    );
    let left_out = dioxus::ssr::render_element(rsx! {
        LeftOut { findings: json!([{"code":"skipped_workspace_data","path":"harbor/.atoll"},
            {"code":"skipped_system_file","path":"__MACOSX"},
            {"code":"skipped_empty_region","path":"region/r.1.0.mca"}]) }
    });
    assert!(left_out.contains("harbor/.atoll"), "{left_out}");
    assert!(left_out.contains("added by an operating system"));
    assert!(left_out.contains("it is missing in this copy"));
    // Nothing to report renders nothing.
    let empty = dioxus::ssr::render_element(rsx! { LeftOut { findings: json!([]) } });
    assert!(!empty.contains("Left out"), "{empty}");
}
