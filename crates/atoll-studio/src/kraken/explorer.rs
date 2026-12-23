//! Combine only pins deployed to the selected destination with its own
//! outstanding proposals. A network-wide authoring head can differ from both.

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use atoll_types::{ApiError, ErrorCode, NetworkId};
use atoll_ui::{
    AlertTone, Banner, Button, ButtonVariant, Card, Choice, DataTable, EmptyKind, EmptyState,
    Glyph, ReadState, Select, Skeleton, TableCell, TableColumn, TableIntent, TableRow,
    TableSelection, Tag, TagTone, TextField, TextKind, Toolbar, ToolbarAction, ToolbarPriority,
    Tree, TreeGroup, TreeItem, format_number,
};
use dioxus::prelude::*;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{Cms, View};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filters {
    search: String,
    schema: String,
    status: String,
    author: String,
    selected: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Pin {
    id: String,
    key: String,
    revision: u64,
    schema: String,
    schema_version: u32,
    dependencies: Vec<Edge>,
    tombstone: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Edge {
    id: String,
}

#[derive(Deserialize)]
struct Proposal {
    draft_id: String,
    name: String,
    status: Value,
    author: String,
    agent: Option<String>,
    source_release: Option<String>,
    changes: Vec<Pin>,
}

#[derive(Clone, PartialEq)]
struct Entry {
    pin: Pin,
    author: String,
    status: &'static str,
    draft: String,
    name: String,
    delegated: bool,
}

impl Entry {
    fn selection(&self) -> String {
        format!("{}:{}", self.pin.id, self.draft)
    }

    fn item(&self) -> TreeItem {
        let detail = if self.draft.is_empty() {
            format!("Published · r{}", self.pin.revision)
        } else if self.pin.tombstone {
            "Retirement proposed".into()
        } else {
            format!("{} · {}", self.status, self.name)
        };
        TreeItem {
            id: self.selection(),
            label: self.pin.key.clone(),
            detail,
        }
    }

    fn matches(&self, filter: &Filters, query: &str, keys: &BTreeMap<String, String>) -> bool {
        (filter.status.is_empty() || self.status == filter.status)
            && (filter.author.is_empty() || self.author == filter.author)
            && ([&self.pin.key, &self.pin.id, &self.name, &self.pin.schema]
                .iter()
                .any(|value| value.to_lowercase().contains(query))
                || self.pin.dependencies.iter().any(|edge| {
                    edge.id.to_lowercase().contains(query)
                        || keys
                            .get(&edge.id)
                            .is_some_and(|key| key.to_lowercase().contains(query))
                }))
    }

    fn edit(&self) -> View {
        if self.pin.tombstone || self.delegated {
            return View::Review {
                draft: self.draft.clone(),
            };
        }
        View::Entry {
            schema: self.pin.schema.clone(),
            version: self.pin.schema_version,
            id: self.pin.id.clone(),
            draft: self.draft.clone(),
        }
    }
}

#[derive(Clone, PartialEq, Default)]
struct Catalog {
    versions: BTreeMap<String, BTreeSet<u32>>,
    entries: Vec<Entry>,
    keys: BTreeMap<String, String>,
    drafts: Vec<Choice>,
    generation: u64,
}

fn decode<T: DeserializeOwned>(v: Value) -> Result<T, ApiError> {
    serde_json::from_value(v).map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "Kraken returned incomplete content metadata. Refresh the explorer.",
        )
    })
}

