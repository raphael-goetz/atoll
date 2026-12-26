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
