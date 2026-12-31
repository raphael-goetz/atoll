//! The entries of one type on a page outside Content, each with its state and
//! the way to its editor. A part adds numbers of its own to every row.
use std::collections::BTreeMap;

use atoll_types::NetworkId;
use atoll_ui::{
    Button, ButtonVariant, DataTable, EmptyKind, EmptyState, Glyph, ReadState, TableCell,
    TableColumn, TableRow, page::Waiting,
};
use dioxus::prelude::*;

use super::{Cms, Environments, View, explorer, names};
use crate::{instances::failure, workspace::Session};

/// One entry with the version that somebody would edit next.
pub(super) struct Listed {
    pub id: String,
    pub name: String,
    pub state: &'static str,
    pub open: View,
}

/// Every entry of the type, published or only saved, and the version of the
/// type for a new one.
#[derive(Default)]
pub(super) struct Shelf {
    pub entries: Vec<Listed>,
    pub newest: Option<u32>,
}

#[component]
pub(crate) fn EntryTable(
    id: String,
    title: String,
    network: NetworkId,
    environment: String,
    schema: String,
    /// Heading of the names.
    primary: String,
    columns: Vec<TableColumn>,
    /// The other cells of a row, by its entry.
    cells: BTreeMap<String, Vec<TableCell>>,
    /// The cells of an entry that the part says nothing about.
    nothing: Vec<TableCell>,
    empty: String,
) -> Element {
    let session = use_context::<Session>();
    let nav = use_navigator();
    let envs = use_signal(|| Environments::from([]));
    let env = use_hook(|| CopyValue::new(environment));
    let cms = Cms {
        session,
        network,
        env,
        envs: envs.into(),
        nav,
    };
    let wanted = schema.clone();
    let mut shelf = use_resource(move || {
        let schema = wanted.clone();
        async move { explorer::shelf(cms, &schema).await }
    });
    let kind = super::kind_name(&schema);
    let read = shelf.read();
    let shown = match read.as_ref() {
        None => return rsx! { Waiting { what: names::plural(&schema).to_lowercase() } },
        Some(Err(problem)) => {
            return rsx! {
                p { role: "alert", {failure(problem)} }
                Button { label: "Try again", on_press: move |_| shelf.restart() }
            };
        }
        Some(Ok(shown)) => shown,
    };
    let new = shown
        .newest
        .filter(|_| cms.can("draft.add") && cms.can("draft.create"))
        .map(|version| {
            let view = View::New {
                schema: schema.clone(),
                version,
            };
            let href = view.route(Some(network), env).to_string();
            rsx! {
                Button { id: "{id}-new", label: "New {kind}", icon: Glyph::Plus,
                    variant: ButtonVariant::Secondary, href, shell_link: true }
            }
        });
    if shown.entries.is_empty() {
        return rsx! {
            EmptyState { kind: EmptyKind::FirstUse, title: "No {names::plural(&schema).to_lowercase()} yet",
                guidance: empty, action: new }
        };
    }
    let rows = shown.entries.iter().map(|entry| TableRow {
        id: entry.id.clone(),
        label: entry.name.clone(),
        href: entry.open.route(Some(network), env).to_string(),
        selected: false,
        actions: vec![],
        cells: [TableCell::Text(entry.state.into())]
            .into_iter()
            .chain(cells.get(&entry.id).unwrap_or(&nothing).iter().cloned())
            .collect(),
    });
    let state = TableColumn {
        label: "State".into(),
        numeric: false,
        secondary: false,
    };
    let columns = [state].into_iter().chain(columns).collect::<Vec<_>>();
    rsx! {
        div { class: "ui-row", {new} }
        DataTable { id, title, primary, columns, rows: ReadState::Ready(rows.collect()),
            shell_links: true, on_intent: move |_| {} }
    }
}