impl Catalog {
    async fn load(cms: Cms) -> Result<Self, ApiError> {
        let mut catalog = Self::default();
        for row in cms.pages("schema.list", json!({})).await? {
            let schema: String = decode(row["schema"].clone())?;
            catalog
                .versions
                .entry(schema)
                .or_default()
                .insert(decode(row["version"].clone())?);
        }
        let target = json!({"environment":cms.env});
        let env = cms.read("environment.get", target.clone()).await?;
        catalog.generation = decode(env["generation"].clone())?;
        let live: BTreeMap<String, Pin> = if let Some(release) = env["active"].as_str() {
            let snapshot = cms
                .read("release.get", json!({"release_id":release}))
                .await?;
            decode(snapshot["content"].clone())?
        } else {
            BTreeMap::new()
        };
        let mut authors = BTreeMap::new();
        for proposal in cms.pages("draft.list", target).await? {
            let proposal: Proposal = decode(proposal)?;
            let status = match proposal.status.as_str() {
                Some("editing") => "Draft",
                Some("in_review") => "In review",
                Some("changes_requested") => "Changes requested",
                Some("approved") => "Approved",
                _ if proposal.status.get("published").is_some() => {
                    for change in proposal.changes {
                        authors.insert((change.id, change.revision), proposal.author.clone());
                    }
                    continue;
                }
                _ => continue,
            };
            if proposal.agent.is_none() && proposal.source_release.is_none() && status == "Draft" {
                catalog.drafts.push(Choice::new(
                    &proposal.draft_id,
                    format!("{} · {}", proposal.name, proposal.draft_id),
                ));
            }
            for pin in proposal.changes {
                catalog.entries.push(Entry {
                    pin,
                    author: proposal.author.clone(),
                    status,
                    draft: proposal.draft_id.clone(),
                    name: proposal.name.clone(),
                    delegated: proposal.agent.is_some(),
                });
            }
        }
        // A promotion reuses pins and does not create revisions of its own.
        // Attribute a pin only to an exact published edit, never to the
        // operator who promoted it or to an unpublished lookalike.
        for source in cms.envs.iter().copied().filter(|&e| e != cms.env) {
            if live
                .values()
                .all(|pin| authors.contains_key(&(pin.id.clone(), pin.revision)))
            {
                break;
            }
            for proposal in cms
                .pages("draft.list", json!({"environment":source}))
                .await?
            {
                if proposal["status"]["published"].is_string() {
                    let proposal: Proposal = decode(proposal)?;
                    for pin in proposal.changes {
                        if live.get(&pin.id) == Some(&pin) {
                            authors.insert((pin.id, pin.revision), proposal.author.clone());
                        }
                    }
                }
            }
        }
        for (id, pin) in live {
            let author = authors.remove(&(id, pin.revision)).unwrap_or_default();
            catalog.entries.push(Entry {
                pin,
                author,
                status: "Published",
                draft: String::new(),
                name: String::new(),
                delegated: false,
            });
        }
        catalog
            .entries
            .sort_by(|a, b| (&a.pin.key, &a.draft).cmp(&(&b.pin.key, &b.draft)));
        for row in &catalog.entries {
            catalog.keys.insert(row.pin.id.clone(), row.pin.key.clone());
        }
        Ok(catalog)
    }

    fn groups(&self, filters: &Filters) -> Vec<TreeGroup> {
        let term = filters.search.trim().to_lowercase();
        let mut matches = BTreeMap::<&str, Vec<TreeItem>>::new();
        for entry in &self.entries {
            if entry.matches(filters, &term, &self.keys) {
                matches
                    .entry(&entry.pin.schema)
                    .or_default()
                    .push(entry.item());
            }
        }
        self.versions
            .iter()
            .filter_map(|(schema, versions)| {
                if !filters.schema.is_empty() && *schema != filters.schema {
                    return None;
                }
                let children = matches.remove(schema.as_str()).unwrap_or_default();
                if children.is_empty()
                    && (!filters.status.is_empty()
                        || !filters.author.is_empty()
                        || !schema.to_lowercase().contains(&term))
                {
                    return None;
                }
                let version = versions.last()?;
                Some(TreeGroup {
                    item: TreeItem {
                        id: format!("schema:{schema}"),
                        label: schema.clone(),
                        detail: format!("v{version} · {}", format_number(children.len())),
                    },
                    children,
                })
            })
            .collect()
    }

    // Both views use the exact same search results and authorized destination.
    // A published pin and a draft can share a key and still open different views.
    fn table_rows(
        &self,
        groups: &[TreeGroup],
        selected: &str,
        network: NetworkId,
        env: &str,
    ) -> Vec<TableRow> {
        let visible: BTreeSet<_> = groups
            .iter()
            .flat_map(|group| group.children.iter().map(|item| item.id.as_str()))
            .collect();
        self.entries
            .iter()
            .filter_map(|row| {
                let id = row.selection();
                if !visible.contains(id.as_str()) {
                    return None;
                }
                let label = if row.draft.is_empty() {
                    format!("{} · r{}", row.pin.key, row.pin.revision)
                } else {
                    format!("{} · {}", row.pin.key, row.name)
                };
                Some(TableRow {
                    selected: id == selected,
                    id,
                    label,
                    href: row.edit().route(Some(network), env).to_string(),
                    cells: vec![
                        TableCell::Text(row.status.into()),
                        TableCell::Text(format!("{} v{}", row.pin.schema, row.pin.schema_version)),
                        if row.author.is_empty() {
                            TableCell::Unavailable
                        } else {
                            TableCell::Text(row.author.clone())
                        },
                    ],
                    actions: vec![],
                })
            })
            .collect()
    }
}

