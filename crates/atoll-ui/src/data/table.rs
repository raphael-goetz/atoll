use std::cmp::Ordering;

use dioxus::prelude::*;

use super::{EmptyKind, EmptyState, Skeleton, Status, StatusPill, format_number};
use crate::{
    Button, ButtonVariant, ControlSize, Glyph, Icon, ReadState, Toolbar, ToolbarAction,
    ToolbarPriority, focus_id,
};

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
    /// A sortable quantity and its display value. Plain numbers receive grouping.
    Number(f64, String),
    /// A marked operational state.
    Status(Status),
    /// A missing value is never a measured zero.
    Unavailable,
}

impl TableCell {
    fn render(&self) -> Element {
        match self {
            Self::Text(text) => rsx! { "{text}" },
            Self::Number(_, text) => rsx! { {format_number(text)} },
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
    /// Internal destination, or an empty string for a plain row heading.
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
    fn saved(value: usize, columns: usize) -> Option<Self> {
        let column = value / 2;
        (column <= columns).then_some(Self {
            column,
            descending: value % 2 == 1,
        })
    }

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
///
/// Pass the full result set. The default page holds 25 rows. `page_size` is
/// clamped to at least one. Supply a zero-based `page` to control navigation
/// or omit it for local state. `on_page_change` receives requested page indices,
/// including a return to the first page when the user changes the sort.
/// Enable `shell_links` for internal routes handled by [`crate::ShellNavigation`].
/// Modified clicks and links outside a shell keep their native behavior.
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
    #[props(default = PAGE_SIZE)] page_size: usize,
    page: Option<usize>,
    on_page_change: Option<EventHandler<usize>>,
    #[props(default)] shell_links: bool,
) -> Element {
    let navigate = shell_links
        .then(try_consume_context::<crate::ShellNavigation>)
        .flatten();
    let preference =
        try_consume_context::<crate::preferences::Preferences>().and_then(|prefs| prefs.table(&id));
    let mut sort = use_signal(|| {
        preference
            .and_then(|key| crate::preferences::read("sort", key))
            .and_then(|value| TableSort::saved(value, columns.len()))
            .or(initial_sort)
    });
    let mut local_page = use_signal(|| 0usize);
    let mut focused_row = use_signal(|| None::<String>);
    let mut previous = use_signal(Vec::<String>::new);
    let loading = matches!(rows, ReadState::Loading);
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
    let page_size = page_size.max(1);
    let last = count.saturating_sub(1) / page_size;
    let requested = page.unwrap_or(local_page());
    let current = requested.min(last);
    let start = current * page_size;
    let end = start.saturating_add(page_size).min(count);
    let mut change_page = move |next: usize| {
        if next != requested {
            if page.is_none() {
                local_page.set(next);
            }
            if let Some(handler) = on_page_change {
                handler.call(next);
            }
        }
    };
    let mut sort_by = move |column| {
        let next = TableSort::toggle(sorting, column);
        if let Some(key) = preference {
            crate::preferences::write("sort", key, column * 2 + usize::from(next.descending));
        }
        sort.set(Some(next));
        change_page(0);
    };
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
    let status = sorting.map(|s| format!("{} · {}", headings[s.column], s.direction()));
    let page_ids = ids.clone();
    let has_details = columns.iter().any(|column| column.secondary);
    let updates = (pending_rows > 0).then(|| {
        ToolbarAction::new(
            format!("Show new rows ({})", format_number(pending_rows)),
            ToolbarPriority::Primary,
            move || on_intent.call(TableIntent::ShowNewRows),
        )
    });
    rsx! {
        section { class: "ui-data-table", "data-compact": "{compact}",
            div { class: "ui-data-toolbar",
                div { class: "ui-row",
                    h3 { id: "{id}-title", class: "ui-data-heading", tabindex: "-1", "{title}" }
                    if loading {
                        span { class: "ui-data-caption ui-loading", role: "status", "Loading rows…" }
                    }
                    if let ReadState::Stale { last_updated, .. } = &rows {
                        span { role: "status", title: last_updated.clone(),
                            StatusPill { status: Status::Stale }
                            " Showing the last rows we could load."
                        }
                    }
                }
                if filters.is_some() || updates.is_some() {
                    Toolbar { label: "{title} records", actions: updates.into_iter().collect::<Vec<_>>(),
                        {filters}
                    }
                }
            }
            if has_details && count > 0 {
                details { class: "ui-row-details",
                    summary {
                        if let Some(order) = sorting {
                            "Sort by {headings[order.column]} · {order.direction()}"
                        } else {
                            "Sort by column"
                        }
                    }
                    Toolbar { label: "Sort {title}",
                        actions: headings.iter().enumerate().map(|(i, label)| {
                            ToolbarAction::new(format!("{label} · {}", TableSort::toggle(sorting, i).direction()),
                                ToolbarPriority::for_index(i), move || sort_by(i))
                        }).collect::<Vec<_>>()
                    }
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
                                        input { id: "{id}-select-page", class: "ui-check", r#type: "checkbox", checked: all_selected, disabled: visible.is_empty(),
                                            "data-mixed": "{mixed}",
                                            aria_checked: mixed.then_some("mixed"),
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
                                    button { r#type: "button", class: "ui-sort", disabled: loading,
                                        onclick: move |_| sort_by(i),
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
                                                class: "ui-check",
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
                                        if row.href.is_empty() {
                                            span { id: "{id}-link-{row.id}", tabindex: "-1", "{row.label}" }
                                        } else {
                                            a { id: "{id}-link-{row.id}", href: "{row.href}",
                                                onclick: {
                                                    let href = row.href.clone();
                                                    move |event| { crate::shell::follow(event, &href, navigate); }
                                                },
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
                                        td { key: "{i}", "data-secondary": "{column.secondary}",
                                            "data-numeric": "{column.numeric || matches!(row.cell(i), TableCell::Number(..))}",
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
            if last > 0 {
                div { class: "ui-data-paging",
                    span { role: "status", "{format_number(start + 1)}–{format_number(end)} of {format_number(count)}" }
                    button { r#type: "button", aria_disabled: "{current == 0}",
                        onclick: move |_| if current > 0 { change_page(current - 1); }, "Previous" }
                    button { r#type: "button", aria_disabled: "{current == last}",
                        onclick: move |_| if current < last { change_page(current + 1); }, "Next" }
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

pub(crate) use CSS as TABLE_CSS;
pub(crate) const CSS: &str = r#"
/* Keep the table's intrinsic width inside the keyboard-scrollable region,
   even when this region is nested in an open details element. */
.ui-data-scroll {
    min-inline-size:0; inline-size:100%; max-inline-size:100%; contain:inline-size;
    max-block-size:54dvh; overflow:auto; position:relative; overscroll-behavior-inline:contain;
    padding:var(--space-1); scroll-padding-block-start:calc(var(--space-12) + 1em)
}
.ui-data-scroll table {inline-size:100%; min-inline-size:min-content; text-align:start; border-spacing:0; font-variant-numeric:tabular-nums}
.ui-data-scroll th,.ui-data-scroll td {text-align:start; padding-inline:var(--space-3); block-size:3.25rem; border-block-end:var(--stroke-hairline) solid var(--border)}
.ui-data-scroll thead th {
    position:sticky; inset-block-start:0; block-size:40px; z-index:var(--layer-sticky);
    background:var(--canvas); color:var(--muted); white-space:nowrap;
    font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none
}
.ui-data-scroll tbody tr {background:var(--canvas)}
.ui-data-scroll [data-numeric=true] {text-align:end}
.ui-data-scroll tbody [data-numeric=true],.ui-data-scroll tbody th > a,.ui-row-details dd,.ui-data-paging span {
    font:var(--type-body); font-variant-numeric:tabular-nums; letter-spacing:var(--tracking-body)
}
.ui-data-scroll tbody [data-numeric=true] {white-space:nowrap}
.ui-data-table {
    display:grid; grid-template-columns:minmax(0,1fr); min-inline-size:0; max-inline-size:100%;
    container:ui-records / inline-size; gap:var(--space-2); color:var(--text);
    align-content:start; overflow-wrap:anywhere
}
.ui-data-paging {display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2)}
:where(.ui-data-toolbar,.ui-data-paging) > * {max-inline-size:100%}
.ui-data-toolbar {display:grid; grid-template-columns:minmax(0,1fr); align-items:center; gap:var(--space-2); min-block-size:var(--layout-toolbar)}
.ui-data-toolbar .ui-toolbar {justify-content:flex-end}
@container ui-records (width < 48rem) {
    .ui-data-toolbar .ui-toolbar {justify-content:flex-start}
}
@container ui-records (width >= 48rem) {
    .ui-data-toolbar:has(.ui-toolbar) {grid-template-columns:minmax(0,1fr) minmax(0,1fr)}
}
.ui-data-toolbar .ui-data-caption {margin-inline-end:auto}
.ui-data-table .ui-data-scroll :is(td,th) {padding-block:0; overflow-wrap:normal}
.ui-data-table tbody th > a {max-inline-size:100%; color:var(--text); font-weight:600; text-decoration:none}
.ui-data-table tbody th > a:is(:hover,:focus-visible) {text-decoration:underline}
.ui-data-table .ui-data-scroll tr > :first-child {padding-inline-start:0}
.ui-data-table .ui-data-scroll tr > :last-child {padding-inline-end:0}
.ui-data-table[data-compact=true] tbody :is(td,th) {block-size:var(--size-md)}
.ui-data-table tbody th {font:var(--type-body); letter-spacing:var(--tracking-body)}
.ui-data-table tbody tr:has(a):not([data-selected=true]):is(:hover,:focus-within),
.ui-data-hover .ui-data-table tbody tr:first-child {background:var(--raised)}
.ui-data-table tbody tr[data-selected=true] {background:var(--selected)}
.ui-data-table tbody tr {transition:background-color var(--motion-fast) var(--ease-exit)}
.ui-data-table tbody tr:hover {transition-timing-function:var(--ease-standard)}
.ui-data-table .ui-sort {
    display:inline-flex; align-items:center; gap:var(--space-1); font:inherit; letter-spacing:inherit; text-transform:inherit;
    color:inherit; white-space:nowrap;
    text-align:inherit; text-decoration:none; text-underline-offset:3px
}
.ui-data-table [aria-sort] .ui-sort {color:var(--text)}
.ui-data-table .ui-sort:is(:hover,:focus-visible) {text-decoration:underline}
.ui-data-table .ui-sort:hover:enabled,.ui-data-hover [aria-sort] .ui-sort {color:var(--accent); background:var(--canvas)}
.ui-data-table .ui-sort:active:enabled,.ui-data-active [aria-sort] .ui-sort {background:var(--selected)}
.ui-data-table .ui-sort:disabled {color:var(--muted); text-decoration:none}
.ui-data-focus [aria-sort] .ui-sort {outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)}
.ui-data-table :is(.ui-row-selector,.ui-row-action) {inline-size:1%; text-align:center}
/* Share field controls' checked, mixed, disabled and keyboard states.
   The table owns the hit target on compact rows and coarse pointers. */
.ui-row-selector .ui-check {--control-height:var(--ui-target); vertical-align:middle}
@supports not ((position-area:bottom) and (anchor-scope:--ui-tip)) {
    .ui-row-action .ui-btn[data-square]::after {inset-inline-end:0}
}
.ui-row-menu:not([hidden]) {display:grid; min-inline-size:min(10rem,52cqi); gap:var(--space-2); padding:var(--space-2); background:var(--surface); border:var(--stroke-hairline) solid var(--border)}
.ui-data-paging {justify-content:flex-end; padding:var(--space-1); color:var(--muted); font:var(--type-code); letter-spacing:var(--tracking-code)}
.ui-data-paging span {margin-inline-end:auto}
.ui-data-paging button,.ui-row-details summary {
    font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none
}
.ui-data-paging button {padding-inline:var(--space-3); background:var(--raised); color:var(--text); border:var(--stroke-hairline) solid var(--border)}
.ui-data-paging button:hover:not([aria-disabled=true]) {border-color:var(--card-edge-hover,var(--text))}
.ui-data-paging button:active:not([aria-disabled=true]) {background:var(--selected)}
.ui-data-paging button[aria-disabled=true] {cursor:default; color:var(--muted); background:var(--canvas); border-color:var(--border)}
.ui-row-details {display:none}
.ui-row-details summary {cursor:pointer; color:var(--accent); inline-size:fit-content; max-inline-size:100%; padding-block:var(--space-1h)}
.ui-row-details dl {display:grid; gap:var(--space-1); padding-block-end:var(--space-2)}
.ui-row-details dt {color:var(--muted); font:var(--type-caption); letter-spacing:var(--tracking-caption)}
@container ui-records (width < 768px) {
    .ui-data-table [data-secondary=true] {display:none}
    .ui-row-details {display:block; margin-block:var(--space-1)}
    .ui-data-table .ui-data-scroll :is(td,th) {padding-inline:var(--space-2)}
}
@container ui-records (width < 400px) {
    .ui-data-table .ui-data-scroll :is(td,th) {padding-inline:var(--space-1)}
    .ui-data-table .ui-status-pill {gap:var(--space-1)}
}
@media (pointer:coarse) {
    .ui-data-table .ui-data-scroll :is(td,th) {block-size:calc(var(--size-lg) + var(--space-2))}
}
@media (forced-colors:active) {
    .ui-skeleton {border:var(--stroke-hairline) solid GrayText}
    .ui-data-table [data-selected=true] {outline:var(--stroke-hairline) solid Highlight; outline-offset:calc(-1 * var(--stroke-hairline))}
    .ui-data-paging button[aria-disabled=true] {color:GrayText}
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_sort_cannot_restore_an_absent_column() {
        assert_eq!(TableSort::saved(0, 0), Some(TableSort::default()));
        assert_eq!(
            TableSort::saved(3, 1),
            Some(TableSort {
                column: 1,
                descending: true
            })
        );
        assert!(TableSort::saved(3, 0).is_none());
        assert!(TableSort::saved(usize::MAX, 2).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn grouping_preserves_numeric_precision_and_leaves_text_cells_alone() {
        let html = dioxus::ssr::render_element(rsx! {
            span { {TableCell::Number(1234.5, "1234.50".into()).render()} }
            span { {TableCell::Number(2., "2 / 4".into()).render()} }
            span { {TableCell::Text("1234".into()).render()} }
        });
        assert!(html.contains(">1,234.50</span>"));
        assert!(html.contains(">2 / 4</span>"));
        assert!(html.contains(">1234</span>"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn selection_uses_named_native_inputs_and_shows_partial_pages() {
        let mut dom = VirtualDom::new(|| {
            let rows = ["Lobby", "Survival"].map(|label| TableRow {
                id: label.to_lowercase(),
                label: label.to_owned(),
                href: String::new(),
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
        assert!(html.contains("groups-link-lobby") && !html.contains("href=\"\""));
        assert_eq!(html.matches("class=\"ui-check\"").count(), 5);
        assert_eq!(html.matches("type=\"checkbox\"").count(), 3);
        assert_eq!(html.matches("type=\"radio\"").count(), 2);
        assert_eq!(html.matches("data-mixed=\"true\"").count(), 1);
        assert_eq!(html.matches("aria-checked=\"mixed\"").count(), 1);
        assert_eq!(html.matches("checked=true").count(), 2);
        assert_eq!(html.matches("aria-label=\"Select Survival\"").count(), 2);
        assert_eq!(html.matches("name=\"capacity-selection\"").count(), 2);
        assert_eq!(html.matches("data-selected=\"true\"").count(), 2);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn controlled_page_applies_sort_before_slicing_and_names_the_visible_selection() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                DataTable {
                    id: "shards", title: "Active shards", primary: "Shard ID",
                    columns: vec![TableColumn { label: "Players".into(), numeric: true, secondary: false }],
                    rows: ReadState::Ready([9, 1040, 12].map(|n| TableRow {
                        id: n.to_string(), label: format!("shard-{n}"), href: format!("#shard-{n}"),
                        cells: vec![TableCell::Number(n.into(), n.to_string())], selected: n == 9,
                        actions: vec![RowAction { id: "view".into(), label: "Inspect".into() }],
                    }).into()),
                    compact: true, selection: TableSelection::Multiple,
                    page: 10, page_size: 2, on_page_change: |_| {}, on_intent: |_| {},
                    initial_sort: TableSort { column: 1, descending: true },
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("<caption class=\"ui-sr-only\">Active shards</caption>"));
        assert!(html.contains("role=\"region\" aria-label=\"Active shards rows\" tabindex=\"0\""));
        assert!(html.contains("data-compact=\"true\""));
        assert_eq!(html.matches("aria-sort=").count(), 1);
        assert!(html.contains("aria-sort=\"descending\""));
        assert!(!html.contains("3 results"));
        assert!(html.contains("3–3 of 3"));
        assert_eq!(html.matches("scope=\"row\"").count(), 1);
        assert!(html.contains("aria-label=\"Actions for shard-9\""));
        assert!(html.contains("aria-label=\"Select all Active shards on this page\""));
        assert_eq!(html.matches("checked=true").count(), 2);
        assert!(html.contains("aria-disabled=\"false\">Previous"));
        assert!(html.contains("aria-disabled=\"true\">Next"));
    }

    #[test]
    fn stylesheet_includes_the_table_rules_once_and_keeps_interaction_states() {
        assert_eq!(crate::stylesheet().matches(CSS).count(), 1);
        for rule in [
            ".ui-data-scroll table",
            ".ui-data-scroll th",
            ".ui-data-scroll td",
            ".ui-data-scroll thead th",
            "position:sticky",
            "contain:inline-size",
            "overflow:auto",
            ".ui-data-scroll [data-numeric=true]",
            "font-variant-numeric:tabular-nums",
            ".ui-data-table {",
            ".ui-data-toolbar .ui-data-caption",
            ".ui-data-table tbody th > a",
            ".ui-data-table[data-compact=true]",
            "block-size:3.25rem",
            "tr:has(a)",
            "tbody tr[data-selected=true]",
            "tbody tr:hover",
            ".ui-sort:hover",
            ".ui-sort:active",
            ".ui-row-selector,.ui-row-action",
            ".ui-row-selector .ui-check {--control-height:var(--ui-target)",
            ".ui-row-action .ui-btn[data-square]::after",
            ".ui-row-menu:not([hidden])",
            ".ui-data-paging span",
            ".ui-data-paging button:hover",
            ".ui-data-paging button:active",
            ".ui-data-paging button[aria-disabled=true]",
            ".ui-row-details summary",
            ".ui-row-details dl",
            ".ui-row-details dt",
            ".ui-row-details dd",
            "@container ui-records (width < 768px)",
            "@container ui-records (width < 400px)",
            "[data-secondary=true]",
            ".ui-data-table .ui-status-pill",
            "@media (pointer:coarse)",
            "@media (forced-colors:active)",
            ".ui-skeleton {border:var(--stroke-hairline) solid GrayText}",
        ] {
            assert!(CSS.contains(rule), "missing table rule {rule}");
        }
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
