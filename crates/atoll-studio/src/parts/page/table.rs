use std::collections::BTreeMap;

use atoll_part::page::{Block, Column};
use atoll_types::ContentId;
use atoll_ui::{Choice, DataTable, ReadState, TableCell, TableColumn, TableRow};
use dioxus::prelude::*;
use serde_json::Value;

use super::data::{field, text};
use crate::{Route, kraken::words};

/// The entries that can stand in a column, by the field of that column.
pub(super) type Held<'a> = BTreeMap<&'a str, &'a [Choice]>;

/// The name of the entry in a cell. One that is gone has none any more.
fn entry(held: &Held<'_>, row: &Value, column: &Column) -> Option<String> {
    let known = held.get(column.field.as_str())?;
    let id = field(row, &column.field)?.as_str()?;
    let found = known.iter().find(|own| own.id == id);
    Some(found.map_or_else(|| "Removed".to_owned(), |own| words(&own.label)))
}

/// The editor of the entry in the first cell.
fn editor(route: &Route, held: &Held<'_>, row: &Value, first: &Column) -> Option<Route> {
    let Route::PartPage {
        network,
        environment,
        ..
    } = route
    else {
        return None;
    };
    let id = field(row, &first.field)?.as_str()?;
    let known = held.get(first.field.as_str())?;
    known.iter().find(|own| own.id == id)?;
    let network = network.as_deref().and_then(|id| id.parse().ok());
    let environment = environment.as_deref().unwrap_or("dev");
    Some(Route::content_of(network, environment, id))
}

/// Only Kraken resource handles travel through browser history. In particular
/// the part cannot supply an href, a network, or a redirect in a table cell.
pub(super) fn select(route: &Route, row: &Value) -> Option<Route> {
    let mut next = route.clone();
    let Route::PartPage {
        entry,
        revision,
        draft,
        expected,
        ..
    } = &mut next
    else {
        return None;
    };
    if let Some(id) = row["draft_id"].as_str() {
        *draft = Some(id.parse::<super::DraftId>().ok()?.to_string());
        *expected = Some(row["edit_version"].as_u64()?.to_string());
        // A new entry has no published row yet. A single proposed entry
        // selects it without asking the author to type its ID.
        if let Some([change]) = row["changes"].as_array().map(Vec::as_slice)
            && let Some(id) = change["id"]
                .as_str()
                .and_then(|id| id.parse::<ContentId>().ok())
        {
            *entry = Some(id.to_string());
            *revision = None;
        }
    } else {
        *entry = Some(row["id"].as_str()?.parse::<ContentId>().ok()?.to_string());
        *revision = row["revision"].as_u64().map(|n| n.to_string());
    }
    Some(next)
}

pub(super) fn cell(value: Option<&Value>) -> TableCell {
    match value {
        None => TableCell::Unavailable,
        Some(Value::Number(n)) if n.as_f64().is_some() => {
            TableCell::Number(n.as_f64().unwrap_or_default(), n.to_string())
        }
        Some(value) => TableCell::Text(text(value)),
    }
}

pub(super) fn render(
    route: &Route,
    block: &Block,
    rows: &Value,
    columns: &[Column],
    held: &Held<'_>,
    empty: &str,
) -> Element {
    let (Some(rows), Some((first, rest))) = (rows.as_array(), columns.split_first()) else {
        return rsx! { p { role:"alert", "{block.label} needs a list of rows and at least one column." } };
    };
    let missing = columns
        .iter()
        .find(|column| rows.iter().any(|row| field(row, &column.field).is_none()));
    let records = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let target = editor(route, held, row, first).or_else(|| select(route, row));
            TableRow {
                id: i.to_string(),
                label: entry(held, row, first)
                    .or_else(|| field(row, &first.field).map(text))
                    .unwrap_or_else(|| "Unavailable".into()),
                href: target.as_ref().map(ToString::to_string).unwrap_or_default(),
                selected: target.as_ref() == Some(route),
                actions: vec![],
                cells: rest
                    .iter()
                    .map(|column| match entry(held, row, column) {
                        Some(name) => TableCell::Text(name),
                        None => cell(field(row, &column.field)),
                    })
                    .collect(),
            }
        })
        .collect::<Vec<_>>();
    let headings = rest
        .iter()
        .enumerate()
        .map(|(i, column)| TableColumn {
            label: column.label.clone(),
            secondary: i > 0,
            numeric: rows
                .iter()
                .any(|row| field(row, &column.field).is_some_and(Value::is_number)),
        })
        .collect::<Vec<_>>();
    rsx! {
        if let Some(column) = missing {
            p { role:"alert", "Some rows have no field called {column.field}." }
        }
        DataTable { id:format!("part-table-{}", block.id), title:block.label.clone(),
            primary:first.label.clone(), columns:headings, rows:ReadState::Ready(records), shell_links:true,
            empty:rsx! { p { "{empty}" } }, on_intent:move |_| {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_resource_handle_can_change_the_selection() {
        let route = "/parts/test".parse::<Route>().unwrap();
        let id = ContentId::generate();
        assert!(select(&route, &json!({"id":"javascript:alert(1)"})).is_none());
        assert!(
            select(
                &route,
                &json!({"draft_id":"drf_zzzzzzzzzzzzzzzzzzzzzzzzzz","edit_version":1})
            )
            .is_none()
        );
        let next = select(
            &route,
            &json!({"id":id,"revision":3,"href":"https://example.org"}),
        )
        .unwrap();
        assert!(next.to_string().contains(&id.to_string()));
        assert!(!next.to_string().contains("example.org"));
        let selected = select(
            &next,
            &json!({"draft_id":"drf_01J00000000000000000000001","edit_version":6}),
        )
        .unwrap();
        let values = super::super::data::Snapshot::from_route(&selected);
        assert_eq!(values.value("selection.id").unwrap(), &json!(id));
        assert_eq!(values.value("selection.edit_version").unwrap(), 6);
        assert_eq!(values.value("selection.revision").unwrap(), 3);
    }
}
