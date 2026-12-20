use super::*;
use crate::{Badge, Card, EmptyKind, EmptyState, Rarity, Skeleton, Status, StatusPill};
use dioxus::ssr::render_element;

#[cfg(feature = "gallery")]
#[test]
fn gallery_includes_both_notice_forms_and_all_progress_modes() {
    let html = render_element(rsx! { DisplayGallery {} });
    for form in ["alert", "banner"] {
        for tone in ["info", "success", "warning", "danger"] {
            let cue = format!("ui-notice ui-{form}\" data-tone=\"{tone}\"");
            assert!(html.contains(&cue), "missing {cue}");
        }
    }
    for variant in ["bar", "pixel"] {
        let cue = format!("ui-progress\" data-variant=\"{variant}\"");
        let mut tracks = html
            .split(&cue)
            .skip(1)
            .filter_map(|s| s.split_once("role=\"progressbar\""))
            .filter_map(|(_, rest)| rest.split_once('>').map(|(attrs, _)| attrs));
        assert!(tracks.clone().any(|attrs| attrs.contains("aria-valuenow")));
        assert!(tracks.any(|attrs| !attrs.contains("aria-valuenow")));
    }
}

#[test]
fn tags_have_stable_color_and_size_classes() {
    let default = render_element(rsx! { Tag { label: "Draft" } });
    assert!(default.contains("ui-tag ui-tag-neutral ui-tag-md"));
    for (tone, color) in [
        (TagTone::Neutral, "neutral"),
        (TagTone::Red, "red"),
        (TagTone::Blue, "blue"),
        (TagTone::Yellow, "yellow"),
        (TagTone::Green, "green"),
        (TagTone::Pink, "pink"),
        (TagTone::Amber, "amber"),
    ] {
        for (size, suffix) in [(TagSize::Small, "sm"), (TagSize::Medium, "md")] {
            let html = render_element(rsx! { Tag { label: "Maps", tone, size } });
            assert!(html.contains(&format!("ui-tag ui-tag-{color} ui-tag-{suffix}")));
            assert!(html.contains(">Maps</span>"));
        }
        assert!(CSS.contains(&format!("var(--tag-{color})")));
        assert!(CSS.contains(&format!("var(--on-tag-{color})")));
    }
}

#[test]
fn every_family_uses_the_matching_ink_on_a_saturated_fill() {
    // xtask measures both palettes. Check that the component rules actually
    // apply those pairs together, including highlights and terminal labels.
    let css: String = crate::stylesheet().split_whitespace().collect();
    let mut tones = std::collections::BTreeSet::new();
    for rule in css.split('}') {
        let Some((_, value)) = rule.split_once("background:var(--tag-") else {
            continue;
        };
        let tone = value.split([',', ')']).next().unwrap();
        let ink = format!("color:var(--on-tag-{tone}");
        assert!(rule.contains(&ink), "missing {ink} in {rule}");
        tones.insert(tone);
    }
    assert_eq!(
        tones,
        std::collections::BTreeSet::from([
            "neutral", "red", "blue", "yellow", "green", "pink", "amber"
        ])
    );
}

#[test]
fn card_link_does_not_wrap_the_header_or_footer_actions() {
    let html = render_element(rsx! {
        Card {
            title: "Reef", href: "#reef", last_updated: "08:00 UTC", compact: true,
            media: rsx! { img { src: "/reef.png", alt: "West coast" } },
            tag: rsx! { Tag { label: "Lobby", tone: TagTone::Blue } },
            action: rsx! { button { r#type: "button", "Pin" } },
            footer: rsx! { a { href: "#revisions", "Compare" } },
            "Revision 7"
        }
    });
    let mut remaining = html.as_str();
    for part in [
        "data-compact=\"true\"",
        "ui-card-media",
        "alt=\"West coast\"",
        "ui-card-head",
        "ui-card-tag",
        ">Lobby</span>",
        "<h3",
        "href=\"#reef\">Reef</a></h3>",
        "Stale",
        "Last updated 08:00 UTC",
        ">Pin</button>",
        "Revision 7",
        "<footer>",
        "href=\"#revisions\">Compare</a>",
    ] {
        remaining = remaining
            .split_once(part)
            .unwrap_or_else(|| panic!("missing {part} in {html}"))
            .1;
    }
}

#[test]
fn badges_and_status_keep_text_and_decorative_marks_without_nested_live_regions() {
    let html = render_element(rsx! {
        Badge { label: "Epic", rarity: Rarity::Epic }
        StatusPill { status: Status::Failed, label: "Build failed" }
        StatusPill { status: Status::Unknown }
    });
    assert!(html.contains("data-rarity=\"epic\""));
    assert!(html.contains("data-tone=\"danger\""));
    assert!(html.contains("data-tone=\"neutral\""));
    assert_eq!(html.matches("aria-hidden=\"true\"").count(), 3);
    for label in ["Epic", "Build failed", "Unknown"] {
        assert!(html.contains(&format!("</svg>{label}</span>")));
    }
    assert!(!html.contains("role="));
    assert!(!html.contains("aria-live"));
}

#[test]
fn empty_illustration_and_busy_placeholders_stay_decorative() {
    let html = render_element(rsx! {
        EmptyState { kind: EmptyKind::FirstUse, title: "No worlds", guidance: "Import a map.",
            illustration: true, action: rsx! { a { href: "#import", "Import" } } }
        Skeleton {}
    });
    assert!(html.contains("class=\"ui-empty-island\" aria-hidden=\"true\""));
    assert!(html.contains("<rect"));
    assert!(html.contains(">No worlds</h4>"));
    assert!(html.contains("<p>Import a map.</p>"));
    assert!(html.contains("href=\"#import\">Import</a>"));
    assert!(html.contains("class=\"ui-skeleton\" aria-hidden=\"true\""));
    let css = crate::data::CSS;
    assert!(css.contains("@keyframes ui-skeleton-shimmer"));
    assert!(
        css.split_once("@media (prefers-reduced-motion: reduce)")
            .is_some_and(|(_, rules)| rules.contains(".ui-skeleton::after {animation:none"))
    );
}

#[test]
fn metadata_uses_native_keycaps_separators_and_description_pairs() {
    let html = render_element(rsx! {
        Kbd { label: "Ctrl" }
        Divider {}
        Divider { decorative: true, vertical: true }
        KeyValue { items: vec![
            ("Region".into(), "Cove".into()), ("Slots".into(), "6 of 20".into())
        ] }
    });
    assert!(html.contains("<kbd class=\"ui-kbd\">Ctrl</kbd>"));
    assert!(html.contains("<hr class=\"ui-divider\" aria-orientation=\"horizontal\""));
    assert!(html.contains("aria-orientation=\"vertical\" aria-hidden=\"true\""));
    assert!(html.contains("<dl class=\"ui-key-value\">"));
    assert!(html.contains("<dt>Region</dt><dd>Cove</dd>"));
    assert!(html.contains("<dt>Slots</dt><dd>6 of 20</dd>"));
}
