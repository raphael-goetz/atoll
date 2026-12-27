//! The content library. Changing type is a link. Filters survive a visit to
//! an editor without putting a search term or a draft in browser storage.

mod catalog;
mod create;
mod options;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_ui::{
    AlertTone, Banner, Button, ButtonVariant, Choice, EmptyKind, EmptyState, Glyph, SearchField,
    Select, Skeleton,
    page::{Details, PageHead, ThingCard},
    preferences,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    Cms, Picture, View, back, environment_label, kind_name,
    names::{self, plural, words},
    picture, title,
};
use catalog::{Catalog, Entry, Face, Faces, Kind};
pub(super) use create::Start;
pub(super) use options::Types;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filters {
    search: String,
    schema: String,
    status: String,
    author: String,
    changed: bool,
}

impl Filters {
    pub(super) fn remembered() -> Self {
        Self {
            schema: preferences::read("content", "kind")
                .and_then(names::at)
                .unwrap_or_default()
                .into(),
            changed: preferences::read("content", "sort") == Some(1),
            ..Self::default()
        }
    }

    fn remember(&self) {
        preferences::write("content", "sort", usize::from(self.changed));
        if names::built_in(&self.schema) {
            preferences::write("content", "kind", names::rank(&self.schema));
        }
    }

    fn clear(&mut self) {
        if !self.status.is_empty() {
            preferences::write("filter", "kr-status", 0);
        }
        self.search.clear();
        self.status.clear();
        self.author.clear();
    }
}

fn first_kind<'a>(kinds: &'a [Kind], requested: &str, remembered: &str) -> Option<&'a Kind> {
    kinds
        .iter()
        .find(|k| k.schema == requested)
        .or_else(|| kinds.iter().find(|k| k.count > 0 && k.schema == remembered))
        .or_else(|| kinds.iter().find(|k| k.count > 0))
        .or_else(|| kinds.first())
}

#[component]
pub(super) fn Explorer(
    #[props(default)] schema: String,
    #[props(default)] version: u32,
    #[props(default)] create: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let mut list = use_resource(move || Catalog::load(cms));
    let mut registered = use_context::<Signal<Option<(String, u32)>>>();
    let mut filters = use_context::<Signal<Filters>>();
    let mut notice = use_signal(|| None::<String>);
    let mut just_added = use_signal(String::new);
    use_effect(move || {
        if let Some((schema, version)) = registered.write().take() {
            filters.write().clear();
            filters.write().schema.clone_from(&schema);
            just_added.set(schema.clone());
            notice.set(Some(format!(
                "Added {} · Version {version}",
                words(&schema)
            )));
        }
    });
    let refresh = move |_| list.restart();
    let data = list.read();
    let data = match data.as_ref() {
        None => {
            return rsx! {
                PageHead { title: "Content" }
                div { class: "k-shelf", aria_busy: "true",
                    p {role:"status", "Loading content…"}
                    div { class: "k-cards", for _ in 0..5 { Skeleton {} } }
                }
            };
        }
        Some(Err(error)) => {
            return rsx! {
                PageHead { title: "Content" }
                EmptyState { title: "Can’t open Content", kind: EmptyKind::Unavailable,
                    guidance: error.message.clone(),
                    action: rsx! { Button { label: "Try again", on_press: refresh } }
                }
            };
        }
        Some(Ok(data)) => data.clone(),
    };
    let kinds = data.kinds();
    let remembered = filters.read().schema.clone();
    let request = if create && schema.is_empty() {
        "atoll.item"
    } else {
        &schema
    };
    let added = just_added();
    let selected = if request.is_empty() { &added } else { request };
    let Some(kind) = first_kind(&kinds, selected, &remembered).cloned() else {
        return rsx! {
            PageHead { title: "Content" }
            div { class: "k-stack",
                p { "Add types to start making items, blocks, sounds and more." }
                div { class: "ui-row",
                    options::Install { on_done: move |message| {
                        notice.set(Some(message));
                        list.restart();
                    } }
                    Link { to: View::Types.route(Some(cms.network),cms.env), "Own types" }
                    Link { to: View::Models.route(Some(cms.network),cms.env), "Model editor" }
                }
            }
        };
    };
    if !request.is_empty()
        && (request != kind.schema
            || version > 0 && !data.versions[&kind.schema].contains(&version))
    {
        return rsx! {
            PageHead { title: "Content" }
            p { "This type isn’t installed on this network." }
            Link { to: View::Types.route(Some(cms.network),cms.env), "Own types" }
            Link { to: View::Explorer.route(Some(cms.network),cms.env), "Open Content" }
        };
    }
    let initial_version = if version > 0 { version } else { kind.version };
    rsx! {
        if let Some(message) = notice() {
            Banner { tone: AlertTone::Success, title: if added.is_empty() { "Types installed" } else { "Type saved" }, body: message,
                on_dismiss: move |_| notice.set(None) }
        }
        for kind in [kind] {
            Library { key: "{kind.schema}", data:data.clone(), kinds:kinds.clone(), kind, initial_version, create, on_refresh: refresh }
        }
    }
}

