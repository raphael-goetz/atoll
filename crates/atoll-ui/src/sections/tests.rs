use super::*;
use crate::Glyph;

#[test]
fn the_host_owns_main_and_the_page_has_one_title_and_a_named_footer_nav() {
    let html = dioxus::ssr::render_element(rsx! {
        main {
            Hero { id: "welcome", media: HeroMedia::Image("bay.svg".into()),
                title: "Build together", lead: "Start at the pier.",
                primary: SectionLink::new("Visit", "#tour"), secondary: SectionLink::new("Listen", "#notes") }
            Section { id: "tour", labelled_by: "tour-heading", band: true,
                SectionHeader { id: "tour-heading", eyebrow: "Setup", title: "Tour", centered: true, tone: SectionTone::Yellow }
                FeatureGrid {
                    Feature { icon: Glyph::Map, title: "Map", copy: "Find the dock." }
                }
            }
            CtaBand { id: "notes", title: "Field notes", lead: "See the next island.",
                image: "sea.svg", action: SectionLink::new("Read", "#tour") }
        }
        Footer { brand: rsx! { "Island log" }, legal: "Project notices",
            columns: vec![FooterColumn { heading: "Guides".into(), links: vec![SectionLink::new("Tour", "#tour")] }] }
    });
    let headings: Vec<_> = html
        .split('<')
        .filter_map(|tag| {
            let rank = tag.strip_prefix('h')?.chars().next()?;
            rank.is_ascii_digit().then_some(rank)
        })
        .collect();
    assert_eq!(headings, ['1', '2', '3', '2', '2']);
    assert_eq!(html.matches("<main").count(), 1);
    assert!(html.contains("</main><footer"));
    assert!(html.contains("<nav aria-label=\"Guides\""));
    for id in ["welcome-title", "tour-heading", "notes-title"] {
        assert!(html.contains(&format!("aria-labelledby=\"{id}\"")));
        assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1);
    }
    assert!(html.contains("class=\"ui-section-container\""));
    assert!(html.contains("data-band=\"true\""));
    assert!(html.contains("data-centered=\"true\""));
    assert!(html.contains("class=\"ui-tag ui-tag-yellow ui-tag-md\">Setup</span>"));
    assert_eq!(html.matches("<a class=\"ui-btn\"").count(), 3);
    assert_eq!(html.matches("data-variant=\"primary\"").count(), 2);
    assert_eq!(html.matches("data-variant=\"secondary\"").count(), 1);
    assert!(html.contains("class=\"ui-media-band ui-hero\" data-theme=\"dark\""));
    assert!(html.contains("class=\"ui-media-band ui-cta-band\" data-theme=\"dark\""));
    // Both bands, the section, its header, the grid and the footer opt in.
    assert_eq!(html.matches("data-reveal=\"ready\"").count(), 6);
    assert!(!html.contains("data-reveal=\"waiting\""));
    assert_eq!(html.matches("alt=\"\"").count(), 2);
    assert!(!html.contains("<video"));
}

#[test]
fn narrow_media_bands_stack_every_action_at_the_same_width() {
    let html = dioxus::ssr::render_element(rsx! {
        Hero { id: "bay", media: HeroMedia::Image("bay.svg".into()),
            title: "North bay", lead: "Find the light.",
            primary: SectionLink::new("Visit the island", "#visit"),
            secondary: SectionLink::new("Map", "#map") }
        CtaBand { id: "visit", title: "Start here", lead: "Plan the crossing.",
            image: "sea.svg", action: SectionLink::new("Read", "#map") }
    });
    let actions: Vec<_> = html
        .split("class=\"ui-band-actions\"")
        .skip(1)
        .map(|band| band.split_once("</div>").unwrap().0)
        .collect();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].matches("<a class=\"ui-btn\"").count(), 2);
    assert!(actions[0].find("primary").unwrap() < actions[0].find("secondary").unwrap());
    assert_eq!(actions[1].matches("<a class=\"ui-btn\"").count(), 1);
    let narrow = hero::CSS
        .split_once("@container ui-section (width < 32rem)")
        .unwrap()
        .1;
    assert!(narrow.contains(".ui-band-actions { flex-direction:column; align-items:stretch }"));
    assert!(narrow.contains(".ui-band-actions > .ui-btn { inline-size:100% }"));
}

