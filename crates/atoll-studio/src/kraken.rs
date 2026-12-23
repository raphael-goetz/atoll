//! A route owns its environment, reads, edit buffers and outstanding plans.
//! Only non-sensitive resource handles travel through browser history.

mod api;
mod editor;
mod explorer;
mod models;
mod packs;
mod release;
mod review;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::NetworkId;
use atoll_ui::{
    AlertTone, Banner, Button, Choice, EmptyKind, EmptyState, Glyph, Icon, Select, Tag, TagTone,
};
use dioxus::{prelude::*, router::Navigator};
use serde_json::json;

use crate::{Route, workspace::Session};
pub(super) use api::collect;
pub(super) use editor::use_guard;

const ENVIRONMENTS: [&str; 3] = ["dev", "staging", "production"];

fn draft_tag(status: &str) -> Element {
    let tone = match status {
        "Published" | "Approved" => TagTone::Green,
        "In review" => TagTone::Yellow,
        "Changes requested" => TagTone::Amber,
        "Editing" | "Draft" => TagTone::Blue,
        _ => TagTone::Neutral,
    };
    rsx! { Tag { label: status, tone } }
}

pub(super) fn environment_label(name: &str) -> &'static str {
    match name {
        "dev" => "Development",
        "staging" => "Staging",
        "production" => "Production",
        _ => "Unknown environment",
    }
}

#[derive(Clone, Debug, PartialEq)]
enum View {
    Explorer,
    Packs,
    Models,
    Designer {
        schema: String,
        version: u32,
    },
    Entry {
        schema: String,
        version: u32,
        id: String,
        draft: String,
    },
    Review {
        draft: String,
    },
    Release {
        draft: String,
    },
}

impl View {
    fn name(&self) -> &'static str {
        match self {
            Self::Explorer => "explorer",
            Self::Packs => "packs",
            Self::Models => "models",
            Self::Designer { .. } => "schema",
            Self::Entry { .. } => "entry",
            Self::Review { .. } => "review",
            Self::Release { .. } => "release",
        }
    }

    fn draft(&self) -> Option<String> {
        match self {
            Self::Review { draft } | Self::Release { draft } | Self::Entry { draft, .. }
                if !draft.is_empty() =>
            {
                Some(draft.clone())
            }
            _ => None,
        }
    }

    fn route(&self, network: Option<NetworkId>, env: &str) -> Route {
        let (schema, version) = match self {
            Self::Designer { schema, version }
            | Self::Entry {
                schema, version, ..
            } if !schema.is_empty() => (Some(schema.clone()), Some(version.to_string())),
            _ => (None, None),
        };
        Route::Kraken {
            network: network.map(|id| id.to_string()),
            environment: (env != "dev").then(|| env.into()),
            screen: (*self != Self::Explorer).then(|| self.name().into()),
            schema,
            version,
            entry: match self {
                Self::Entry { id, .. } if !id.is_empty() => Some(id.clone()),
                _ => None,
            },
            draft: self.draft(),
        }
    }

    fn render(self) -> Element {
        match self {
            Self::Explorer => rsx! { explorer::Explorer {} },
            Self::Packs => rsx! { packs::Packs {} },
            Self::Models => rsx! { models::Models {} },
            Self::Designer { schema, version } => rsx! { editor::Designer { schema, version } },
            Self::Entry {
                schema,
                version,
                id,
                draft,
            } => rsx! { editor::Entry { schema, version, id, draft } },
            Self::Review { draft } => rsx! { review::Review { draft } },
            Self::Release { draft } => rsx! { release::Release { draft } },
        }
    }
}

impl Route {
    pub(super) fn kraken(id: Option<NetworkId>) -> Self {
        View::Explorer.route(id, "dev")
    }
}

#[derive(Clone, Copy)]
struct Cms {
    session: Session,
    network: NetworkId,
    env: &'static str,
    nav: Navigator,
}

impl Cms {
    fn environment(self) -> String {
        self.env.into()
    }

    fn network(self) -> String {
        self.network.to_string()
    }

    fn go(self, view: View) {
        self.go_in(self.environment(), view);
    }

    fn go_in(self, environment: String, view: View) {
        self.nav.push(view.route(Some(self.network), &environment));
    }
}