pub(super) fn publish_label(count: usize) -> String {
    match count {
        0 => "Publish".into(),
        1 => "Publish 1 change".into(),
        n => format!("Publish {n} changes"),
    }
}

fn is_text(schema: &str) -> bool {
    matches!(schema, "atoll.font" | "atoll.message")
}

// One place in the navigation for fonts and messages. The two forms still
// have distinct start buttons, searches, versions and shareable addresses.
fn sections(kinds: &[Kind], selected: &str) -> Vec<(Kind, String, bool)> {
    let text = kinds
        .iter()
        .filter(|k| is_text(&k.schema))
        .collect::<Vec<_>>();
    let mut sections = Vec::new();
    for kind in kinds {
        if is_text(&kind.schema) && text.len() == 2 {
            if kind != text[0] {
                continue;
            }
            let mut active = first_kind(kinds, selected, "")
                .filter(|k| is_text(&k.schema))
                .unwrap_or_else(|| if text[0].count > 0 { text[0] } else { text[1] })
                .clone();
            active.count = text.iter().map(|k| k.count).sum();
            sections.push((active, "Fonts and texts".to_owned(), is_text(selected)));
        } else {
            sections.push((kind.clone(), plural(&kind.schema), kind.schema == selected));
        }
    }
    sections
}

#[component]
fn KindNav(kinds: Vec<Kind>, current: String) -> Element {
    let cms = use_context::<Cms>();
    let sections = sections(&kinds, &current);
    let links = |empty: bool| {
        rsx! {
            for (kind, label, active) in sections.iter().filter(|(k,_,active)| (k.count == 0 && !active) == empty) {
                Link { key: "{kind.schema}", class: "k-kind",
                    to: kind.view().route(Some(cms.network),cms.env),
                    "aria-current": (*active).then_some("page"),
                    span { "{label}" } span { class: "k-kind-count", "{kind.count}" }
                }
            }
        }
    };
    rsx! {
        nav { class: "k-kinds", aria_label: "Content kinds",
            {links(false)}
            if sections.iter().any(|(k,_,active)| k.count == 0 && !active) {
                Details { label: "More kinds", remember: "content.kinds",
                    {links(true)}
                }
            }
            div { class: "k-kinds-tools",
                for (label, destination) in [
                    ("Resource pack", View::Packs),
                    ("Versions", View::Release { draft: String::new() }),
                    ("Own types", View::Types),
                ] {
                    Link { class: "k-kind", to: destination.route(Some(cms.network),cms.env), "{label}" }
                }
            }
        }
    }
}