#[test]
fn sections_can_skip_their_entrance_without_losing_layout_or_controls() {
    let html = dioxus::ssr::render_element(rsx! {
        Hero { id: "bay", media: HeroMedia::Image("bay.svg".into()),
            title: "North bay", lead: "Find the light.", reveal: false }
        FeatureRow { image: "pier.svg", alt: "The pier", title: "Pier", copy: "Walk east.", reveal: false }
        FeatureGrid { reveal: false, span { "Islands" } }
        BentoGrid { reveal: false, BentoCard { title: "Map", copy: "Open the map." } }
        StatsBand { label: "Fleet", reveal: false,
            stats: vec![SectionStat { label: "Ships".into(), value: "12".into() }] }
        Marquee { id: "sails", label: "Sails", reveal: false, span { "Blue" } }
        LogoWall { label: "Clubs", reveal: false, span { "Reef" } }
        CtaBand { id: "join", title: "Visit", lead: "Sail over.", image: "sea.svg",
            action: SectionLink::new("Visit", "#bay"), reveal: false }
        Footer { brand: rsx! { "Island log" }, legal: "Project notices", columns: vec![], reveal: false }
    });
    // The bands and feature row each own the entrance for their nested header.
    assert_eq!(html.matches("data-reveal=\"off\"").count(), 12);
    assert!(!html.contains("data-reveal=\"ready\""));
    for cue in [
        "North bay",
        "ui-feature-halves",
        "ui-feature-grid",
        "ui-bento-grid",
        "<dt>Ships</dt>",
        "Pause motion",
        "ui-logo-wall",
        "href=\"#bay\"",
        "Project notices",
    ] {
        assert!(html.contains(cue), "missing {cue}");
    }
}

#[test]
fn a_decorative_loop_has_a_real_poster_and_a_still_image_control() {
    let html = dioxus::ssr::render_element(rsx! {
        Hero { id: "intro", title: "Atoll", lead: "A new island",
            media: HeroMedia::Video { poster: "moon.svg".into(), src: Some("sky.webm".into()) } }
    });
    let video = html
        .split_once("<video ")
        .unwrap()
        .1
        .split_once('>')
        .unwrap()
        .0;
    for attr in [
        "aria-hidden=\"true\"",
        "tabindex=\"-1\"",
        "muted",
        "playsinline",
        "autoplay",
        "poster=\"moon.svg\"",
    ] {
        assert!(video.contains(attr), "missing {attr} in {video}");
    }
    assert!(html.contains("src=\"moon.svg\""));
    assert!(html.contains("type=\"checkbox\""));
    assert!(html.contains("Show still image"));
    assert!(html.contains("src=\"sky.webm\""));
    assert!(html.contains("media=\"(prefers-reduced-motion: no-preference)\""));
    assert!(!html.contains("ui-band-actions"));
    let reduced = hero::CSS
        .split_once("@media (prefers-reduced-motion:reduce)")
        .unwrap()
        .1;
    assert!(reduced.contains(".ui-hero-video,.ui-hero-still { display:none }"));
    assert!(hero::CSS.contains(".ui-hero-still:has(:checked) ~ .ui-hero-video"));
    assert!(hero::CSS.contains("grid-row:3; place-self:end"));
}

#[test]
fn section_and_header_reveal_independently_and_preserve_the_heading_target() {
    for (section, header) in [(true, false), (false, true), (false, false)] {
        let html = dioxus::ssr::render_element(rsx! {
            Section { labelled_by: "route-title", reveal: section,
                SectionHeader { id: "route-title", title: "Take the ferry", reveal: header }
            }
        });
        let phases: Vec<_> = html
            .split("data-reveal=\"")
            .skip(1)
            .map(|part| part.split_once('"').unwrap().0)
            .collect();
        assert_eq!(
            phases,
            [section, header].map(|enabled| if enabled { "ready" } else { "off" })
        );
        assert!(html.contains("aria-labelledby=\"route-title\""));
        assert!(html.contains("<h2 id=\"route-title\""));
        assert!(html.contains("Take the ferry"));
    }
    let sheet = crate::stylesheet();
    assert!(!sheet.contains("ui-section-in"));
    assert!(sheet.contains(".ui-reveal[data-reveal=waiting] { opacity:1 }"));
}

#[test]
fn section_eyebrows_match_the_public_tag_for_every_tone() {
    for tone in [
        SectionTone::Neutral,
        SectionTone::Red,
        SectionTone::Blue,
        SectionTone::Yellow,
        SectionTone::Green,
        SectionTone::Pink,
        SectionTone::Amber,
    ] {
        let tag = dioxus::ssr::render_element(rsx! { Tag { label: "Guides", tone } });
        let header = dioxus::ssr::render_element(rsx! {
            SectionHeader { eyebrow: "Guides", title: "Setup", tone }
        });
        assert_eq!(header.matches(&tag).count(), 1);
    }
    let plain = dioxus::ssr::render_element(rsx! { SectionHeader { title: "Setup" } });
    assert!(!plain.contains("ui-tag"));
}

