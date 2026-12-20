use std::cmp::Ordering;

use dioxus::prelude::*;

use super::{EmptyKind, EmptyState, Skeleton, Status, StatusPill};
use crate::{Button, ButtonVariant, ControlSize, Glyph, Icon, ReadState, focus_id};

const PAGE_SIZE: usize = 25;

/// A secondary column. Include measurement units in the heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableColumn {
    /// Visible heading.
    pub label: String,
    /// Right-align measurements.
    pub numeric: bool,
    /// Move to the primary cell's disclosure at narrow widths.
    pub secondary: bool,
}

/// Typed sort values avoid lexicographic sorting of formatted numbers.
#[derive(Clone, Debug, PartialEq)]
pub enum TableCell {
    /// Escaped plain text.
    Text(String),
    /// A sortable quantity and its locale-formatted display value.
    Number(f64, String),
    /// A marked operational state.
    Status(Status),
    /// A missing value is never a measured zero.
    Unavailable,
}

impl TableCell {
    fn render(&self) -> Element {
        match self {
            Self::Text(text) | Self::Number(_, text) => rsx! { "{text}" },
            Self::Status(status) => rsx! { StatusPill { status: *status } },
            Self::Unavailable => rsx! { "Unavailable" },
        }
    }

    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Number(a, _), Self::Number(b, _)) => a.total_cmp(b),
            (Self::Text(a), Self::Text(b)) => a.cmp(b),
            (Self::Status(a), Self::Status(b)) => a.cmp(b),
            (Self::Unavailable, Self::Unavailable) => Ordering::Equal,
            (Self::Unavailable, _) => Ordering::Greater,
            (_, Self::Unavailable) => Ordering::Less,
            (Self::Number(..), _) | (Self::Text(_), Self::Status(_)) => Ordering::Less,
            _ => Ordering::Greater,
        }
    }
}

/// A permitted row action. The owner performs any required scoped review.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowAction {
    /// Stable intent key.
    pub id: String,
    /// Visible action verb.
    pub label: String,
}

/// A keyed record. Give each row a stable HTML ID-safe key and an internal route.
#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    /// Unique within the table, independent of order.
    pub id: String,
    /// Primary link label.
    pub label: String,
    /// Destination of the primary link.
    pub href: String,
    /// Secondary cells in column order.
    pub cells: Vec<TableCell>,
    /// Current selection from the owning view.
    pub selected: bool,
    /// Only actions available to this viewer.
    pub actions: Vec<RowAction>,
}

impl TableRow {
    fn cell(&self, index: usize) -> &TableCell {
        self.cells.get(index).unwrap_or(&TableCell::Unavailable)
    }
}

/// Selection behavior for a table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableSelection {
    /// No selection controls.
    #[default]
    None,
    /// Radio group.
    Single,
    /// Per-row checkboxes and a visible-page checkbox.
    Multiple,
}

/// Events sent to the owner without mutating server state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableIntent {
    /// Set the supplied row IDs to the given selection state.
    Select {
        /// One row or the visible page.
        ids: Vec<String>,
        /// The requested selection state.
        selected: bool,
    },
    /// Open a row-specific operation.
    Action {
        /// Record identity.
        row: String,
        /// Operation identity.
        action: String,
    },
    /// Incorporate queued records.
    ShowNewRows,
    /// Clear the owning view's filters.
    ClearFilters,
    /// Retry this request.
    Retry,
}

/// Column zero is the link column, followed by the supplied columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TableSort {
    /// Zero-based index of the sorted column.
    pub column: usize,
    /// Reverse the comparison.
    pub descending: bool,
}

impl TableSort {
    fn direction(self) -> &'static str {
        if self.descending {
            "descending"
        } else {
            "ascending"
        }
    }

    fn compare(self, a: &TableRow, b: &TableRow) -> Ordering {
        let order = if self.column == 0 {
            a.label.cmp(&b.label)
        } else {
            a.cell(self.column - 1).compare(b.cell(self.column - 1))
        };
        if self.descending {
            order.reverse()
        } else {
            order
        }
    }

    fn toggle(previous: Option<Self>, column: usize) -> Self {
        Self {
            column,
            descending: previous.is_some_and(|s| s.column == column && !s.descending),
        }
    }
}