#[component]
fn Library(
    data: Rc<Catalog>,
    kinds: Vec<Kind>,
    kind: Kind,
    initial_version: u32,
    create: bool,
    on_refresh: EventHandler<()>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut remembered = use_context::<Signal<Filters>>();
    let schema = kind.schema.clone();
    // Initialize before the search field accepts input, even if the first
    // payload is still loading. Library is keyed by kind.
    let mut filters = use_signal(|| {
        let mut f = remembered.peek().clone();
        if f.schema != schema {
            f.clear();
            f.schema.clone_from(&schema);
            f.remember();
        }
        f
    });
    use_context_provider(|| filters);
    use_effect(move || {
        let current = filters();
        if *remembered.peek() != current {
            remembered.set(current);
        }
    });
    // Only the world importer can attest a map's terrain. A generic content
    // form would let people type fields that the server always rejects.
    let map = schema == "atoll.map";
    let mut creating =
        use_signal(|| create && !map && cms.can("draft.add") && cms.can("draft.create"));
    let selected_version = use_signal(|| initial_version);
    let target = use_signal(String::new);
    let mut filtering = use_signal(|| preferences::read("details", "content.options") == Some(1));
    let faces = use_signal(Faces::new);
    let label = kind_name(&schema);
    let heading = format!("New {label}");
    let status = (cms.env != "dev").then(|| rsx! { {environment_label(cms.env)} });
    let publish = View::Review {
        draft: String::new(),
    }
    .route(Some(cms.network), cms.env);
    let can_create =
        !map && cms.can("draft.add") && (cms.can("draft.create") || !target.read().is_empty());
    let can_import = map
        && ["map.list", "map.import", "upload.begin"]
            .iter()
            .all(|name| cms.session.catalog.read().iter().any(|op| &op.name == name));
    let mut shortcuts = vec![crate::actions::Action::link(
        publish_label(data.pending),
        "publish content",
        Glyph::Box,
        &publish,
    )];
    if can_create {
        shortcuts.insert(
            0,
            crate::actions::Action::link(
                &heading,
                "create content",
                Glyph::Plus,
                View::New {
                    schema: schema.clone(),
                    version: selected_version(),
                }
                .route(Some(cms.network), cms.env),
            ),
        );
    }
    crate::actions::use_actions(shortcuts);
    let actions = rsx! {
        Button { label: publish_label(data.pending), href: publish.to_string(), shell_link: true }
        if can_create && !creating() {
            Button { id:"kr-new", label: heading.clone(), icon: Glyph::Plus, variant: ButtonVariant::Game,
                on_press: move |_| creating.set(true) }
        } else if can_import {
            Button { label:"Import map", icon:Glyph::Plus, variant:ButtonVariant::Game,
                href:crate::Route::maps(Some(cms.network)).to_string(),shell_link:true }
        }
    };
    let f = filters();
    let prompt = match label.as_str() {
        "item" => "Find an item".into(),
        "furniture" | "text" => format!("Find {label}"),
        "NPC" => "Find an NPC".into(),
        _ => format!("Find a {label}"),
    };
    let active_filters = !f.status.is_empty() || !f.author.is_empty();
    let split_text = is_text(&schema) && kinds.iter().filter(|k| is_text(&k.schema)).count() == 2;
    let close = {
        let kind = kind.clone();
        move |_| {
            creating.set(false);
            if create {
                cms.nav
                    .replace(kind.view().route(Some(cms.network), cms.env));
            }
        }
    };
    rsx! {
        PageHead { title: "Content", summary: status, actions }
        div { class: "k-shelf",
            KindNav { kinds: kinds.clone(), current: schema.clone() }
            div { class: "k-shelf-body",
                if split_text {
                    nav { class: "ui-row", aria_label: "Fonts and texts",
                        for sub in kinds.iter().filter(|k| is_text(&k.schema)) {
                            Link { to: sub.view().route(Some(cms.network),cms.env),
                                "aria-current": (sub.schema == schema).then_some("page"),
                                {plural(&sub.schema)} " ({sub.count})"
                            }
                        }
                    }
                }
                div { class: "k-library-tools",
                    if kind.count > 0 {
                        SearchField { id:"kr-find", label:prompt.clone(), placeholder:prompt, value:f.search,
                            on_edit: move |v| filters.write().search = v }
                        Select { id:"kr-sort", label:"Sort by", value:if f.changed { "changed" } else { "name" },
                            options: vec![Choice::new("name","Sorted by name"),Choice::new("changed","Last changed first")],
                            on_select:move |value:String| {
                                let mut f=filters.write();
                                f.changed = value == "changed";
                                f.remember();
                            } }
                    }
                    if matches!(schema.as_str(),"atoll.rig" | "atoll.mob") {
                        Link { to: View::Models.route(Some(cms.network),cms.env), "Model editor" }
                    }
                    Button { id:"kr-filter", label:if kind.count > 0 { "Filter" } else { "Options" },
                        variant:ButtonVariant::Quiet, expanded:filtering(),
                        on_press:move |_| {
                            filtering.toggle();
                            preferences::write("details","content.options",usize::from(filtering()));
                        } }
                    if filtering() {
                        div {class:"k-advanced",
                            options::Preferences { data:data.clone(), kind:kind.clone(), selected_version, target, on_refresh }
                        }
                    }
                }
                if active_filters {
                    div { class: "ui-row", role: "status",
                        "Filters are on"
                        Button { label: "Clear filters", variant: ButtonVariant::Quiet,
                            on_press:move |_| filters.write().clear() }
                    }
                }
                if kind.count > 0 {
                    Results { data:data.clone(), kind:kind.clone(), faces }
                } else if can_import {
                    p { class:"ui-field-help", "Import a world in Maps to add it here." }
                } else if can_create {
                    p { class:"ui-field-help", "Choose “{heading}” to start your first {label}." }
                } else {
                    p { class:"ui-field-help", "There’s no content of this kind yet." }
                }
                if filtering() {
                    options::Technical { data:data.clone(), schema:schema.clone(), version:selected_version(), target:target() }
                }
            }
        }
        if creating() {
            create::New { data, schema, version:selected_version(), draft:target(), replace:create, faces, on_close: close }
        }
    }
}

