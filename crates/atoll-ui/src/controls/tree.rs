//! Two-level, single-selection explorer with a single tab stop.

use std::collections::BTreeSet;

use super::*;

/// A row in a grouped explorer. IDs must be unique across the whole tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeItem {
    /// Opaque value returned to the owner.
    pub id: String,
    /// Primary accessible label.
    pub label: String,
    /// Optional context such as a revision or a count.
    pub detail: String,
}

/// A named, independently selectable group and its leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeGroup {
    /// Group selection.
    pub item: TreeItem,
    /// Ordered children.
    pub children: Vec<TreeItem>,
}

struct Row<'a> {
    item: &'a TreeItem,
    parent: Option<usize>,
    open: Option<bool>,
    position: usize,
    size: usize,
}

fn visible<'a>(groups: &'a [TreeGroup], closed: &BTreeSet<String>) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    for (i, group) in groups.iter().enumerate() {
        let parent = rows.len();
        let open = (!group.children.is_empty()).then(|| !closed.contains(&group.item.id));
        rows.push(Row {
            item: &group.item,
            parent: None,
            open,
            position: i + 1,
            size: groups.len(),
        });
        if open == Some(true) {
            rows.extend(group.children.iter().enumerate().map(|(j, item)| Row {
                item,
                parent: Some(parent),
                open: None,
                position: j + 1,
                size: group.children.len(),
            }));
        }
    }
    rows
}

#[derive(Debug, PartialEq)]
enum Action {
    Focus(usize),
    Toggle,
    Activate,
}