fn surviving_sibling<'a>(
    previous: &'a [String],
    current: &[String],
    focused: &str,
) -> Option<&'a str> {
    let index = previous.iter().position(|id| id == focused)?;
    previous[index + 1..]
        .iter()
        .chain(previous[..index].iter().rev())
        .find(|id| current.contains(id))
        .map(String::as_str)
}

/// A sortable, paged table. Keep newly arriving records outside `rows` until
/// `ShowNewRows` is requested. Arrow keys, Home and End move among row links.
/// Selection, filters and capabilities belong to the owning view.
#[component]
pub fn DataTable(
    id: String,
    title: String,
    primary: String,
    columns: Vec<TableColumn>,
    rows: ReadState<Vec<TableRow>>,
    on_intent: EventHandler<TableIntent>,
    #[props(default)] compact: bool,
    #[props(default)] selection: TableSelection,
    #[props(default)] filtered: bool,
    #[props(default)] pending_rows: usize,
    filters: Option<Element>,
    initial_sort: Option<TableSort>,
    empty: Option<Element>,
) -> Element {
    let mut sort = use_signal(|| initial_sort);
    let mut page = use_signal(|| 0usize);
    let mut focused_row = use_signal(|| None::<String>);
    let mut previous = use_signal(Vec::<String>::new);
    let loading = matches!(rows, ReadState::Loading);
    let has_response = matches!(
        rows,
        ReadState::Ready(_) | ReadState::Stale { .. } | ReadState::Empty
    );
    let mut records = match &rows {
        ReadState::Ready(data) | ReadState::Stale { data, .. } => data.iter().collect::<Vec<_>>(),
        _ => vec![],
    };
    let mut headings = vec![primary];
    headings.extend(columns.iter().map(|column| column.label.clone()));
    let sorting = sort().filter(|s| s.column < headings.len());
    if let Some(order) = sorting {
        records.sort_by(|a, b| order.compare(a, b));
    }
    let count = records.len();
    let has_actions = records.iter().any(|row| !row.actions.is_empty());
    let last = count.saturating_sub(1) / PAGE_SIZE;
    let current = page().min(last);
    let start = current * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(count);
    let visible = &records[start..end];
    let ids = visible.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
    let table_id = id.clone();
    // Capture focus before the DOM diff. A browser may dispatch focusout as it
    // removes the old row, before this post-render effect can move focus.
    let before_refresh = focused_row.peek().clone();
    use_effect(use_reactive((&ids,), move |(ids,)| {
        if let Some(row) = &before_refresh
            && !ids.contains(row)
        {
            let target = surviving_sibling(&previous.peek(), &ids, row).map_or_else(
                || format!("{table_id}-title"),
                |id| format!("{table_id}-link-{id}"),
            );
            focused_row.set(None);
            focus_id(&target);
        }
        previous.set(ids);
    }));
    let selected_count = visible.iter().filter(|row| row.selected).count();
    let all_selected = !visible.is_empty() && selected_count == visible.len();
    let mixed = selected_count > 0 && !all_selected;
    // Indeterminate is a DOM property. Keep the same visual state in the
    // static gallery, where no browser effects run.
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive(
        (&id, &selection, &mixed),
        |(id, selection, mixed)| {
            use wasm_bindgen::JsCast;
            if selection == TableSelection::Multiple
                && let Some(input) = web_sys::window()
                    .and_then(|window| window.document())
                    .and_then(|document| document.get_element_by_id(&format!("{id}-select-page")))
                    .and_then(|element| element.dyn_into::<web_sys::HtmlInputElement>().ok())
            {
                input.set_indeterminate(mixed);
            }
        },
    ));
    let selectable = selection != TableSelection::None;
    let span = headings.len() + usize::from(selectable) + usize::from(has_actions);
    let status = sorting.map(|s| {
        format!(
            "{} · {} · {count} results",
            headings[s.column],
            s.direction()
        )
    });
    let page_ids = ids.clone();
    let has_details = columns.iter().any(|column| column.secondary);
    rsx! {
        section { class: "ui-data-table", "data-compact": "{compact}",
            div { class: "ui-data-toolbar",
                h3 { id: "{id}-title", class: "ui-data-heading", tabindex: "-1", "{title}" }
                if has_response {
                    span { class: "ui-data-caption", "{count} results" }
                }
                if let ReadState::Stale { last_updated, .. } = &rows {
                    span { role: "status",
                        StatusPill { status: Status::Stale }
                        " Last updated {last_updated}"
                    }
                }
                {filters}
                if has_details && count > 0 {
                    details { class: "ui-row-details",
                        summary {
                            if let Some(order) = sorting {
                                "Sort by {headings[order.column]} · {order.direction()}"
                            } else {
                                "Sort by column"
                            }
                        }
                        div { class: "ui-row",
                            for (i, label) in headings.iter().enumerate() {
                                Button {
                                    key: "{i}", size: ControlSize::Small,
                                    label: format!("{label} · {}", TableSort::toggle(sorting, i).direction()),
                                    on_press: move |_| {
                                        sort.set(Some(TableSort::toggle(sorting, i)));
                                        page.set(0);
                                    },
                                }
                            }
                        }
                    }
                }
                if pending_rows > 0 {
                    Button { label: "Show new rows ({pending_rows})", size: ControlSize::Small,
                        on_press: move |_| on_intent.call(TableIntent::ShowNewRows) }
                }
            }
            div { class: "ui-sr-only", role: "status", {status} }
            div { class: "ui-data-scroll", role: "region", aria_label: "{title} rows", tabindex: "0",
                table { aria_busy: "{loading}",
                    caption { class: "ui-sr-only", "{title}" }
                    thead {
                        tr {
                            if selectable {
                                th { scope: "col", class: "ui-row-selector",
                                    if selection == TableSelection::Multiple {
                                        input { id: "{id}-select-page", r#type: "checkbox", checked: all_selected, disabled: visible.is_empty(),
                                            "data-mixed": "{mixed}",
                                            aria_label: "Select all {title} on this page",
                                            onchange: move |event| on_intent.call(TableIntent::Select { ids:page_ids.clone(), selected:event.checked() })
                                        }
                                    } else {
                                        span { class: "ui-sr-only", "Selection" }
                                    }
                                }
                            }
                            for (i, label) in headings.iter().enumerate() {
                                th {
                                    key: "{i}", scope:"col",
                                    "data-secondary": "{i > 0 && columns[i - 1].secondary}",
                                    "data-numeric": "{i > 0 && columns[i - 1].numeric}",
                                    aria_sort: sorting.filter(|s| s.column == i).map(TableSort::direction),
                                    button { r#type: "button", class: "ui-sort",
                                        onclick: move |_| {
                                            sort.set(Some(TableSort::toggle(sorting, i)));
                                            page.set(0);
                                        },
                                        "{label}"
                                        if let Some(order) = sorting.filter(|s| s.column == i) {
                                            Icon { glyph: if order.descending { Glyph::ArrowDown } else { Glyph::ArrowUp } }
                                        }
                                    }
                                }
                            }
                            if has_actions {
                                th { scope:"col", class: "ui-row-action", span { class: "ui-sr-only", "Actions" } }
                            }
                        }
                    }
                    tbody {
                        if loading {
                            for i in 0..5 {
                                tr { key: "{i}", td { colspan: "{span}", Skeleton {} } }
                            }
                        } else if count == 0 {
                            tr { td { colspan: "{span}",
                                if let ReadState::Failed { message } = &rows {
                                    EmptyState { kind: EmptyKind::Unavailable, title: "Data unavailable",
                                        guidance: message.clone(), compact: true,
                                        action: rsx! { Button { label: "Retry", on_press: move |_| on_intent.call(TableIntent::Retry) } }
                                    }
                                } else if filtered {
                                    EmptyState { kind: EmptyKind::NoMatches, title: "No matches",
                                        guidance: "Try a different filter.", compact: true,
                                        action: rsx! { Button { label: "Clear filters", on_press: move |_| on_intent.call(TableIntent::ClearFilters) } }
                                    }
                                } else if let Some(empty) = empty {
                                    {empty}
                                } else {
                                    EmptyState { kind: EmptyKind::FirstUse, title: "No records yet",
                                        guidance: "New records will appear here.", compact: true }
                                }
                            } }
                        } else {
                            for (index, row) in visible.iter().enumerate() {
                                tr { key: "{row.id}", "data-selected": "{selectable && row.selected}",
                                    onfocusin: {
                                        let key = row.id.clone();
                                        move |_| focused_row.set(Some(key.clone()))
                                    },
                                    onfocusout: move |_| focused_row.set(None),
                                    if selectable {
                                        td { class: "ui-row-selector",
                                            input {
                                                r#type: if selection == TableSelection::Single { "radio" } else { "checkbox" },
                                                name: "{id}-selection", value: "{row.id}", aria_label: "Select {row.label}",
                                                checked: row.selected,
                                                onchange: {
                                                    let key = row.id.clone();
                                                    move |event| on_intent.call(TableIntent::Select {
                                                        ids: vec![key.clone()],
                                                        selected: selection == TableSelection::Single || event.checked()
                                                    })
                                                }
                                            }
                                        }
                                    }
                                    th { scope:"row",
                                        a { id: "{id}-link-{row.id}", href: "{row.href}",
                                            onkeydown: {
                                                let id = id.clone();
                                                let ids = ids.clone();
                                                move |event: KeyboardEvent| {
                                                    if !event.default_action_enabled() || event.is_composing() || !event.modifiers().is_empty() { return; }
                                                    let target = match event.key() {
                                                        Key::ArrowUp => index.saturating_sub(1),
                                                        Key::ArrowDown => (index + 1).min(ids.len() - 1),
                                                        Key::Home => 0,
                                                        Key::End => ids.len() - 1,
                                                        _ => return,
                                                    };
                                                    event.prevent_default();
                                                    event.stop_propagation();
                                                    focus_id(&format!("{id}-link-{}", ids[target]));
                                                }
                                            },
                                            "{row.label}"
                                        }
                                        if has_details {
                                            details { class: "ui-row-details",
                                                summary { "Details" span { class:"ui-sr-only", " for {row.label}" } }
                                                dl {
                                                    for (i, column) in columns.iter().enumerate().filter(|(_, c)| c.secondary) {
                                                        dt { "{column.label}" }
                                                        dd { {row.cell(i).render()} }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    for (i, column) in columns.iter().enumerate() {
                                        td { key: "{i}", "data-secondary": "{column.secondary}", "data-numeric": "{column.numeric}",
                                            {row.cell(i).render()}
                                        }
                                    }
                                    if has_actions {
                                        td { class: "ui-row-action",
                                            if !row.actions.is_empty() {
                                                RowMenu {
                                                    id: "{id}-actions-{row.id}", row: row.id.clone(),
                                                    label: row.label.clone(), actions: row.actions.clone(), on_intent,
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
            if count > 0 {
                div { class: "ui-data-paging",
                    span { role: "status", "{start + 1}–{end} of {count}" }
                    button { r#type: "button", aria_disabled: "{current == 0}",
                        onclick: move |_| if current > 0 { page.set(current - 1); }, "Previous" }
                    button { r#type: "button", aria_disabled: "{current == last}",
                        onclick: move |_| if current < last { page.set(current + 1); }, "Next" }
                }
            }
        }
    }
}

#[component]
pub(super) fn RowMenu(
    id: String,
    row: String,
    label: String,
    actions: Vec<RowAction>,
    on_intent: EventHandler<TableIntent>,
    #[props(default)] initially_expanded: bool,
) -> Element {
    let mut expanded = use_signal(|| initially_expanded);
    let trigger = format!("{id}-trigger");
    let escape_target = trigger.clone();
    rsx! {
        div {
            onkeydown: move |event| {
                if expanded() && event.default_action_enabled() && !event.is_composing() && event.key() == Key::Escape {
                    event.stop_propagation();
                    event.prevent_default();
                    expanded.set(false);
                    focus_id(&escape_target);
                }
            },
            Button { id: trigger.clone(), label:"Actions for {label}", size: ControlSize::Small, icon_only:true,
                icon:Glyph::More, variant:ButtonVariant::Quiet, expanded:expanded(), controls:id.clone(),
                on_press:move |_| expanded.toggle() }
            div { id, role:"group", aria_label:"Actions for {label}", class:"ui-row-menu", hidden: !expanded(),
                if expanded() {
                    for action in &actions {
                        Button { key:"{action.id}", label:action.label.clone(), size:ControlSize::Small,
                            on_press: {
                                let action = action.id.clone();
                                let row = row.clone();
                                let trigger = trigger.clone();
                                move |_| {
                                    expanded.set(false);
                                    focus_id(&trigger);
                                    on_intent.call(TableIntent::Action { row:row.clone(), action:action.clone() });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn selection_uses_named_native_inputs_and_shows_partial_pages() {
        let mut dom = VirtualDom::new(|| {
            let rows = ["Lobby", "Survival"].map(|label| TableRow {
                id: label.to_lowercase(),
                label: label.to_owned(),
                href: format!("#{label}"),
                cells: vec![],
                selected: label == "Survival",
                actions: vec![],
            });
            rsx! {
                DataTable {
                    id: "groups", title: "Groups", primary: "Name", columns: vec![],
                    selection: TableSelection::Multiple, rows: ReadState::Ready(rows.to_vec()), on_intent: |_| {},
                }
                DataTable {
                    id: "capacity", title: "Capacity", primary: "Name", columns: vec![],
                    selection: TableSelection::Single, rows: ReadState::Ready(rows.to_vec()), on_intent: |_| {},
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert_eq!(html.matches("type=\"checkbox\"").count(), 3);
        assert_eq!(html.matches("type=\"radio\"").count(), 2);
        assert_eq!(html.matches("data-mixed=\"true\"").count(), 1);
        assert_eq!(html.matches("aria-label=\"Select Survival\"").count(), 2);
        assert_eq!(html.matches("name=\"capacity-selection\"").count(), 2);
        assert_eq!(html.matches("data-selected=\"true\"").count(), 2);
    }

    #[test]
    fn sort_uses_numbers_and_keeps_equal_rows_in_source_order() {
        let mut rows = [("a", 9.0), ("b", 12.0), ("c", 9.0)].map(|(id, n)| TableRow {
            id: id.into(),
            label: id.into(),
            href: format!("#{id}"),
            cells: vec![TableCell::Number(n, n.to_string())],
            selected: false,
            actions: vec![],
        });
        let asc = TableSort::toggle(None, 1);
        rows.sort_by(|a, b| asc.compare(a, b));
        assert_eq!(rows.each_ref().map(|row| row.id.as_str()), ["a", "c", "b"]);
        let desc = TableSort::toggle(Some(asc), 1);
        rows.sort_by(|a, b| desc.compare(a, b));
        assert_eq!(rows.each_ref().map(|row| row.id.as_str()), ["b", "a", "c"]);
        assert!(!TableSort::toggle(Some(desc), 0).descending);
    }

    #[test]
    fn focus_prefers_surviving_successors_then_predecessors() {
        let previous = ["a", "b", "c", "d"].map(String::from);
        assert_eq!(
            surviving_sibling(&previous, &["a".into(), "d".into()], "b"),
            Some("d")
        );
        assert_eq!(surviving_sibling(&previous, &["a".into()], "b"), Some("a"));
        assert_eq!(surviving_sibling(&previous, &[], "b"), None);
    }
}
