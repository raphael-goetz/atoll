//! A route owns its environment, reads, edit buffers and outstanding plans.
//! Only non-sensitive resource handles travel through browser history.

mod api;
mod editor;
mod explorer;
mod models;
mod names;
mod packs;
mod picture;
mod release;
mod review;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::NetworkId;
use atoll_ui::{
    Button, EmptyKind, EmptyState,
    page::{BackLink, PageHead, Waiting},
};
use dioxus::{prelude::*, router::Navigator};
use serde_json::json;

use crate::{Route, workspace::Session};
pub(super) use api::collect;
pub(super) use editor::{LeavePrompt, register, use_edits, use_guard};
use names::{kind_name, title};
use picture::Picture;

/// Content names in sentences that count changes outside the editor.
pub(super) fn counted_kind(schema: &str, count: usize) -> String {
    if schema.is_empty() {
        return if count == 1 { "entry" } else { "entries" }.into();
    }
    if count == 1 {
        kind_name(schema)
    } else {
        names::plural(schema).to_lowercase()
    }
}

/// The name of an entry in sentences outside the editor.
pub(super) fn entry_title(key: &str, payload: &serde_json::Value) -> String {
    title(key, payload)
}

/// Extra information belongs to the selected version, comparison or
/// preview. Respect the same preference as the page's technical footer.
#[component]
fn Diagnostics(label: String, children: Element) -> Element {
    if !try_consume_context::<atoll_ui::page::TechnicalDetails>().is_some_and(|show| (show.0)()) {
        return rsx! {};
    }
    rsx! { atoll_ui::page::Details { label, {children} } }
}

fn back(cms: Cms) -> BackLink {
    BackLink {
        label: "Content".into(),
        href: View::Explorer.route(Some(cms.network), cms.env).to_string(),
    }
}

/// Every network starts with these. `environment.create` adds more.
const DEFAULTS: &[&str] = &["dev", "staging", "production"];

thread_local! {
    static KNOWN: std::cell::Cell<&'static [&'static str]> = const { std::cell::Cell::new(DEFAULTS) };
}

/// Keep the names of a network for the lifetime of the page, so that a scope
/// stays a plain copyable value. Memory grows only with new names.
fn known(names: &[String]) -> &'static [&'static str] {
    let current = KNOWN.get();
    if current.iter().eq(names) {
        return current;
    }
    let list: Vec<&'static str> = names
        .iter()
        .map(|name| match current.iter().find(|&known| known == name) {
            Some(known) => *known,
            None => Box::leak(name.clone().into_boxed_str()),
        })
        .collect();
    let list: &'static [&'static str] = Box::leak(list.into_boxed_slice());
    KNOWN.set(list);
    list
}

pub(super) fn environment_label(name: &str) -> String {
    match name {
        "staging" => "Staging",
        _ => crate::words::environment(name),
    }
    .to_owned()
}

#[derive(Clone, Debug, PartialEq)]
enum View {
    Explorer,
    Kind {
        schema: String,
        version: u32,
    },
    New {
        schema: String,
        version: u32,
    },
    Types,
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
    History {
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
            Self::Kind { .. } => "kind",
            Self::New { .. } => "new",
            Self::Types => "types",
            Self::History { .. } => "history",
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
            Self::Review { draft }
            | Self::Release { draft }
            | Self::Entry { draft, .. }
            | Self::History { draft, .. }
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
            | Self::Kind { schema, version }
            | Self::New { schema, version }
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
                Self::Entry { id, .. } | Self::History { id, .. } if !id.is_empty() => {
                    Some(id.clone())
                }
                _ => None,
            },
            draft: self.draft(),
        }
    }

    fn render(self) -> Element {
        match self {
            Self::Explorer => rsx! { explorer::Explorer {} },
            Self::Kind { schema, version } => rsx! { explorer::Explorer { schema, version } },
            Self::New { schema, version } => {
                rsx! { explorer::Explorer { schema, version, create: true } }
            }
            Self::Types => rsx! { explorer::Types {} },
            Self::Packs => rsx! { packs::Packs {} },
            Self::Models => rsx! { models::Models {} },
            Self::Designer { schema, version } => rsx! { editor::Designer { schema, version } },
            Self::Entry {
                schema,
                version,
                id,
                draft,
            } => rsx! { editor::Entry { schema, version, id, draft, history: false } },
            Self::History { id, draft } => {
                rsx! { editor::Entry { schema: String::new(), version: 0, id, draft, history: true } }
            }
            Self::Review { draft } => rsx! { review::Review { draft } },
            Self::Release { draft } => rsx! { release::Release { draft } },
        }
    }
}

