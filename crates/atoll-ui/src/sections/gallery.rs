use super::art::{Scene, avatar, landscape};
use super::*;
use crate::{AtollWordmark, Glyph, Icon, IslandMark};

/// A composed page and individual state samples for the static gallery.
/// The host shell already owns the document's main landmark and h1.
#[component]
pub fn SectionsGallery() -> Element {
    rsx! {
        div {
            Hero {
                id: "sections-home", level: SectionLevel::H2, eyebrow: "Atoll Studio",
                title: "Build a world for your crew",
                lead: "Start a server on one machine. Invite friends to shape the islands, test a game and open the gates.",
                media: HeroMedia::Image(landscape(Scene::Sunset)),
                primary: SectionLink::new("Start a network", "#sections-setup"),
                secondary: SectionLink::new("Explore tools", "#sections-tools"),
            }
            Section { id: "sections-tools", labelled_by: "sections-tools-title", reveal: false,
                SectionHeader { id: "sections-tools-title", title: "From first sketch to opening night" }
                FeatureRow {
                    level: SectionLevel::H3, eyebrow: "World building", tone: SectionTone::Red,
                    title: "Choose where the journey begins",
                    copy: "Walk the route from the pier to the first checkpoint. Mark the spawn and share a preview with the rest of the crew.",
                    image: landscape(Scene::Lagoon), alt: "A waterfall pours from green cliffs into a blue lagoon.",
                    action: SectionLink::new("View the map guide", "#sections-guides"),
                }
                FeatureRow {
                    level: SectionLevel::H3, eyebrow: "Publishing", tone: SectionTone::Blue,
                    title: "Try a change before players see it",
                    copy: "Edit the lobby greeting in a draft. Review each line with the team and choose when to publish it.",
                    image: landscape(Scene::Lighthouse), alt: "A striped lighthouse on an island under a crescent moon.",
                    action: SectionLink::new("Review a release", "#sections-review"),
                }
            }
            StatsBand { label: "Example island network", stats: [
                ("3", "Islands"), ("12", "Landmarks"), ("4", "Game modes"), ("1", "Host"),
            ].map(|(value, label)| SectionStat { value: value.into(), label: label.into() }).into() }
            Section { id: "sections-guides", labelled_by: "sections-guides-title", reveal: false,
                SectionHeader { id: "sections-guides-title", title: "Island field guides", eyebrow: "Documentation", tone: SectionTone::Pink }
                FeatureGrid {
                    Feature { icon: Glyph::Map, title: "Plan the route", copy: "Mark starting points, shortcuts and safe places to land." }
                    Feature { icon: Glyph::Box, title: "Pack the supplies", copy: "Give each item a name, a model and a place in the pack." }
                    Feature { icon: Glyph::Players, title: "Run a playtest", copy: "Ask a fresh group to find the finish without a guide." }
                }
            }
            Section { band: true, id: "sections-review", labelled_by: "sections-review-title", reveal: false,
                SectionHeader { id: "sections-review-title", centered: true, title: "Before you open the gates",
                    eyebrow: "Release checklist", tone: SectionTone::Amber,
                    lead: "Check what players will see when they arrive." }
                BentoGrid {
                    BentoCard { wide: true, title: "Check the landing spot", copy: "Make sure every player starts on the pier.",
                        media: rsx! { img { src: landscape(Scene::Lagoon), alt: "", loading: "lazy" } },
                        action: SectionLink::new("Read the guide", "#sections-guides") }
                    BentoCard { icon: Glyph::Chat, title: "Read the greeting", copy: "Include the first objective and a landmark players can see from spawn." }
                    BentoCard { icon: Glyph::Shield, title: "Check access", copy: "Review who can edit, publish and roll back this release." }
                    BentoCard { wide: true, title: "Test the night route", copy: "Follow the lights all the way back to shore.",
                        media: rsx! { img { src: landscape(Scene::Lighthouse), alt: "", loading: "lazy" } } }
                }
            }
            Crew {}
            SectionStates {}
            Hero { id: "sections-setup", level: SectionLevel::H2,
                media: HeroMedia::Video { poster: landscape(Scene::Lighthouse), src: None },
                title: "Set up your first island",
                lead: "Choose a host, name your network and add a lobby.",
                primary: SectionLink::new("See setup steps", "#sections-states"),
            }
            CtaBand { id: "sections-invite", title: "Ready for a playtest?",
                lead: "Gather the crew and choose a route to try together.",
                image: landscape(Scene::Lagoon), action: SectionLink::new("Meet the crew", "#sections-crew") }
            Footer {
                brand: rsx! {
                    div { class: "ui-row", IslandMark {} AtollWordmark {} }
                    p { "A workspace for building and running your own network." }
                },
                columns: vec![
                    FooterColumn { heading: "Studio".into(), links: vec![
                        SectionLink::new("Overview", "#sections-home"), SectionLink::new("Setup", "#sections-setup"),
                    ] },
                    FooterColumn { heading: "Resources".into(), links: vec![
                        SectionLink::new("Field guides", "#sections-guides"), SectionLink::new("Checklist", "#sections-review"),
                    ] },
                    FooterColumn { heading: "Community".into(), links: vec![
                        SectionLink::new("Crew", "#sections-crew"), SectionLink::new("Field notes", "#sections-notes"),
                    ] },
                ],
                legal: "Atoll component gallery. All crews, projects and quotes are fictional.",
            }
        }
    }
}