#[test]
fn media_bands_keep_the_dark_theme_text_legible_on_the_brightest_frame() {
    let luminance =
        |hex: &str| crate::theme::luminance(u32::from_str_radix(&hex[..6], 16).unwrap(), 0);
    let sheet = crate::stylesheet();
    let dark = sheet.split_once("[data-theme=\"dark\"] {").unwrap().1;
    let text = dark.split_once("--text: #").unwrap().1;
    let focus = dark.split_once("--accent: #").unwrap().1;
    // White at 36% brightness rounds up to #5c5c5c even where the gradient is clear.
    assert!(hero::CSS.contains("filter:brightness(.36)"));
    assert!(hero::CSS.contains(".ui-media-band .ui-section-lead { color:var(--text) }"));
    assert!((luminance(text) + 0.05) / (luminance("5c5c5c") + 0.05) >= 4.5);
    assert!((luminance(focus) + 0.05) / (luminance("5c5c5c") + 0.05) >= 3.0);
}

#[test]
fn rows_stack_image_first_and_bento_preserves_the_document_order() {
    let html = dioxus::ssr::render_element(rsx! {
        FeatureRow { image: "pier.svg", alt: "The pier", title: "North", copy: "Head north." }
        FeatureRow { image: "bay.svg", alt: "The bay", title: "South", copy: "Head south.",
            media_first: true, eyebrow: "Route", tone: SectionTone::Blue,
            action: SectionLink::new("Sail", "#bay") }
        BentoGrid {
            BentoCard { title: "One", copy: "Wider", wide: true, icon: Glyph::Box,
                media: rsx! { img { src: "boat.svg", alt: "Blue sail" } } }
            BentoCard { title: "Two", copy: "Narrower", action: SectionLink::new("Return", "#pier") }
        }
    });
    assert_eq!(html.matches("class=\"ui-feature-row\"").count(), 2);
    assert_eq!(html.matches("data-media-first=").count(), 1);
    assert!(html.contains("data-media-first=\"true\""));
    assert_eq!(html.matches("data-reveal=\"ready\"").count(), 3);
    assert_eq!(html.matches("ui-feature-halves").count(), 2);
    for row in html.split("ui-feature-halves").skip(1) {
        assert!(row.find("ui-feature-image").unwrap() < row.find("ui-feature-body").unwrap());
    }
    assert!(html.contains("alt=\"The pier\"") && html.contains("alt=\"Blue sail\""));
    assert!(html.contains("data-wide=\"true\"") && html.contains("data-wide=\"false\""));
    assert!(html.find(">One</h3>").unwrap() < html.find(">Two</h3>").unwrap());
    assert!(html.contains("href=\"#pier\""));
    let css = stylesheet();
    for cue in [
        "@container ui-feature (width >= 44rem)",
        ":nth-child(odd of .ui-feature-row)",
        ".ui-feature-row[data-media-first=false] .ui-feature-image { order:1 }",
        "repeat(auto-fit,minmax(min(100%,17rem),1fr))",
        "@container ui-bento (width < 46rem)",
        ".ui-bento-grid > .ui-bento-card { grid-column:1/-1 }",
        "@container ui-section (width < 32rem)",
        "var(--overlay-hero)",
        "var(--glow-footer)",
        "var(--canvas-band)",
        "var(--card-edge-hover)",
        "image-rendering:pixelated",
    ] {
        assert!(css.contains(cue), "missing {cue}");
    }
}

#[cfg(feature = "gallery")]
#[test]
fn gallery_keeps_every_destination_local_and_uses_original_inline_art() {
    let html = dioxus::ssr::render_element(rsx! { SectionsGallery {} });
    for link in html.split(" href=\"").skip(1) {
        let href = link.split_once('"').unwrap().0;
        let id = href.strip_prefix('#').unwrap();
        assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1, "{href}");
    }
    for source in html.split(" src=\"").skip(1) {
        assert!(source.starts_with("data:image/svg+xml,"));
    }
    for tone in ["neutral", "red", "blue", "yellow", "green", "pink", "amber"] {
        assert!(html.contains(&format!("ui-tag ui-tag-{tone} ui-tag-md")));
    }
    assert!(!html.contains("id=\"sections\""));
    assert!(!html.contains("<h1"));
    assert!(!html.contains("<main"));
    assert!(html.contains("<video") && !html.contains("<source "));
}