fn navigate(rows: &[Row<'_>], index: usize, key: Key) -> Option<Action> {
    let row = rows.get(index)?;
    Some(match key {
        Key::ArrowUp => Action::Focus(index.saturating_sub(1)),
        Key::ArrowDown => Action::Focus((index + 1).min(rows.len() - 1)),
        Key::Home => Action::Focus(0),
        Key::End => Action::Focus(rows.len() - 1),
        Key::ArrowRight if row.open == Some(false) => Action::Toggle,
        Key::ArrowRight if row.open == Some(true) => Action::Focus(index + 1),
        Key::ArrowLeft if row.open == Some(true) => Action::Toggle,
        Key::ArrowLeft => Action::Focus(row.parent?),
        Key::Enter => Action::Activate,
        Key::Character(s) if s == " " && row.open.is_some() => Action::Toggle,
        Key::Character(s) if s == " " => Action::Activate,
        _ => return None,
    })
}

/// Select with the arrow keys or a click. Left and Right collapse and expand
/// groups. Enter activates the selected record. The owner supplies a separate
/// visible action for touch users and a fallback selection after filtering.
#[component]
pub fn Tree(
    id: String,
    label: String,
    groups: Vec<TreeGroup>,
    selected: String,
    on_select: EventHandler<String>,
    on_activate: EventHandler<String>,
) -> Element {
    let mut closed = use_signal(BTreeSet::<String>::new);
    let mut toggle = move |name: String| {
        let mut set = closed.write();
        if !set.remove(&name) {
            set.insert(name);
        }
    };
    let rows = visible(&groups, &closed.read());
    let active = rows
        .iter()
        .position(|row| row.item.id == selected)
        .unwrap_or_default();
    let prefix = id.clone();
    let keyboard = groups.clone();
    let on_key = move |event: KeyboardEvent| {
        if !owns_key(&event) {
            return;
        }
        let rows = visible(&keyboard, &closed.peek());
        let Some(action) = navigate(&rows, active, event.key()) else {
            return;
        };
        event.prevent_default();
        match action {
            Action::Focus(i) => {
                on_select.call(rows[i].item.id.clone());
                focus(&format!("{prefix}-{i}"));
            }
            Action::Toggle => toggle(rows[active].item.id.clone()),
            Action::Activate => on_activate.call(rows[active].item.id.clone()),
        }
    };
    rsx! {
        div { class: "ui-tree", role: "tree", aria_label: label, onkeydown: on_key,
            for (i, row) in rows.iter().enumerate() {
                div {
                    key: "{row.item.id}", id: "{id}-{i}", role: "treeitem",
                    aria_level: if row.parent.is_none() { "1" } else { "2" },
                    aria_posinset: "{row.position}", aria_setsize: "{row.size}",
                    aria_expanded: row.open.map(|v| v.to_string()),
                    aria_selected: if i == active { "true" } else { "false" },
                    tabindex: if i == active { "0" } else { "-1" },
                    onclick: {
                        let name = row.item.id.clone();
                        let branch = row.open.is_some();
                        let target = format!("{id}-{i}");
                        move |_| {
                            on_select.call(name.clone());
                            if branch { toggle(name.clone()); }
                            focus(&target);
                        }
                    },
                    Icon { glyph: match row.open {
                        Some(true) => Glyph::ChevronDown, Some(false) => Glyph::ChevronRight, None => Glyph::Files
                    } }
                    span { "{row.item.label}" }
                    if !row.item.detail.is_empty() {
                        span { class: "ui-caption", "{row.item.detail}" }
                    }
                }
            }
        }
    }
}

pub(crate) const TREE_CSS: &str = r#"
.ui-tree { display:grid; grid-template-columns:minmax(0,1fr); gap:var(--space-1); padding:var(--space-1) }
.ui-tree [role=treeitem] { display:grid; grid-template-columns:auto minmax(0,1fr) auto;
  align-items:center; gap:var(--space-2); min-block-size:max(var(--size-md),var(--ui-target)); cursor:pointer;
  border-radius:var(--radius-control); padding:var(--space-1) var(--space-3); border-inline-start:var(--stroke-strong) solid transparent }
.ui-tree [aria-level="1"] { font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase }
.ui-tree [aria-level="2"] { padding-inline-start:var(--space-8) }
.ui-tree [role=treeitem]:hover { background:var(--raised) }
.ui-tree [aria-selected=true] { border-inline-start-color:var(--accent); color:var(--accent); background:var(--selected) }
.ui-tree [role=treeitem] .ui-caption { max-inline-size:12rem }
@media (width < 768px) {
  .ui-tree [role=treeitem] { grid-template-columns:auto minmax(0,1fr); row-gap:var(--space-half); padding-block:var(--space-2) }
  .ui-tree [role=treeitem] .ui-caption { grid-column:2 }
}
@media (forced-colors:active) { .ui-tree [aria-selected=true] { border-inline-start-color:Highlight } }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> TreeItem {
        TreeItem {
            id: id.into(),
            label: id.into(),
            detail: String::new(),
        }
    }

    #[test]
    fn arrow_keys_walk_visible_nodes_and_return_to_the_parent() {
        let groups = [
            TreeGroup {
                item: item("A"),
                children: vec![item("B"), item("C")],
            },
            TreeGroup {
                item: item("D"),
                children: vec![],
            },
        ];
        let rows = visible(&groups, &BTreeSet::new());
        assert_eq!(navigate(&rows, 0, Key::ArrowRight), Some(Action::Focus(1)));
        assert_eq!(navigate(&rows, 2, Key::ArrowLeft), Some(Action::Focus(0)));
        assert_eq!(navigate(&rows, 2, Key::Enter), Some(Action::Activate));
        assert_eq!(navigate(&rows, 2, Key::End), Some(Action::Focus(3)));
        let rows = visible(&groups, &BTreeSet::from(["A".into()]));
        assert_eq!(rows.len(), 2);
        assert_eq!(navigate(&rows, 0, Key::ArrowRight), Some(Action::Toggle));
        assert_eq!(navigate(&rows, 0, Key::ArrowDown), Some(Action::Focus(1)));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn tree_exposes_one_tab_stop_and_named_hierarchy() {
        let mut dom = VirtualDom::new(|| {
            let item = |name: &str| TreeItem {
                id: name.into(),
                label: name.into(),
                detail: String::new(),
            };
            let groups = vec![TreeGroup {
                item: item("Messages"),
                children: vec![item("Welcome")],
            }];
            rsx! { Tree { id:"tree",label:"Content",groups,selected:"Welcome",on_select: |_| {},on_activate: |_| {} } }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert_eq!(html.matches("tabindex=\"0\"").count(), 1);
        for marker in [
            "aria-expanded=\"true\"",
            "aria-level=\"2\"",
            "aria-selected=\"true\"",
            "Welcome",
        ] {
            assert!(html.contains(marker), "missing {marker}");
        }
    }
}