impl Route {
    pub(super) fn kraken(id: Option<NetworkId>) -> Self {
        View::Explorer.route(id, "dev")
    }

    /// The editor of one published entry.
    pub(super) fn content_entry(
        network: Option<NetworkId>,
        environment: &str,
        schema: &str,
        version: u32,
        id: &str,
    ) -> Self {
        View::Entry {
            schema: schema.into(),
            version,
            id: id.into(),
            draft: String::new(),
        }
        .route(network, environment)
    }

    /// The page where a proposed change is approved and published.
    pub(super) fn content_review(
        network: Option<NetworkId>,
        environment: &str,
        draft: &str,
    ) -> Self {
        View::Review {
            draft: draft.into(),
        }
        .route(network, environment)
    }

    pub(super) fn new_item(network: NetworkId, version: u32) -> Self {
        View::New {
            schema: "atoll.item".into(),
            version,
        }
        .route(Some(network), "dev")
    }
}

#[derive(Clone, Copy)]
struct Cms {
    session: Session,
    network: NetworkId,
    env: &'static str,
    envs: &'static [&'static str],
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

async fn environments(cms: Cms) -> Result<&'static [&'static str], atoll_types::ApiError> {
    let rows = cms.pages("environment.list", json!({})).await?;
    let mut names: Vec<_> = rows
        .iter()
        .filter_map(|row| row["name"].as_str().map(String::from))
        .collect();
    // Follow the order in which people promote, then the added names.
    names.sort_by_key(|name| {
        let place = DEFAULTS.iter().position(|known| known == name);
        (place.unwrap_or(DEFAULTS.len()), name.clone())
    });
    Ok(known(&names))
}