#[component]
fn Crew() -> Element {
    rsx! {
        Section { id: "sections-crew", labelled_by: "sections-crew-title", reveal: false,
            SectionHeader { id: "sections-crew-title", centered: true, title: "The island crew",
                eyebrow: "Team", tone: SectionTone::Yellow, lead: "Three builders share one test network." }
            FeatureGrid {
                TeamCard { avatar: avatar(0), name: "Ember", role: "World builder",
                    a { href: "#sections-guides", "Map guide" }
                }
                TeamCard { avatar: avatar(1), name: "Reed", role: "Game designer" }
                TeamCard { avatar: avatar(2), name: "Dusk", role: "Server operator" }
            }
        }
        Section { id: "sections-notes", band: true, labelled_by: "sections-notes-title", reveal: false,
            SectionHeader { id: "sections-notes-title", title: "Notes from the playtest", eyebrow: "Field notes", tone: SectionTone::Green }
            Marquee { id: "sections-quotes", label: "Playtest notes",
                Testimonial { avatar: avatar(0), name: "Ember", role: "World builder", quote: "I moved the spawn two blocks and the lighthouse came into view." }
                Testimonial { avatar: avatar(1), name: "Reed", role: "Game designer", quote: "The first group found a shortcut. We kept it and added a second finish line." }
                Testimonial { avatar: avatar(2), name: "Dusk", role: "Server operator", quote: "I tried the new greeting in the lobby before opening the gate." }
            }
            Marquee { id: "sections-marks", label: "Island clubs", reverse: true,
                LogoWall { label: "Builder clubs", reveal: false,
                    span { Icon { glyph: Glyph::Sun, size: 24 } "Sunbeam" }
                    span { Icon { glyph: Glyph::Box, size: 24 } "Crate Club" }
                    span { Icon { glyph: Glyph::Moon, size: 24 } "Night Shift" }
                }
                LogoWall { label: "Player clubs", reveal: false,
                    span { Icon { glyph: Glyph::Shield, size: 24 } "Guardians" }
                    span { Icon { glyph: Glyph::Map, size: 24 } "Wayfinders" }
                }
            }
        }
    }
}

#[component]
fn SectionStates() -> Element {
    rsx! {
        Section { id: "sections-states", labelled_by: "sections-states-title",
            SectionHeader { id: "sections-states-title", title: "Setup states", reveal: false }
            div { class: "ui-row",
                for (state, label) in [
                    ("", "Default"), ("ui-preview-hover", "Hover"),
                    ("ui-preview-focus", "Focus"), ("ui-preview-press", "Active"),
                ] {
                    div { key: "{label}", class: "ui-stack {state}",
                        SectionAction { link: SectionLink::new(label, "#sections-setup") }
                        SectionAction { link: SectionLink::new(label, "#sections-setup"), secondary: true }
                    }
                }
            }
            FeatureGrid { reveal: false,
                BentoCard { title: "Empty", copy: "This network has no lobby yet.", icon: Glyph::Servers,
                    Button { label: "Add lobby", on_press: |_| {} }
                }
                BentoCard { title: "Loading", copy: "Checking the host before setup.", icon: Glyph::Clock,
                    Button { label: "Check host", pending: "Checking host", on_press: |_| {} }
                }
                BentoCard { title: "Error", copy: "The host is offline. Reconnect to continue.", icon: Glyph::Warning,
                    Button { label: "Continue", disabled: true, on_press: |_| {} }
                }
            }
            FeatureGrid { reveal: false,
                for (id, label, reverse, state) in [
                    ("sections-up", "Upward notes", false, "ui-preview-hover"),
                    ("sections-down", "Downward notes", true, "ui-preview-focus"),
                ] {
                    div { key: "{id}", class: state,
                        Marquee { id, label, vertical: true, reverse, reveal: false,
                            Testimonial { avatar: avatar(0), name: "Ember", role: "Host selection", quote: "I picked the machine with the map files." }
                            Testimonial { avatar: avatar(1), name: "Reed", role: "Lobby setup", quote: "We named the lobby after the first island." }
                            Testimonial { avatar: avatar(2), name: "Dusk", role: "Final review", quote: "I checked the server group and host before starting up." }
                        }
                    }
                }
            }
        }
    }
}