#[component]
pub(super) fn Explorer() -> Element {
    let cms = use_context::<Cms>();
    let mut list = use_resource(move || async move { Catalog::load(cms).await.map(Rc::new) });
    let mut installing = use_signal(|| None::<&'static str>);
    let mut receipt = use_signal(|| None::<Result<String, String>>);
    let mut registered = use_context::<Signal<Option<(String, u32)>>>();
    let mut filters = use_context::<Signal<Filters>>();
    use_effect(move || {
        if let Some((schema, version)) = registered.write().take() {
            filters.set(Filters {
                selected: format!("schema:{schema}"),
                ..Filters::default()
            });
            receipt.set(Some(Ok(format!("Registered {schema} · Version {version}"))));
        }
    });
    let mut install = move |name: &'static str, family: &'static str| {
        if installing().is_some() {
            return;
        }
        installing.set(Some(name));
        spawn(async move {
            let result = cms.write(name, json!({})).await;
            receipt.set(Some(match result {
                Ok(done) => {
                    list.restart();
                    let differing: Vec<_> = done["differing"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|id| id.as_str())
                        .collect();
                    let mut text = format!("{family} schemas are installed across this network.");
                    if !differing.is_empty() {
                        text += &format!(
                            " These differ from this build and stay as they are: {}.",
                            differing.join(", ")
                        );
                    }
                    Ok(text)
                }
                Err(error) => Err(error.message),
            }));
            installing.set(None);
        });
    };
    let mut actions = vec![
        ToolbarAction::new("New schema", ToolbarPriority::Primary, move || {
            cms.go(View::Designer {
                schema: String::new(),
                version: 0,
            });
        })
        .icon(Glyph::Plus)
        .variant(ButtonVariant::Primary),
        ToolbarAction::new("Refresh", ToolbarPriority::Secondary, move || {
            list.restart()
        })
        .icon(Glyph::Retry),
    ];
    for (name, family, label) in [
        (
            "schema.install_builtins",
            "Built-in",
            "Install built-in types",
        ),
        ("schema.install_packs", "Pack", "Install pack schemas"),
        (
            "schema.install_interactions",
            "Menu and NPC",
            "Install menu and NPC schemas",
        ),
        (
            "schema.install_gameplay",
            "Game and network",
            "Install game, kit and network schemas",
        ),
    ] {
        if cms.can(name) {
            actions.push(
                ToolbarAction::new(label, ToolbarPriority::Tertiary, move || {
                    install(name, family)
                })
                .disabled(!cms.connected() || installing().is_some())
                .pending((installing() == Some(name)).then(|| "Installing".to_owned())),
            );
        }
    }
    let value = list.read();
    rsx! {
        section { class: "k-stack", aria_label: "Content explorer",
            div { class: "k-explorer-heading",
                h2 { "Content explorer" }
                Toolbar { label: "Explorer actions", actions }
            }
            match receipt() {
                Some(Ok(message)) => rsx! {
                    Banner { tone: AlertTone::Success, title: "Schema update", body: message,
                        on_dismiss: move |_| receipt.set(None) }
                },
                Some(Err(message)) => rsx! {
                    Banner { tone: AlertTone::Danger, title: "Installation failed", body: message }
                },
                None => rsx! {},
            }
            match value.as_ref() {
                None => rsx! {
                    p { role: "status", "Loading schemas and entries…" }
                    div { class: "k-stack", aria_busy: "true",
                        for _ in 0..5 { Skeleton {} }
                    }
                },
                Some(Err(e)) => rsx! {
                    EmptyState { title: "Cannot open the explorer", kind: EmptyKind::Unavailable,
                        guidance: e.message.clone(),
                        action: rsx! { Button { label: "Retry", on_press: move |_| list.restart() } }
                    }
                },
                Some(Ok(data)) if data.versions.is_empty() => rsx! {
                    EmptyState { title: "No schemas yet", kind: EmptyKind::FirstUse, illustration: true,
                        guidance: "Install the built-in types for messages, server listings, items, menus and more, or design a schema." }
                },
                Some(Ok(data)) => rsx! { Library { data: data.clone() } },
            }
        }
    }
}

#[component]
fn Library(data: Rc<Catalog>) -> Element {
    let cms = use_context::<Cms>();
    let mut filters = use_context::<Signal<Filters>>();
    let f = filters();
    let groups = data.groups(&f);
    let current = groups
        .iter()
        .flat_map(|group| std::iter::once(&group.item).chain(&group.children))
        .find(|row| row.id == f.selected)
        .or_else(|| groups.first().map(|g| &g.item));
    let selected = current.map(|row| row.id.clone()).unwrap_or_default();
    let rows = data.table_rows(&groups, &selected, cms.network, cms.env);
    let count = format_number(rows.len());
    let authors: BTreeSet<_> = data
        .entries
        .iter()
        .map(|row| &row.author)
        .filter(|s| !s.is_empty())
        .collect();
    let statuses = [
        "Draft",
        "In review",
        "Changes requested",
        "Approved",
        "Published",
    ];
    let activate = {
        let data = data.clone();
        move |selection: String| {
            if let Some(schema) = selection.strip_prefix("schema:") {
                if let Some(version) = data.versions.get(schema).and_then(|v| v.last()) {
                    cms.go(View::Designer {
                        schema: schema.into(),
                        version: *version,
                    });
                }
            } else if let Some(entry) = data.entries.iter().find(|row| row.selection() == selection)
            {
                cms.go(entry.edit());
            }
        }
    };
    rsx! {
        div { class: "k-filters",
            TextField { id: "kr-find", label: "Search content", icon: Glyph::Search, kind: TextKind::Search,
                placeholder: "Key, type, draft or dependency", value: f.search, clearable: true,
                on_edit: move |v| filters.write().search = v }
            Select { id: "kr-family", label: "Type", value: f.schema,
                options: std::iter::once(Choice::new("", "All schemas"))
                    .chain(data.versions.keys().map(|id| Choice::new(id, id))).collect(),
                on_select: move |v| filters.write().schema = v }
            Select { id: "kr-status", label: "Status", value: f.status,
                options: std::iter::once(Choice::new("", "All states"))
                    .chain(statuses.into_iter().map(|s| Choice::new(s,s))).collect(),
                on_select: move |v| filters.write().status = v }
            Select { id: "kr-author", label: "Author", value: f.author,
                options: std::iter::once(Choice::new("", "All authors"))
                    .chain(authors.into_iter().map(|s| Choice::new(s,s))).collect(),
                on_select: move |v| filters.write().author = v }
        }
        if groups.is_empty() {
            EmptyState { kind: EmptyKind::NoMatches, title: "No matching content",
                guidance: "Try a different entry key or clear the filters.",
                action: rsx! { Button { label: "Clear filters", on_press: move |_| filters.set(Filters::default()) } }
            }
        } else {
            div { class: "k-library",
                Card { title: "Schemas and entries",
                    tag: rsx! { Tag { label: "Generation {data.generation}", tone: TagTone::Pink } },
                    action: rsx! { span { class: "ui-caption", role: "status", "{count} entries" } },
                    div { class: "k-tree",
                        Tree { id: "kr-tree", label: "Schemas and entries", groups, selected: selected.clone(),
                            on_select: move |id| filters.write().selected = id, on_activate: activate }
                    }
                    p { class: "ui-field-help", "Use the arrow keys to navigate. Press Enter to open the selection." }
                }
                div { class: "k-stack",
                    if let Some(schema) = selected.strip_prefix("schema:") {
                        if let Some(versions) = data.versions.get(schema) {
                            Family { key: "{schema}", schema: schema.to_owned(), versions: versions.clone(), drafts: data.drafts.clone() }
                        }
                    } else if let Some(row) = data.entries.iter().find(|row| row.selection() == selected) {
                        Details { key: "{selected}", row: row.clone(), drafts: data.drafts.clone() }
                    }
                    DataTable {
                        id: "kr-entries", title: "Entries", primary: "Key", compact: true, shell_links: true,
                        columns: ["Status", "Type", "Author"].into_iter().map(|label| TableColumn {
                            label: label.to_owned(), numeric: false, secondary: label != "Status"
                        }).collect(),
                        rows: ReadState::Ready(rows), selection: TableSelection::Single,
                        on_intent: move |intent| {
                            if let TableIntent::Select { ids, selected: true } = intent
                                && let Some(id) = ids.into_iter().next()
                            {
                                filters.write().selected = id;
                            }
                        },
                        empty: rsx! { p { class: "ui-field-help", "No entries in these schemas." } }
                    }
                }
            }
        }
    }
}

#[component]
fn DraftTarget(drafts: Vec<Choice>, mut selected: Signal<String>) -> Element {
    let options = std::iter::once(Choice::new("", "New draft"))
        .chain(drafts)
        .collect();
    rsx! {
        Select { id: "kr-draft-target", label: "Save into", options, value: selected(),
            hint: "Only the original author can edit an existing draft.",
            on_select: move |s| selected.set(s) }
    }
}

#[component]
fn Family(schema: String, versions: BTreeSet<u32>, drafts: Vec<Choice>) -> Element {
    let cms = use_context::<Cms>();
    let latest = versions.last().copied().unwrap_or_default();
    let mut version = use_signal(|| latest);
    let family = schema.clone();
    let selected = use_signal(String::new);
    rsx! {
        Card { title: schema.clone(), tag: rsx! { Tag { label: "Schema", tone: TagTone::Blue } },
            footer: rsx! {
                if cms.can("draft.add") {
                    Button { label: "Create entry", icon: Glyph::Plus, variant: ButtonVariant::Game,
                        on_press: move |_| cms.go(View::Entry { schema: family.clone(), version: version(), id: String::new(), draft: selected() }) }
                }
                Button { label: "Evolve schema", on_press: move |_| cms.go(View::Designer { schema: schema.clone(), version: version() }) }
            },
            div { class: "k-stack",
                div { class: "k-grid",
                    Select { id: "kr-version", label: "Version", value: version().to_string(),
                        options: versions.into_iter().rev().map(|v| Choice::new(v.to_string(), format!("Version {v}"))).collect(),
                        on_select: move |value: String| { if let Ok(v) = value.parse() { version.set(v); } } }
                    if !drafts.is_empty() && cms.can("draft.add") {
                        DraftTarget { drafts, selected }
                    }
                }
                p { class: "ui-field-help", "Schema versions are shared across this network. Drafts apply to the selected environment." }
            }
        }
    }
}

#[component]
fn Details(row: Entry, drafts: Vec<Choice>) -> Element {
    let cms = use_context::<Cms>();
    let edit = row.edit();
    let draft = row.draft.clone();
    let review = matches!(edit, View::Review { .. });
    let selected = use_signal(String::new);
    rsx! {
        Card { title: row.pin.key.clone(),
            tag: rsx! {
                div { class: "ui-row",
                    {super::draft_tag(row.status)}
                    if row.delegated { Tag { label: "Agent proposal", tone: TagTone::Pink } }
                }
            },
            div { class: "kr-stack",
                p { "{row.pin.schema} v{row.pin.schema_version} · Revision {row.pin.revision}" }
                code { "{row.pin.id}" }
                if !row.author.is_empty() { p { "Author " code { "{row.author}" } } }
                if !draft.is_empty() { p { "Draft · {row.name}" } }
                if !row.pin.dependencies.is_empty() {
                    details { class: "ui-disclosure",
                        summary { "References ({row.pin.dependencies.len()})" }
                        for edge in &row.pin.dependencies { p { code { "{edge.id}" } } }
                    }
                }
                if draft.is_empty() {
                    p { class: "ui-field-help", "Edits start from the latest network revision. The published pin stays live until release." }
                    if !drafts.is_empty() && cms.can("draft.patch") {
                        DraftTarget { drafts, selected }
                    }
                }
                div { class: "ui-row",
                    if !review {
                        Button { label: "Open entry", variant: ButtonVariant::Primary, on_press: move |_| {
                            let mut view = edit.clone();
                            if let View::Entry { draft, .. } = &mut view && draft.is_empty() {
                                *draft = selected();
                            }
                            cms.go(view);
                        } }
                    }
                    if !draft.is_empty() {
                        Button { label: "Review draft", on_press: move |_| cms.go(View::Review { draft: draft.clone() }) }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_combines_dependency_type_lifecycle_and_authorship() {
        let catalog = Catalog {
            versions: BTreeMap::from([
                ("game.menu".into(), BTreeSet::from([1, 2])),
                ("game.icon".into(), BTreeSet::from([1])),
            ]),
            entries: vec![Entry {
                pin: Pin {
                    id: "menu".into(),
                    key: "hub:menu".into(),
                    revision: 1,
                    schema: "game.menu".into(),
                    schema_version: 2,
                    dependencies: vec![Edge { id: "icon".into() }],
                    tombstone: false,
                },
                author: "author".into(),
                status: "In review",
                draft: "draft".into(),
                name: "Buttons".into(),
                delegated: false,
            }],
            keys: BTreeMap::from([("icon".into(), "hub:badge".into())]),
            ..Catalog::default()
        };
        let mut f = Filters {
            search: "BADGE".into(),
            schema: "game.menu".into(),
            author: "author".into(),
            status: "In review".into(),
            selected: String::new(),
        };
        let groups = catalog.groups(&f);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].children[0].label, "hub:menu");
        f.author = "someone else".into();
        assert!(catalog.groups(&f).is_empty());
        f.author.clear();
        f.status = "Published".into();
        assert!(catalog.groups(&f).is_empty());
        f.status.clear();
        f.schema = "game.icon".into();
        assert!(catalog.groups(&f).is_empty());
        assert_eq!(catalog.groups(&Filters::default()).len(), 2);
    }
}
