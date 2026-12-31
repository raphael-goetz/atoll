//! A single library per network and destination. Changing groups and filters
//! reuses the loaded catalog. Search terms never go into browser storage.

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
    Button, ButtonVariant, Choice, ContextMenu, EmptyKind, EmptyState, Glyph, MenuItem, Modal,
    ModalKind, SearchField, Select,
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
use crate::live::{RefreshNotice, memory::Query, use_listing};
use catalog::{Catalog, Entry, Face, Faces, Kind};
pub(super) use catalog::{message_sources, shelf, versions};
pub(super) use create::Start;
pub(super) use options::Types;

#[component]
pub(super) fn Sources(id: String, family: String, heading: Option<String>) -> Element {
    let cms = use_context::<Cms>();
    let mut sources = use_resource(use_reactive!(|id, family| async move {
        if id.is_empty() {
            return Ok(Vec::new());
        }
        catalog::sources(cms, &id, &family).await
    }));
    match sources.read().as_ref() {
        Some(Ok(rows)) if !rows.is_empty() => rsx! {
            section { class:"ce-section k-stack",
                if let Some(title) = heading { h3 { "{title}" } }
                for (name,view) in rows {
                    Link { class:"k-type-line", to:view.route(Some(cms.network),cms.env), "{name}" }
                }
            }
        },
        Some(Err(_)) => rsx! {
            p { role:"alert", "Couldn’t load the links to this content." }
            Button { label:"Try again", on_press:move |_|sources.restart() }
        },
        _ => rsx! {},
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filters {
    search: String,
    game: String,
    group: usize,
    schema: String,
    status: String,
    author: String,
    changed: bool,
}

impl Filters {
    pub(super) fn remembered() -> Self {
        Self {
            group: preferences::read("content", "group")
                .filter(|&n| n < GROUPS.len())
                .unwrap_or_default(),
            changed: preferences::read("content", "sort") == Some(1),
            ..Self::default()
        }
    }

    fn remember(&self) {
        preferences::write("content", "sort", usize::from(self.changed));
        preferences::write("content", "group", self.group);
    }

    fn clear(&mut self) {
        if !self.status.is_empty() {
            preferences::write("filter", "kr-status", 0);
        }
        self.schema.clear();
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

fn library_read(cms: Cms, game_names: bool) -> Query {
    cms.session.query(
        "kraken.environment.get",
        json!({
            "environment":cms.environment(), "places":&*(cms.envs)(), "games":game_names
        }),
    )
}

fn portrait_read(cms: Cms, row: &Entry) -> Query {
    let operation = if row.draft.is_empty() {
        "kraken.entry.get"
    } else {
        "kraken.draft.entry"
    };
    cms.session.query(
        operation,
        json!({"environment":cms.environment(),"portrait":row.portrait()}),
    )
}

#[component]
pub(super) fn Explorer(
    #[props(default)] schema: String,
    #[props(default)] version: u32,
    #[props(default)] create: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let game_names = crate::content::use_allowed(cms.session.catalog, &["game.list"]);
    let (list, mut request) = use_listing(library_read(cms, game_names()), move || {
        Catalog::load(cms, game_names())
    });
    let refresh = use_callback(move |()| request.restart());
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
    let snapshot = list.read();
    let stale = snapshot.stale_since();
    let verified = request.state().cloned() == UseResourceState::Ready && snapshot.error.is_none();
    let data = match (&snapshot.value, &snapshot.error) {
        (None, None) => {
            return rsx! {
                PageHead { title: "Content" }
                atoll_ui::page::Waiting { what:"content" }
            };
        }
        (None, Some(error)) => {
            return rsx! {
                PageHead { title: "Content" }
                EmptyState { title: "Can’t open Content", kind: EmptyKind::Unavailable,
                    guidance: error.message.clone(),
                    action: rsx! { Button { label: "Try again", on_press: refresh } }
                }
            };
        }
        (Some(data), _) => data.clone(),
    };
    let kinds = data.kinds();
    let remembered = filters.peek().schema.clone();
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
            if let Some(at)=stale { RefreshNotice {last_success:at,on_retry:refresh} }
            div { class: "k-stack",
                if let Some(label) = data.review_label() {
                    Link { to: View::Review { draft: String::new() }.route(Some(cms.network),cms.env), "{label}" }
                }
                p { "Add types to start making items, blocks, sounds and more." }
                div { class: "ui-row",
                    options::Install { on_done: move |message| {
                        notice.set(Some(message));
                        refresh.call(());
                    } }
                    Link { to: View::Types.route(Some(cms.network),cms.env), "Own types" }
                    Link { to: View::Models.route(Some(cms.network),cms.env), "Model editor" }
                }
            }
        };
    };
    if !request.is_empty()
        && (request != kind.schema
            || match data.versions.get(&kind.schema) {
                Some(active) => version > 0 && !active.contains(&version),
                None => create,
            })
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
        if let Some(message)=notice() {
            p { role:"status",class:"ui-field-help", "{message}" }
        }
        if let Some(at)=stale { RefreshNotice {last_success:at,on_retry:refresh} }
        Library { data, kinds, kind, initial_version, create, verified, requested:!selected.is_empty(), on_refresh: refresh }
    }
}

pub(super) fn publish_label(count: usize) -> String {
    match count {
        0 => "Review drafts".into(),
        1 => "Publish 1 change".into(),
        n => format!("Publish {n} changes"),
    }
}

const GROUPS: [&str; 6] = [
    "Everything",
    "Items and kits",
    "Sounds",
    "People and places",
    "Screens and texts",
    "Other",
];

fn group(schema: &str) -> Option<usize> {
    Some(match schema {
        "atoll.map" => return None,
        "atoll.item" | "atoll.kit" | "atoll.reward" | "atoll.furniture" | "atoll.block"
        | "atoll.rig" => 1,
        "atoll.sound" | "atoll.sound_emitter" => 2,
        "atoll.mob" | "atoll.scene" | "atoll.hologram" | "atoll.npc" => 3,
        "atoll.font" | "atoll.message" | "atoll.hud" | "atoll.menu" | "atoll.motd"
        | "atoll.sidebar" | "atoll.server_list" | "atoll.tab_list" => 4,
        _ => 5,
    })
}

fn counts(kinds: &[Kind]) -> [usize; GROUPS.len()] {
    let mut counts = [0; GROUPS.len()];
    for kind in kinds {
        if let Some(index) = group(&kind.schema) {
            counts[index] += kind.count;
            counts[0] += kind.count;
        }
    }
    counts
}

impl Filters {
    fn includes(&self, schema: &str) -> bool {
        if !self.schema.is_empty() {
            return self.schema == schema;
        }
        match group(schema) {
            Some(n) => self.group == 0 || self.group == n,
            None => !self.search.trim().is_empty(),
        }
    }

    fn choose(&mut self, group: usize) {
        self.clear();
        self.group = group;
        self.remember();
    }
}

#[component]
fn KindNav(counts: [usize; GROUPS.len()]) -> Element {
    let mut filters = use_context::<Signal<Filters>>();
    let current = filters.read().group;
    rsx! {
        fieldset {class:"k-kinds k-form-root",aria_label:"Content groups",
            for (index,label) in GROUPS.iter().enumerate().filter(|(i,_)|counts[*i]>0) {
                label { class:"k-kind", key:"{index}",
                    input { r#type:"radio",name:"kr-group",id:"kr-group-{index}",value:"{index}",checked:index==current,
                        onchange:move |_|filters.write().choose(index) }
                    span { "{label}" } span { class:"k-kind-count", "{counts[index]}" }
                }
            }
        }
    }
}

#[component]
fn Tools(on_refresh: EventHandler<()>, on_import: EventHandler<()>) -> Element {
    let cms = use_context::<Cms>();
    let mut items = vec![
        MenuItem::new("pack", "Resource pack"),
        MenuItem::new("versions", "Versions"),
        MenuItem::new("types", "Own types"),
        MenuItem::new("models", "Model editor"),
    ];
    let can_import = crate::content::use_allowed(
        cms.session.catalog,
        &["map.list", "map.import", "upload.begin"],
    );
    if can_import() {
        items.push(MenuItem::new("maps", "Import map"));
    }
    items.push(MenuItem::new("refresh", "Refresh"));
    rsx! {
        ContextMenu { id:"kr-tools",label:"More actions",icon:Glyph::More,subject:"Content",items,
            on_select:move |key:String|match key.as_str() {
                "pack"=>cms.go(View::Packs),
                "versions"=>cms.go(View::Release{draft:String::new()}),
                "types"=>cms.go(View::Types),
                "models"=>cms.go(View::Models),
                "maps"=>on_import.call(()),
                "refresh"=>on_refresh.call(()),
                _=>{}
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
    verified: bool,
    requested: bool,
    on_refresh: EventHandler<()>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut remembered = use_context::<Signal<Filters>>();
    let totals = counts(&kinds);
    let mut filters = use_signal(|| {
        let mut f = remembered.peek().clone();
        if data.games.len() < 2 || !data.games.contains_key(&f.game) || requested {
            f.game.clear();
        }
        if requested {
            if f.schema != kind.schema {
                f.clear();
            }
            f.group = group(&kind.schema).unwrap_or_default();
            f.schema = if kind.schema == "atoll.sound_emitter"
                && data.versions.contains_key("atoll.sound")
            {
                "atoll.sound".into()
            } else {
                kind.schema.clone()
            };
        } else if totals[f.group] == 0
            || !f.schema.is_empty() && !kinds.iter().any(|k| k.schema == f.schema && k.count > 0)
        {
            f.choose(0);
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
    let mut target = use_signal(String::new);
    let mut faces = use_signal(Faces::new);
    use_effect(use_reactive((&data,), move |(data,)| {
        let game = filters.peek().game.clone();
        if !game.is_empty() && (data.games.len() < 2 || !data.games.contains_key(&game)) {
            filters.write().game.clear();
        }
        if !faces.peek().is_empty() {
            let current = data
                .entries
                .iter()
                .map(Entry::portrait)
                .collect::<BTreeSet<_>>();
            faces.write().retain(|key, _| current.contains(key));
        }
        if !target.peek().is_empty() && !data.drafts.iter().any(|draft| draft.id == *target.peek())
        {
            target.set(String::new());
        }
    }));
    let mut filtering = use_signal(|| false);
    let mut importing = use_signal(|| false);
    let mut requested_new = use_signal(|| {
        create && kind.schema != "atoll.map" && cms.can("draft.add") && cms.can("draft.create")
    });
    let mut creating = use_signal(|| false);
    let mut starter = use_signal(|| Kind {
        version: initial_version,
        ..kind.clone()
    });
    let f = filters();
    let (kinds, totals) = if f.game.is_empty() {
        (kinds, totals)
    } else {
        let scoped = data.kinds_for(&f.game);
        let counts = counts(&scoped);
        (scoped, counts)
    };
    let mut games = data
        .games
        .iter()
        .map(|(key, name)| Choice::new(key, name))
        .collect::<Vec<_>>();
    games.sort_by_cached_key(|game| game.label.to_lowercase());
    games.insert(0, Choice::new("", "All games"));
    let directory = data.clone();
    let select_game = move |key: String| {
        let kinds = directory.kinds_for(&key);
        let mut f = filters.write();
        f.game = key;
        if counts(&kinds)[f.group] == 0 {
            f.group = 0;
        }
        if !kinds
            .iter()
            .any(|kind| kind.schema == f.schema && kind.count > 0)
        {
            f.schema.clear();
        }
        f.remember();
    };
    let creatable = data.creatable(&kinds);
    let default_kind = creatable
        .iter()
        .filter(|k| k.schema != "atoll.map")
        .find(|k| {
            if f.schema.is_empty() {
                f.includes(&k.schema) && k.count > 0
            } else {
                k.schema == f.schema
            }
        })
        .or_else(|| {
            creatable
                .iter()
                .find(|k| k.schema != "atoll.map" && f.schema.is_empty())
        });
    let can_create = default_kind.is_some()
        && cms.can("draft.add")
        && (cms.can("draft.create") || !target.read().is_empty());
    use_effect(use_reactive((&verified, &kind), move |(verified, kind)| {
        if requested_new() && verified {
            starter.set(Kind {
                version: initial_version,
                ..kind
            });
            requested_new.set(false);
            creating.set(true);
        }
    }));
    let open_new = {
        let default_kind = default_kind.cloned();
        use_callback(move |()| {
            if let Some(k) = &default_kind {
                let different = k.schema != starter.peek().schema;
                if different {
                    starter.set(k.clone());
                }
                if verified {
                    creating.set(true);
                } else {
                    requested_new.set(true);
                }
            }
        })
    };
    let status =
        (cms.environment() != "dev").then(|| rsx! { {environment_label(&cms.env.read())} });
    let publish = View::Review {
        draft: String::new(),
    }
    .route(Some(cms.network), cms.env);
    let mut shortcuts = Vec::new();
    if let Some(label) = data.review_label() {
        shortcuts.push(crate::actions::Action::link(
            label,
            "publish content",
            Glyph::Box,
            &publish,
        ));
    }
    if can_create && let Some(k) = default_kind {
        shortcuts.push(crate::actions::Action::callback(
            format!("New {}", kind_name(&k.schema)),
            "create content",
            Glyph::Plus,
            open_new,
        ));
    }
    crate::actions::use_actions(shortcuts);
    let new = |variant| {
        rsx! {
            if can_create && !creating() && !importing() {
                Button { id:"kr-new", label:"New",icon:Glyph::Plus, variant, on_press:open_new }
            }
        }
    };
    let actions = rsx! {
        if data.has_open_drafts && !creating() && !importing() {
            Button { label:publish_label(data.pending),variant:ButtonVariant::Game,href:publish.to_string(),shell_link:true }
        } else if !data.has_open_drafts {
            {new(ButtonVariant::Game)}
        }
        Tools {on_refresh, on_import: move |_| importing.set(true)}
    };
    let has_filters = !f.status.is_empty() || !f.author.is_empty() || !f.schema.is_empty();
    let close = move |_| {
        creating.set(false);
        if create {
            cms.nav
                .replace(kind.view().route(Some(cms.network), cms.env));
        }
    };
    rsx! {
        PageHead {title:"Content",summary:status,actions}
        div {class:"k-shelf",
            if totals[0]>0 {
                KindNav { counts:totals }
            }
            div {class:"k-shelf-body",
                div {class:"k-library-tools",
                    if !data.entries.is_empty() {
                        SearchField { id:"kr-find",label:"Find content",placeholder:"Find content",value:f.search,
                            on_edit:move |v|filters.write().search=v }
                    }
                    if games.len()>2 {
                        Select { id:"kr-game",label:"Game",value:f.game,options:games,on_select:select_game }
                    }
                    if data.has_open_drafts { {new(ButtonVariant::Neutral)} }
                    Button { id:"kr-filter",label:if has_filters { "Filter (on)" } else { "Filter" },
                        variant:ButtonVariant::Quiet,expanded:filtering(),on_press:move |_|filtering.toggle() }
                    if filtering() {
                        div {class:"k-advanced",
                            options::Preferences {data:data.clone(),kinds:kinds.clone(),starter}
                        }
                    }
                }
                if !data.entries.is_empty() {
                    Results {data:data.clone(),kinds:kinds.clone(),faces,target,starter:creating().then(||starter().schema)}
                } else {
                    p { class:"ui-field-help", "Nothing here yet" }
                }
            }
        }
        options::Technical { data:data.clone(), starter, target }
        if importing() {
            ImportMap { on_close: move |_| importing.set(false) }
        } else if creating() {
            create::New { data, kinds:creatable, starter,draft:target(), replace:create, direct:!f.schema.is_empty(), faces, on_refresh, on_close:close }
        }
    }
}

// Maps owns the gallery. The existing shortcut opens the same uploader
// directly, without making people choose New map and Upload all over again.
#[component]
fn ImportMap(on_close: EventHandler<()>) -> Element {
    let cms = use_context::<Cms>();
    let mut imported = use_signal(|| false);
    rsx! {
        Modal { id:"kr-import", title:"Import map", kind:ModalKind::Form, on_dismiss:on_close,
            crate::library::WorldImport { on_imported:move |_| imported.set(true) }
            if imported() {
                Link { to:crate::Route::maps(Some(cms.network)), "See maps" }
            }
        }
    }
}

const PAGE: usize = 48;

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

/// The general editor of a game's rules, for what its own page leaves out.
#[component]
fn MoreFor(name: String, to: String) -> Element {
    let navigator = use_navigator();
    let id = format!("kr-more-{}", dioxus::core::current_scope_id().0);
    rsx! {
        atoll_ui::DropdownMenu { id, label:"⋯", subject:name,
            items:vec![MenuItem::new("edit", "Open in the general editor")],
            on_select:move |_: String| { navigator.push(to.clone()); } }
    }
}

// The list already supplies a key, usage and status. Only request a body
// for a picture or a possible display name. Later custom versions can add
// arbitrary fields even to an originally text-only type.
fn needs_body(row: &Entry) -> bool {
    let schema = &row.pin.schema;
    !row.pin.tombstone
        && (uses_cards(schema)
            || !names::built_in(schema)
            || (row.pin.schema_version > 1 && schema != "atoll.sound_emitter")
            || matches!(
                schema.as_str(),
                "atoll.npc" | "atoll.menu" | "atoll.sidebar"
            ))
}

#[component]
fn Results(
    data: Rc<Catalog>,
    kinds: Vec<Kind>,
    mut faces: Signal<Faces>,
    target: Signal<String>,
    starter: Option<String>,
) -> Element {
    let cms = use_context::<Cms>();
    let mut filters = use_context::<Signal<Filters>>();
    let mut shown = use_signal(|| PAGE);
    // Keep completed reads across searches and group changes. A copied
    // entry is always rechecked against its pin at the time of copying.
    let scope = use_memo(move || {
        let f = filters.read();
        (f.group, f.schema.clone(), !f.search.trim().is_empty())
    });
    let mut loading = use_resource(use_reactive((&starter, &data), move |(starter, data)| {
        let _ = scope();
        let filter = filters.peek().clone();
        async move {
            let mut missed = false;
            let mut batch = Faces::new();
            for row in &data.entries {
                if data.nested.contains(&row.selection())
                    || !needs_body(row)
                    || !(filter.includes(&row.pin.schema)
                        || starter.as_ref() == Some(&row.pin.schema))
                    || faces.peek().contains_key(&row.portrait())
                {
                    continue;
                }
                match portrait_read(cms, row)
                    .run(async { Face::load(cms, row, &data).await.map(Rc::new) })
                    .await
                {
                    Ok(face) => {
                        batch.insert(row.portrait(), face);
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
        }
    }));
    let by_change = use_memo(move || filters.read().changed && cms.can("history.audit"));
    let mut edits = use_resource(use_reactive((&data,), move |(data,)| async move {
        if by_change() {
            data.edits(cms).await
        } else {
            Ok(BTreeMap::new())
        }
    }));
    let f = filters();
    // The copy dialog only gets fresh names. Remembered portraits are
    // display hints for this exact revision, local to the results table.
    let mut portraits = faces();
    if loading.state().cloned() == UseResourceState::Pending {
        for row in &data.entries {
            if !f.includes(&row.pin.schema)
                || !needs_body(row)
                || data.nested.contains(&row.selection())
            {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(slot) =
                portraits.entry(row.portrait())
            {
                // Search and sort use the same name as the card. A storage
                // key can have a suffix that isn't part of that name.
                let Some(face) = portrait_read(cms, row).last().value else {
                    return rsx! { p {class:"ui-loading",role:"status","Looking for names…"} };
                };
                slot.insert(face);
            }
        }
    }
    let order = edits.read();
    let fallback = BTreeMap::new();
    let mut sections = Vec::new();
    let per_kind = shown();
    let mut more = false;
    for kind in kinds
        .iter()
        .filter(|k| k.count > 0 && f.includes(&k.schema))
    {
        let mut rows = data.visible(&kind.schema, &f, &portraits);
        if rows.is_empty() {
            continue;
        }
        if f.changed {
            catalog::recent_first(
                &mut rows,
                order
                    .as_ref()
                    .and_then(|r| r.as_ref().ok())
                    .unwrap_or(&fallback),
            );
        }
        more |= rows.len() > per_kind;
        rows.truncate(per_kind);
        let places = rows
            .iter()
            .any(|(r, _)| r.detail_in(&data, &f.game).is_some());
        sections.push((kind, rows, places));
    }
    let edit = |row: &Entry| {
        let mut view = row.edit();
        if let View::Entry { draft, .. } = &mut view
            && draft.is_empty()
            && cms.can("draft.patch")
        {
            *draft = target();
        }
        view.route(Some(cms.network), cms.env)
    };
    let detail = |row: &Entry| row.detail_in(&data, &f.game);
    // The rules of a game have their own page, with words for every rule.
    let rules = |row: &Entry| {
        if !crate::games::available(&cms.session.catalog.read()) {
            return None;
        }
        Some(crate::Route::game_tab(
            cms.network,
            row.rules_of(&data)?,
            "rules",
        ))
    };
    rsx! {
        if f.changed && matches!(order.as_ref(),Some(Err(_))) {
            div {class:"ui-row",role:"status",
                "Couldn’t load edit history. Showing the newest drafts first."
                Button { label:"Try again", on_press:move |_| edits.restart() }
            }
        }
        if loading()==Some(true) {
            div {class:"ui-row",role:"status",
                "Some names and pictures couldn’t load."
                Button {label:"Try again",on_press:move |_| loading.restart()}
            }
        }
        for (kind,rows,places) in &sections {
            section {key:"{kind.schema}",class:"k-collection",
                h2 { {plural(&kind.schema)} " " span { "{kind.count}" } }
                if !data.versions.contains_key(&kind.schema) {
                    p { class:"ui-field-help", "Read-only while the part that supplies this type is unavailable." }
                }
                if uses_cards(&kind.schema) {
                    div {class:"k-cards",
                        for (row,name) in rows {
                            ThingCard {key:"{row.pin.id}",href:edit(row).to_string(),title:name.clone(),detail:detail(row),
                                picture:thumbnail(name,portraits.get(&row.portrait()))}
                        }
                    }
                } else {
                    table {class:"k-plain",aria_label:plural(&kind.schema),
                        tbody {
                            for (row,name) in rows {
                                tr {key:"{row.pin.id}",
                                    th {scope:"row",
                                        if let Some(rules) = rules(row) {
                                            Link { to:rules, "{name}" }
                                        } else {
                                            Link { to:edit(row), "{name}"
                                                if let Some(size) = row.kit_size() { span { class:"kr-subtle", " · {size}" } }
                                            }
                                        }
                                    }
                                    if *places {
                                        td { if let Some(place)=detail(row) {"{place}"} }
                                    }
                                    if kind.schema == "atoll.game" {
                                        td { class:"k-row-more",
                                            if rules(row).is_some() {
                                                MoreFor { name:name.clone(), to:edit(row).to_string() }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if sections.is_empty() {
            if loading().is_none() {
                p {class:"ui-loading",role:"status","Looking for names…"}
            } else if !f.search.trim().is_empty() || !f.status.is_empty() || !f.author.is_empty() {
                div {class:"ui-row",role:"status",
                    "No matches"
                    Button { label:"Clear filters",on_press:move |_|filters.write().clear() }
                }
            } else {
                p {class:"ui-field-help","Nothing here yet"}
            }
        }
        if more { Button {label:"Show more",on_press:move |_| shown+=PAGE} }
    }
}