pub(super) async fn prefetch(
    session: Session,
    network: NetworkId,
    nav: Navigator,
    environment: Option<String>,
    library: bool,
) {
    let mut cms = Cms {
        session,
        network,
        env: DEFAULTS[0],
        envs: DEFAULTS,
        nav,
    };
    if cms.can("environment.list") {
        let read = session.query("kraken.environment.list", json!({}));
        read.warm(environments(cms)).await;
        let Some(names) = read.last::<&'static [&'static str]>().value else {
            return;
        };
        cms.envs = names;
    }
    if library
        && cms.can("schema.list")
        && let Some(env) = cms
            .envs
            .iter()
            .copied()
            .find(|&env| env == environment.as_deref().unwrap_or("dev"))
    {
        cms.env = env;
        explorer::prefetch(cms).await;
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
    let can_list = crate::content::use_allowed(session.catalog, &["kraken.environment.list"]);
    let (mut listing, delay) = crate::live::reads::use_display(
        move || session.query("kraken.environment.list", json!({})),
        use_reactive((&session.network,), move |(network,)| async move {
            let Some(network) = network else {
                return Ok(DEFAULTS);
            };
            let cms = Cms {
                session,
                network,
                env: DEFAULTS[0],
                envs: DEFAULTS,
                nav,
            };
            if !can_list() {
                return Ok(DEFAULTS);
            }
            environments(cms).await
        }),
    );
    let Some(network) = session.network else {
        return rsx! {
            EmptyState { kind: EmptyKind::FirstUse, title: "Choose a network",
                guidance: "Choose the network whose content you want to edit.",
                action: rsx! { Button { label: "Switch network", on_press: session.switch_network } }
            }
        };
    };
    let invalid = || {
        rsx! {
            EmptyState { kind: EmptyKind::Unavailable, title: "This content link is incomplete",
                guidance: "Open Content to find what you need.",
                action: rsx! { Link { to: Route::kraken(Some(network)), "Open Content" } }
            }
        }
    };
    let wanted = environment.as_deref().unwrap_or("dev");
    let envs = match listing.read().as_ref() {
        Some(Ok(names)) => *names,
        Some(Err(error)) => {
            return rsx! {
                EmptyState { kind:EmptyKind::Unavailable, title:"Can’t load places to publish",
                    guidance:error.message.clone(),
                    action:rsx! { Button { label:"Try again", on_press:move |_|listing.restart() } } }
            };
        }
        None => return rsx! { PageHead { title: "Content" } Waiting { what: "content" } },
    };
    let Some(env) = envs.iter().copied().find(|&e| e == wanted) else {
        return invalid();
    };
    let cms = Cms {
        session,
        network,
        env,
        envs,
        nav,
    };
    if !cms.can("schema.list") {
        return rsx! {
            EmptyState { kind: EmptyKind::MissingAccess, title: "You can’t view this network’s content",
                guidance: "Ask an administrator for access to Content." }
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
        "kind" if !schema.is_empty() => View::Kind { schema, version },
        "new" => View::New { schema, version },
        "types" => View::Types,
        "history" if entry.is_some() => View::History {
            id: entry.unwrap_or_default(),
            draft,
        },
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
        {crate::live::reads::warning(delay, "places to publish")}
        for env in [env] {
            Environment { key: "{network}:{env}", view: view.clone(), environment: env, envs, network }
        }
    }
}

#[component]
fn Environment(
    view: View,
    environment: &'static str,
    envs: &'static [&'static str],
    network: NetworkId,
) -> Element {
    let filters = use_signal(explorer::Filters::remembered);
    use_context_provider(|| filters);
    let start = use_signal(|| None::<explorer::Start>);
    use_context_provider(|| start);
    editor::use_undo_handoff();
    // A verified registration survives the designer-to-explorer navigation
    // once, and never crosses a workspace or environment boundary.
    let registered = use_signal(|| None::<(String, u32)>);
    use_context_provider(|| registered);
    let key = view.route(Some(network), environment).to_string();
    rsx! {
        for view in [view] {
            Screen { key: "{key}", view, environment, envs, network }
        }
    }
}

#[component]
fn Screen(
    view: View,
    environment: &'static str,
    envs: &'static [&'static str],
    network: NetworkId,
) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let env = environment;
    let cms = use_context_provider(|| Cms {
        session,
        network,
        env,
        envs,
        nav,
    });
    let draft = view.draft();
    let check_draft = draft.is_some();
    let mut scope = use_resource(move || {
        let draft = draft.clone();
        async move {
            if let Some(id) = draft {
                let item = cms.read("draft.get", json!({"draft_id": id})).await?;
                if item["environment"] != env {
                    return Err(atoll_types::ApiError::new(
                        atoll_types::ErrorCode::Conflict,
                        "These changes belong to a different environment. Open Content where you saved them.",
                    ));
                }
            }
            Ok(())
        }
    });
    rsx! {
        section { class: "kraken", aria_label: "Content",
            match scope.read().as_ref() {
                None if !check_draft => view.render(),
                None => rsx! { PageHead { title: "Content" } Waiting { what: "content" } },
                Some(Ok(())) => view.render(),
                Some(Err(error)) => rsx! {
                    EmptyState { kind: EmptyKind::Unavailable, title: "Can’t open these changes", guidance: error.message.clone(),
                        action: rsx! { Button { label: "Retry", on_press: move |_| scope.restart() } }
                    }
                },
            }
        }
    }
}
