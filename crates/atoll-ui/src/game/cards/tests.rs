use super::*;
use dioxus::ssr::render_element;

#[test]
fn server_entries_group_counts_and_keep_version_identifiers_literal() {
    let html = render_element(rsx! {
        ServerCard { name: "Reef", version: "2026.1", icon: rsx! { "R" }, motd: "Open",
            status: ServerStatus::Online { players: 1284, capacity: 10000, ping_ms: 1234 } }
    });
    for text in [
        "1,284 / 10,000 players",
        "1,234 ms",
        "Ping 1,234 milliseconds",
        "Version 2026.1",
    ] {
        assert!(html.contains(text), "{text}");
    }
}

#[test]
fn server_entries_name_each_ping_level_and_keep_motd_formatting() {
    for (ping_ms, bars) in [(0, 5), (50, 4), (100, 3), (200, 2), (400, 1)] {
        let html = render_element(rsx! {
            ServerCard {
                name: "Lagoon", version: "1.21.4", motd: "§bHigh tide", icon: rsx! { img { src: "/lagoon.png", alt: "" } },
                status: ServerStatus::Online { players: 8, capacity: 16, ping_ms },
            }
        });
        assert!(html.contains("ui-server-card"));
        assert!(html.contains("8 / 16 players"));
        assert!(html.contains("Version 1.21.4"));
        assert!(html.contains("ui-chat-text"));
        assert!(html.contains("var(--chat-aqua)"));
        assert!(html.contains("High tide"));
        assert!(html.contains(&format!(
            r#"role="img" aria-label="Ping {ping_ms} milliseconds, {bars} of 5 bars""#
        )));
        assert_eq!(html.matches("<rect ").count(), 5);
        assert_eq!(html.matches(r#"fill="currentColor""#).count(), bars);
    }
}

#[test]
fn no_fabricated_counts_or_latency_while_offline_or_checking() {
    for status in [ServerStatus::Offline, ServerStatus::Checking] {
        let html = render_element(rsx! {
            ServerCard { name: "Lagoon", version: "1.21.4", motd: "Harbor", icon: rsx! {}, status }
        });
        assert!(!html.contains("players"));
        assert!(!html.contains(" ms"));
        if status == ServerStatus::Offline {
            assert!(html.contains(r#"role="img" aria-label="Offline, ping unavailable""#));
            assert!(html.contains("Offline</span>"));
        } else {
            assert!(html.contains("Checking server"));
        }
    }
}

#[test]
fn player_portraits_clamp_size_layer_the_hat_and_keep_a_local_fallback() {
    let html = render_element(rsx! {
        PlayerHead { name: "Diver", size: 2, src: "/skins/diver.png" }
        PlayerHead { name: "Builder", size: 200, decorative: true }
        PlayerHead { name: "", src: "bad\");color:red;--unused:url(\"" }
    });
    assert!(html.contains(r#"aria-label="Diver""#));
    assert!(html.contains(r#"aria-label="Unknown player""#));
    assert!(!html.contains("Builder"));
    assert!(html.contains("--head-size:16px"));
    assert!(html.contains("--head-size:128px"));
    assert_eq!(html.matches("<svg").count(), 3);
    assert_eq!(html.matches("ui-player-skin").count(), 1);
    assert!(html.contains("/skins/diver.png"));
    assert!(!html.contains("--unused"));
    assert!(CSS.contains("background-size:800% 800%"));
    assert!(CSS.contains("background-position:calc(-5 * var(--head-size))"));
    assert!(CSS.contains("calc(-1 * var(--head-size)) calc(-1 * var(--head-size))"));
    assert!(CSS.contains("image-rendering:pixelated"));
}

#[test]
fn asset_cards_share_card_tags_and_expose_ordered_stats_and_media() {
    let html = render_element(rsx! {
        PackCard {
            name: "Reef", formats: "42–46", size: "1 MiB", layers: 1, status: PackStatus::Ready,
            icon: rsx! { img { alt: "", src: "/pack.png" } }, href: "#pack"
        }
        ModelCard {
            name: "Sand crab", media: rsx! { canvas { aria_label: "Rotating crab" } },
            tags: vec![("Creature".into(), TagTone::Pink)],
            stats: vec![("Bones".into(), "8".into())]
        }
    });
    for part in [
        "ui-pack-card",
        "ui-card-media",
        r##"href="#pack""##,
        "Formats 42–46",
        "1 MiB",
        "1 layer",
        "ui-tag-green",
        ">Ready</span>",
        "ui-model-card",
        "Rotating crab",
        "ui-tag-pink",
        "Creature",
        "Bones</dt><dd>8</dd>",
    ] {
        assert!(html.contains(part), "missing {part}");
    }
    assert!(!html.contains("1 layers"));
}

#[cfg(feature = "gallery")]
#[test]
fn gallery_is_self_contained_and_includes_static_interaction_examples() {
    let html = render_element(rsx! { CardsGallery {} });
    for part in [
        "ui-preview-hover",
        "ui-preview-focus",
        "ui-preview-press",
        "No geometry",
        "Building",
        "Failed",
    ] {
        assert!(html.contains(part), "missing {part}");
    }
    assert!(!html.contains("ui-player-skin"));
    assert!(!html.contains("<img"));
}