const PAGE: usize = 24;

// Choose the layout once per kind. Resolving a title or a texture should
// never move an item from a table to another part of the page.
fn uses_cards(schema: &str) -> bool {
    crate::content::supported(schema)
        || matches!(
            schema,
            "atoll.rig" | "atoll.mob" | "atoll.font" | "atoll.server_list"
        )
}

fn thumbnail(name: &str, face: Option<&Rc<Face>>) -> Element {
    if let Some((schema, payload)) = face.and_then(|f| f.picture.as_ref()) {
        return rsx! { Picture { schema:schema.clone(), payload:payload.clone() } };
    }
    let initial = name.chars().next().unwrap_or('?').to_uppercase();
    rsx! { span { class:"k-initial", aria_hidden:"true", "{initial}" } }
}

#[component]
fn Results(data: Rc<Catalog>, kind: Kind, mut faces: Signal<Faces>) -> Element {
    let cms = use_context::<Cms>();
    let mut filters = use_context::<Signal<Filters>>();
    let mut shown = use_signal(|| PAGE);
    // Hydrate only this kind, in bounded batches. Keys and dependencies can
    // already be searched while the separate payload reads are in flight.
    let mut loading = use_resource(use_reactive(
        (&data, &kind),
        move |(data, kind)| async move {
            faces.set(Faces::new());
            let mut missed = false;
            let mut batch = Faces::new();
            for row in data
                .entries
                .iter()
                .filter(|entry| entry.pin.schema == kind.schema && !entry.pin.tombstone)
            {
                match Face::load(cms, row, &data).await {
                    Ok(face) => {
                        batch.insert(row.selection(), Rc::new(face));
                    }
                    Err(error) => {
                        missed = true;
                        if matches!(
                            error.code,
                            atoll_types::ErrorCode::Unauthorized
                                | atoll_types::ErrorCode::RateLimited
                        ) {
                            break;
                        }
                    }
                }
                if batch.len() >= 8 {
                    faces.write().append(&mut batch);
                }
            }
            faces.write().append(&mut batch);
            missed
        },
    ));
    let by_change = use_memo(move || filters.read().changed);
    let mut edits = use_resource(use_reactive(
        (&data, &kind),
        move |(data, kind)| async move {
            if by_change() {
                data.edits(cms, &kind.schema).await
            } else {
                Ok(BTreeMap::new())
            }
        },
    ));
    let f = filters();
    let faces = faces.read();
    let mut rows = data.visible(&kind.schema, &f, &faces);
    if f.changed {
        let order = edits.read();
        let fallback = BTreeMap::new();
        catalog::recent_first(
            &mut rows,
            order
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .unwrap_or(&fallback),
        );
    }
    let count = rows.len();
    rsx! {
        if f.changed && matches!(edits.read().as_ref(),Some(Err(_))) {
            div {class:"ui-row", role:"status",
                "Couldn’t load edit history. Showing the newest drafts first."
                Button { label:"Try again", on_press:move |_| edits.restart() }
            }
        }
        if loading() == Some(true) {
            div { class: "ui-row", role:"status",
                "Some names and pictures couldn’t load."
                Button { label: "Try again", on_press: move |_| loading.restart() }
            }
        }
        if count > 0 && uses_cards(&kind.schema) {
            div { class: "k-cards",
                for (row, name) in rows.iter().take(shown()) {
                    ThingCard { key: "{row.pin.id}",
                        href:row.edit().route(Some(cms.network),cms.env).to_string(),
                        title:name.clone(), detail:row.detail(&data),
                        picture:thumbnail(name, faces.get(&row.selection())) }
                }
            }
        } else if count > 0 {
            table { class: "k-plain", aria_label:plural(&kind.schema),
                thead { tr { th { scope:"col", "Name" } th { scope:"col", "Used in or status" } } }
                tbody {
                    for (row, name) in rows.iter().take(shown()) {
                        tr { key:"{row.pin.id}",
                            th { scope:"row", Link { to:row.edit().route(Some(cms.network),cms.env), "{name}" } }
                            td { {row.detail(&data)} }
                        }
                    }
                }
            }
        } else {
            if loading().is_none() {
                p { role: "status", "Looking for names…" }
            } else {
                EmptyState { kind:EmptyKind::NoMatches, title:"No matches",
                    guidance:"Try a different name or clear the filters.",
                    action:rsx! { Button { label:"Clear filters", on_press:move |_| filters.write().clear() } } }
            }
        }
        if count > shown() {
            Button { label:"Show more", on_press: move |_| shown += PAGE }
        }
    }
}