#[component]
pub(super) fn Kraken(
    network: Option<String>,
    environment: Option<String>,
    screen: Option<String>,
    schema: Option<String>,
    version: Option<String>,
    entry: Option<String>,
    draft: Option<String>,
) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let Some(network) = session.network else {
        return rsx! {
            EmptyState { kind: EmptyKind::FirstUse, title: "Choose a network",
                guidance: "Open a network to work on its schemas, drafts and releases.",
                action: rsx! { Button { label: "Switch network", on_press: session.switch_network } }
            }
        };
    };
    let invalid = || {
        rsx! {
            EmptyState { kind: EmptyKind::Unavailable, title: "Unknown Kraken location",
                guidance: "Check the environment and the link to this resource.",
                action: rsx! { Link { to: Route::kraken(Some(network)), "Open explorer" } }
            }
        }
    };
    let Some(env) = ENVIRONMENTS
        .into_iter()
        .find(|&e| e == environment.as_deref().unwrap_or("dev"))
    else {
        return invalid();
    };
    let cms = Cms {
        session,
        network,
        env,
        nav,
    };
    if !cms.can("schema.list") {
        return rsx! {
            EmptyState { kind: EmptyKind::MissingAccess, title: "Kraken is unavailable",
                guidance: "Opening this network’s content requires content.read." }
        };
    }
    let schema = schema.unwrap_or_default();
    let version = match version {
        None if schema.is_empty() => 0,
        Some(v) if !schema.is_empty() => match v.parse::<u32>() {
            Ok(n) if n > 0 => n,
            _ => return invalid(),
        },
        _ => return invalid(),
    };
    let draft = draft.unwrap_or_default();
    let view = match screen.as_deref().unwrap_or("explorer") {
        "explorer" => View::Explorer,
        "packs" => View::Packs,
        "models" => View::Models,
        "schema" => View::Designer { schema, version },
        "entry" if !schema.is_empty() || entry.is_some() => View::Entry {
            schema,
            version,
            id: entry.unwrap_or_default(),
            draft,
        },
        "review" => View::Review { draft },
        "release" => View::Release { draft },
        _ => return invalid(),
    };
    rsx! {
        for env in [env] {
            Environment { key: "{env}", view: view.clone(), environment: env.to_string(), network }
        }
    }
}

#[component]
fn Environment(view: View, environment: String, network: NetworkId) -> Element {
    let filters = use_signal(explorer::Filters::default);
    use_context_provider(|| filters);
    // A verified registration survives the designer-to-explorer navigation
    // once, and never crosses a workspace or environment boundary.
    let registered = use_signal(|| None::<(String, u32)>);
    use_context_provider(|| registered);
    let key = view.route(Some(network), &environment).to_string();
    rsx! {
        for view in [view] {
            Screen { key: "{key}", view, environment: environment.clone(), network }
        }
    }
}

#[component]
fn Screen(view: View, environment: String, network: NetworkId) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let Some(env) = ENVIRONMENTS.into_iter().find(|&e| e == environment) else {
        return rsx! {};
    };
    let cms = use_context_provider(|| Cms {
        session,
        network,
        env,
        nav,
    });
    let guard = use_context::<editor::Guard>();
    let draft = view.draft();
    let mut scope = use_resource(move || {
        let draft = draft.clone();
        async move {
            if let Some(id) = draft {
                let item = cms.read("draft.get", json!({"draft_id": id})).await?;
                if item["environment"] != env {
                    return Err(atoll_types::ApiError::new(
                        atoll_types::ErrorCode::Conflict,
                        "This draft belongs to a different environment. Open it from the correct review queue.",
                    ));
                }
            }
            Ok(())
        }
    });
    let links = [
        ("Explorer", Glyph::Files, View::Explorer),
        (
            "Schema designer",
            Glyph::Settings,
            View::Designer {
                schema: String::new(),
                version: 0,
            },
        ),
        (
            "Review",
            Glyph::Shield,
            View::Review {
                draft: view.draft().unwrap_or_default(),
            },
        ),
        (
            "Releases",
            Glyph::Box,
            View::Release {
                draft: String::new(),
            },
        ),
        ("Packs", Glyph::Box, View::Packs),
        ("Models", Glyph::Box, View::Models),
    ];
    let current = view.name();
    rsx! {
        section { class: "kraken", aria_label: "Kraken content",
            div { class: "k-bar",
                nav { class: "ui-row k-nav", aria_label: "Content workflow",
                    for (label, icon, destination) in links {
                        Link { key: "{label}", class: "ui-nav-link", to: destination.route(Some(network), env),
                            "aria-current": (destination.name() == current).then_some("page"),
                            onclick_only: true, onclick: move |_| guard.open(destination.route(Some(network), env)),
                            Icon { glyph: icon } "{label}"
                        }
                    }
                    if current == "entry" {
                        span { class: "ui-nav-link", aria_current: "page", Icon { glyph: Glyph::Files } "Entry editor" }
                    }
                }
                for blocked in [guard.pending()] {
                    Select { key: "{blocked}", id: "kraken-environment", label: "Environment", value: environment.clone(),
                        options: ENVIRONMENTS.iter().map(|&e| Choice::new(e, environment_label(e))).collect(),
                        on_select: move |name: String| guard.open(View::Explorer.route(Some(network), &name))
                    }
                }
            }
            if !cms.connected() {
                Banner { tone: AlertTone::Warning, title: "Offline", body: "Changes are paused until Studio reconnects." }
            }
            match scope.read().as_ref() {
                None => rsx! { p { role: "status", "Checking the draft’s environment…" } },
                Some(Ok(())) => view.render(),
                Some(Err(error)) => rsx! {
                    EmptyState { kind: EmptyKind::Unavailable, title: "Cannot open this draft", guidance: error.message.clone(),
                        action: rsx! { Button { label: "Retry", on_press: move |_| scope.restart() } }
                    }
                },
            }
        }
    }
}
