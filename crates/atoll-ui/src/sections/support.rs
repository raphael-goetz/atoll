//! People, figures, partner marks and page-level navigation.

use dioxus::prelude::*;

use super::{Container, SectionLevel, SectionLink, SectionTitle};
use crate::Reveal;

/// A member's name and role with a decorative pixel portrait and optional profile links.
#[component]
pub fn TeamCard(
    avatar: String,
    name: String,
    role: String,
    #[props(default = SectionLevel::H3)] level: SectionLevel,
    children: Option<Element>,
) -> Element {
    rsx! {
        article { class: "ui-team-card",
            img { src: avatar, alt: "", width: "80", height: "80", loading: "lazy" }
            SectionTitle { level, class: "ui-team-name", title: name }
            p { class: "ui-team-role", "{role}" }
            if let Some(links) = children {
                div { class: "ui-team-links", {links} }
            }
        }
    }
}

/// A single, already localized figure for a [`StatsBand`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionStat {
    /// Formatted number with its unit, if any.
    pub value: String,
    /// What this value measures.
    pub label: String,
}

/// A full-width strip of figures. Empty data produces no landmark.
#[component]
pub fn StatsBand(
    label: String,
    stats: Vec<SectionStat>,
    #[props(default = true)] reveal: bool,
) -> Element {
    rsx! {
        if !stats.is_empty() {
            section { class: "ui-stats-band", aria_label: label,
                Container {
                    Reveal { enabled: reveal,
                        dl {
                            for stat in stats {
                                div { key: "{stat.label}",
                                    dt { "{stat.label}" }
                                    dd { "{stat.value}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A wrapping group of marks. Supply a visible name or alt text for each child.
#[component]
pub fn LogoWall(
    label: String,
    #[props(default = true)] reveal: bool,
    children: Element,
) -> Element {
    rsx! {
        div { role: "group", aria_label: label,
            Reveal { class: "ui-logo-wall", enabled: reveal, stagger_ms: 50, {children} }
        }
    }
}

/// A named group of destinations in a [`Footer`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FooterColumn {
    /// Visible heading and accessible name of the navigation landmark.
    pub heading: String,
    /// Links in reading order. Empty groups are omitted.
    pub links: Vec<SectionLink>,
}

/// Full-width page footer. Mount after `main` to expose the contentinfo landmark.
#[component]
pub fn Footer(
    brand: Element,
    columns: Vec<FooterColumn>,
    legal: String,
    #[props(default = SectionLevel::H2)] level: SectionLevel,
    #[props(default = true)] reveal: bool,
) -> Element {
    let mut columns = columns;
    columns.retain(|column| !column.links.is_empty());
    rsx! {
        footer { class: "ui-footer",
            Container {
                Reveal { enabled: reveal, stagger_ms: 50,
                    div { class: "ui-footer-content",
                        div { class: "ui-footer-brand", {brand} }
                        if !columns.is_empty() {
                            div { class: "ui-footer-columns",
                                for column in columns {
                                    nav { key: "{column.heading}", aria_label: "{column.heading}",
                                        SectionTitle { level, class: "ui-footer-heading", title: column.heading.clone() }
                                        ul { role: "list",
                                            for link in column.links {
                                                li { key: "{link.href}",
                                                    a { href: link.href.clone(), "{link.label}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    p { class: "ui-footer-legal", "{legal}" }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-team-card {
  display:flex; flex-direction:column; align-items:center; gap:var(--space-2);
  text-align:center; padding:var(--space-6); color:var(--text); background:var(--card);
  border:var(--stroke-hairline) solid var(--card-edge);
}
.ui-team-card:is(:hover,:focus-within,.ui-preview-hover *,.ui-preview-focus *) { border-color:var(--card-edge-hover) }
@media (prefers-reduced-motion:no-preference) {
  .ui-team-card { transition:border-color var(--motion-base) var(--ease-standard) }
}
.ui-team-card > img {
  inline-size:clamp(4rem,8vw,5rem); max-inline-size:100%; block-size:auto; aspect-ratio:1;
  object-fit:cover; image-rendering:pixelated; margin-block-end:var(--space-3);
}
.ui-team-name,.ui-footer-heading { margin:0; font:var(--type-subhead); letter-spacing:var(--tracking-subhead) }
.ui-team-role { color:var(--muted); font:var(--type-caption); letter-spacing:var(--tracking-caption); text-transform:uppercase }
.ui-team-links { display:flex; flex-wrap:wrap; justify-content:center; gap:var(--space-3); margin-block-start:auto; padding-block-start:var(--space-2) }
.ui-team-card > *,.ui-team-links > * { max-inline-size:100% }

.ui-stats-band { padding-block:var(--space-12); background:var(--canvas-band); color:var(--text) }
.ui-stats-band dl {
  display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,9rem),1fr));
  gap:var(--space-8) var(--space-4); text-align:center;
}
.ui-stats-band dl > div { display:grid; align-content:start; gap:var(--space-2) }
.ui-stats-band dt { color:var(--muted); font:var(--type-body); letter-spacing:var(--tracking-body) }
.ui-stats-band dd { grid-row:1; font:var(--type-metric); font-size:clamp(2.5rem,5vw,3.75rem);
  letter-spacing:var(--tracking-metric); font-variant-numeric:tabular-nums }

.ui-logo-wall { display:flex; flex-wrap:wrap; gap:var(--space-6) var(--space-10); align-items:center; justify-content:center }
.ui-logo-wall > * {
  display:inline-flex; align-items:center; justify-content:center; gap:var(--space-2);
  max-inline-size:100%; font:var(--type-subhead); letter-spacing:var(--tracking-subhead);
}
.ui-logo-wall img,.ui-footer-brand img { max-inline-size:100%; block-size:auto; image-rendering:pixelated }

.ui-footer {
  padding-block:var(--space-12); border-block-start:var(--stroke-hairline) solid var(--border);
  background-color:var(--canvas);
  background-image:var(--glow-footer);
  color:var(--text); font:var(--type-body); letter-spacing:var(--tracking-body);
}
.ui-footer-content { display:flex; flex-wrap:wrap; justify-content:space-between; gap:var(--space-10) }
.ui-footer-brand { flex:0 1 20rem; display:grid; align-content:start; gap:var(--space-3) }
.ui-footer-brand p,.ui-footer-columns a { color:var(--muted) }
.ui-footer-columns {
  display:grid; flex:1 1 28rem; max-inline-size:32rem;
  grid-template-columns:repeat(auto-fit,minmax(min(100%,7rem),1fr)); gap:var(--space-8) var(--space-6);
}
.ui-footer-columns ul { list-style:none; margin:var(--space-2) 0 0; padding:0 }
.ui-footer-columns a { max-inline-size:100%; min-block-size:max(var(--ui-target),var(--space-10)); text-decoration:none }
.ui-footer-legal { margin-block-start:var(--space-12); padding-block-start:var(--space-6); border-block-start:var(--stroke-hairline) solid var(--border) }
:is(.ui-footer,.ui-team-links,.ui-logo-wall) a:is(:hover,.ui-preview-hover *) { color:var(--text); text-decoration:underline }
:is(.ui-footer,.ui-team-links,.ui-logo-wall) a:is(.ui-preview-focus *) { outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset) }
:is(.ui-footer,.ui-team-links,.ui-logo-wall) a:is(:active,.ui-preview-press *) { color:var(--accent); text-decoration:underline; text-decoration-thickness:var(--stroke-strong) }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn portraits_are_decorative_and_logos_keep_their_names() {
        let html = dioxus::ssr::render_element(rsx! {
            TeamCard { avatar: "crew.svg", name: "Dune", role: "Mapper",
                a { href: "#island", "Island builds" }
            }
            LogoWall { label: "Projects", img { src: "docks.svg", alt: "Docks" } }
        });
        assert!(html.contains("alt=\"\""));
        assert!(html.contains("<h3") && html.contains("Dune</h3>"));
        assert!(html.contains("Mapper</p>"));
        assert!(html.contains("href=\"#island\""));
        assert!(html.contains("role=\"group\"") && html.contains("aria-label=\"Projects\""));
        assert!(html.contains("alt=\"Docks\""));
        assert!(html.contains("class=\"ui-reveal ui-logo-wall\""));
        assert!(CSS.contains(".ui-logo-wall { display:flex; flex-wrap:wrap"));
    }

    #[test]
    fn statistics_pair_terms_with_values_and_skip_empty_bands() {
        let html = dioxus::ssr::render_element(rsx! {
            StatsBand { label: "Network", stats: vec![SectionStat { label: "Worlds".into(), value: "12".into() }] }
            StatsBand { label: "Missing", stats: vec![] }
        });
        assert_eq!(html.matches("<section").count(), 1);
        assert!(html.contains("aria-label=\"Network\""));
        assert!(html.contains("<dl><div><dt>Worlds</dt><dd>12</dd></div></dl>"));
        assert!(CSS.contains("repeat(auto-fit,minmax(min(100%,9rem),1fr))"));
    }

    #[test]
    fn footer_groups_named_navigation_and_skips_empty_columns() {
        let html = dioxus::ssr::render_element(rsx! {
            Footer {
                brand: rsx! { p { "Atoll" } },
                columns: vec![
                    FooterColumn { heading: "Guides".into(), links: vec![SectionLink::new("Setup", "#start")] },
                    FooterColumn { heading: "Extras".into(), links: vec![] },
                ],
                legal: "Project notices",
            }
        });
        assert!(html.contains("<footer") && html.contains("Project notices</p>"));
        assert_eq!(html.matches("<nav").count(), 1);
        assert!(html.contains("aria-label=\"Guides\""));
        assert!(html.contains("<h2") && html.contains("Guides</h2>"));
        assert!(html.contains("href=\"#start\"") && html.contains("Setup</a>"));
        assert!(!html.contains("Extras"));
        assert!(html.contains("class=\"ui-footer-columns\""));
        assert!(CSS.contains("repeat(auto-fit,minmax(min(100%,7rem),1fr))"));
    }
}
