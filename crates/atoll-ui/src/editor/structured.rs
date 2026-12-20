use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Button, ButtonVariant, ControlSize, Glyph, PaneFrame, SearchField, ToolbarAction,
    ToolbarPriority, focus_id,
};
use dioxus::prelude::*;
use serde_json::Value;

const PAGE: usize = 100;

/// Store exceptions to a default so expanding everything never has to visit
/// the contents of an unloaded page. Paths are RFC 6901 JSON Pointers.
#[derive(Default)]
struct Browse {
    expanded: bool,
    toggled: BTreeSet<String>,
    limits: BTreeMap<String, usize>,
}

impl Browse {
    fn open(&self, path: &str) -> bool {
        self.expanded ^ self.toggled.contains(path)
    }

    fn toggle(&mut self, path: &str) {
        if !self.toggled.remove(path) {
            self.toggled.insert(path.to_owned());
        }
    }

    fn set_all(&mut self, expanded: bool) {
        self.expanded = expanded;
        self.toggled.clear();
    }

    fn more(&mut self, path: &str) {
        let limit = self.limits.entry(path.to_owned()).or_insert(PAGE);
        *limit = limit.saturating_add(PAGE);
    }

    fn page<'a>(
        &self,
        path: &str,
        values: &'a [Value],
        filter: &str,
    ) -> (Vec<(usize, &'a Value)>, bool) {
        let limit = self.limits.get(path).copied().unwrap_or(PAGE);
        // Keep original indices after filtering. Peek only one item ahead.
        let mut items = values
            .iter()
            .enumerate()
            .filter(|(_, v)| matches_query(v, filter));
        let page = items.by_ref().take(limit).collect();
        (page, items.next().is_some())
    }
}

fn member_path(parent: &str, key: &str) -> String {
    format!("{parent}/{}", key.replace('~', "~0").replace('/', "~1"))
}

// Search exactly the quoted, escaped spelling shown in the inspector. Only
// the clipboard and expansion state use the underlying key in a pointer.
fn displayed_key(key: &str) -> String {
    Value::from(key).to_string()
}

fn matches_query(value: &Value, query: &str) -> bool {
    query.is_empty()
        || match value {
            Value::Array(values) => values.iter().any(|v| matches_query(v, query)),
            Value::Object(map) => map
                .iter()
                .any(|(k, v)| displayed_key(k).contains(query) || matches_query(v, query)),
            _ => value.to_string().contains(query),
        }
}

fn highlight(text: &str, query: &str) -> Element {
    if query.is_empty() {
        return rsx! { "{text}" };
    }
    rsx! {
        for (index, part) in text.split(query).enumerate() {
            if index > 0 { mark { "{query}" } }
            "{part}"
        }
    }
}

async fn copy_path(_path: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window().filter(|w| w.is_secure_context()) {
        let clipboard = window.navigator().clipboard();
        if !wasm_bindgen::JsValue::from(clipboard.clone()).is_undefined() {
            return wasm_bindgen_futures::JsFuture::from(clipboard.write_text(_path))
                .await
                .is_ok();
        }
    }
    false
}

struct Inspector<'a> {
    query: &'a str,
    browse: Signal<Browse>,
    copy: EventHandler<String>,
    page_start: Signal<Option<(String, usize)>>,
    page_id: &'a str,
}

impl Inspector<'_> {
    fn row(&self, path: &str, key: &str, value: &Value, filter: &str) -> Element {
        let (kind, text, can_open) = match value {
            Value::Object(map) => ("object", format!("Object · {}", map.len()), !map.is_empty()),
            Value::Array(array) => (
                "array",
                format!("Array · {}", array.len()),
                !array.is_empty(),
            ),
            Value::String(_) => ("string", value.to_string(), false),
            Value::Number(_) => ("number", value.to_string(), false),
            Value::Bool(_) => ("boolean", value.to_string(), false),
            Value::Null => ("null", value.to_string(), false),
        };
        let mut browse = self.browse;
        let open = can_open && browse.read().open(path);
        let target = if path.is_empty() { "root" } else { path };
        let toggle_path = path.to_owned();
        let copy_path = path.to_owned();
        let copy = self.copy;
        rsx! {
            div { class: "ui-json-line",
                if can_open {
                    Button {
                        label: if open { format!("Collapse {target}") } else { format!("Expand {target}") },
                        size: ControlSize::Small, variant: ButtonVariant::Ghost, icon_only: true, expanded: open,
                        icon: if open { Glyph::ChevronDown } else { Glyph::ChevronRight },
                        on_press: move |_| browse.write().toggle(&toggle_path),
                    }
                }
                span { class: "ui-json-text",
                    if !key.is_empty() {
                        {highlight(key, self.query)} ": "
                    }
                    span { "data-kind": kind,
                        if value.is_object() || value.is_array() { "{text}" }
                        else { {highlight(&text, self.query)} }
                    }
                }
                if !path.is_empty() {
                    Button {
                        label: "Copy path {path}", icon: Glyph::Copy, icon_only: true,
                        size: ControlSize::Small, variant: ButtonVariant::Ghost,
                        on_press: move |_| copy.call(copy_path.clone()),
                    }
                }
            }
            if open {
                ul { role: "list", class: "ui-json-children",
                    {self.children(path, value, filter)}
                }
            }
        }
    }

    fn children(&self, path: &str, value: &Value, filter: &str) -> Element {
        match value {
            Value::Object(map) => {
                let entries = map.iter().filter_map(|(key, child)| {
                    let text = displayed_key(key);
                    let next = if text.contains(filter) { "" } else { filter };
                    matches_query(child, next).then_some((key, text, child, next))
                });
                rsx! {
                    for (key, text, child, next) in entries {
                        li { key: "{key}",
                            {self.row(&member_path(path, key), &text, child, next)}
                        }
                    }
                }
            }
            Value::Array(array) => {
                let mut browse = self.browse;
                let (items, more) = browse.read().page(path, array, filter);
                let pointer = path.to_owned();
                let count = items.len();
                let mut page_start = self.page_start;
                let anchor = page_start
                    .read()
                    .as_ref()
                    .and_then(|(array, offset)| (array == path).then_some(*offset));
                rsx! {
                    for (offset, (index, child)) in items.into_iter().enumerate() {
                        li { key: "{index}", tabindex: "-1", id: (anchor == Some(offset)).then_some(self.page_id),
                            {self.row(&format!("{path}/{index}"), &format!("[{index}]"), child, filter)}
                        }
                    }
                    if more {
                        li { class: "ui-json-more",
                            Button { label: "Show more", size: ControlSize::Small,
                                on_press: move |_| {
                                    browse.write().more(&pointer);
                                    page_start.set(Some((pointer.clone(), count)));
                                }
                            }
                        }
                    }
                }
            }
            _ => rsx! {},
        }
    }
}

/// Read-only JSON with literal search, JSON Pointer copy actions and independent
/// 100-item pages for each array. Only the root opens by default. Give the
/// search field a unique `id` and remount on a change of document or access.
#[component]
pub fn StructuredView(
    id: String,
    value: Value,
    #[props(default = "JSON".to_owned())] label: String,
    #[props(default)] initially_expanded: bool,
    #[props(default)] initial_query: String,
) -> Element {
    let mut query = use_signal(|| initial_query);
    let browse = use_signal(|| {
        let mut state = Browse::default();
        if initially_expanded {
            state.set_all(true);
        } else {
            state.toggle("");
        }
        state
    });
    let mut search = use_signal(|| Browse {
        expanded: true,
        ..Browse::default()
    });
    let mut feedback = use_signal(|| None::<(String, bool)>);
    let mut attempt = use_signal(|| 0u64);
    let copy = use_callback(move |path: String| {
        let ticket = attempt().wrapping_add(1);
        attempt.set(ticket);
        feedback.set(None);
        spawn(async move {
            let copied = copy_path(&path).await;
            if attempt() == ticket {
                feedback.set(Some((path, copied)));
            }
        });
    });
    let text = query();
    let mut active = if text.is_empty() { browse } else { search };
    // The trigger moves below the appended items or disappears on the last
    // page. Resume keyboard navigation at the first new item in either case.
    let page_start = use_signal(|| None::<(String, usize)>);
    let page_id = format!("{id}-page");
    use_effect({
        let target = page_id.clone();
        move || {
            if page_start.read().is_some() {
                focus_id(&target);
            }
        }
    });
    let view = Inspector {
        query: &text,
        browse: active,
        copy,
        page_start,
        page_id: &page_id,
    };
    let found = matches_query(&value, &text);
    let expandable = found
        && match &value {
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
            _ => false,
        };
    rsx! {
        PaneFrame { title: label.clone(),
            commands: vec![
                ToolbarAction::new("Expand all", ToolbarPriority::Secondary, move || active.write().set_all(true)).disabled(!expandable),
                ToolbarAction::new("Collapse all", ToolbarPriority::Tertiary, move || active.write().set_all(false)).disabled(!expandable),
            ],
            search: rsx! {
                SearchField { id, label: "Find keys or values", size: ControlSize::Small, value: text.clone(),
                    on_edit: move |input| {
                        query.set(input);
                        search.set(Browse { expanded: true, ..Browse::default() });
                        feedback.set(None);
                    },
                }
            },
            div { class: "ui-pane-body ui-structured", role: "region", aria_label: "{label} values", tabindex: "0",
                if found { {view.row("", "", &value, &text)} }
                else { span { role: "status", "No matches" } }
            }
            div { role: "status", aria_atomic: "true", class: "ui-json-feedback",
                if let Some((path, copied)) = feedback() {
                    if copied { "Copied path " } else { "Copy this path manually " }
                    code { "{path}" }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-pane-body.ui-structured { min-block-size:0 }
.ui-json-line {
    display:grid; grid-template-columns:var(--ui-target) minmax(0,1fr) auto;
    align-items:center; gap:var(--space-2); min-block-size:var(--ui-target)
}
.ui-json-line:is(:hover,:focus-within) { background:var(--surface) }
.ui-json-text { grid-column:2; white-space:pre-wrap; overflow-wrap:anywhere }
.ui-json-text :is([data-kind=object],[data-kind=array],[data-kind=null]) { color:var(--muted) }
.ui-json-text [data-kind=string] { color:var(--success) }
.ui-json-text [data-kind=number] { color:var(--info) }
.ui-json-text [data-kind=boolean] { color:var(--warning) }
.ui-json-children {
    list-style:none; margin:0; margin-inline-start:var(--space-4);
    padding:0; padding-inline-start:var(--space-1); border-inline-start:var(--stroke-hairline) solid var(--border)
}
.ui-json-more { padding:var(--space-2) }
.ui-json-feedback:not(:empty) { padding:var(--space-2) var(--space-3); border-block-start:var(--stroke-hairline) solid var(--border) }
@container ui-pane (width < 480px) {
    .ui-json-children { margin-inline-start:var(--space-1) }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arrays_page_independently_and_keep_their_indices_when_filtered() {
        let values: Vec<_> = (0..201).map(|i| json!(format!("item-{i}"))).collect();
        let mut browse = Browse::default();
        for len in [0, 1, 99, 100, 101, 201] {
            let (page, more) = browse.page("/first", &values[..len], "");
            assert_eq!(page.len(), len.min(PAGE));
            assert_eq!(more, len > PAGE);
        }
        browse.more("/first");
        assert_eq!(browse.page("/first", &values, "").0.len(), 200);
        assert!(browse.page("/first", &values, "").1);
        assert_eq!(browse.page("/second", &values, "").0.len(), 100);
        browse.more("/first");
        let (page, more) = browse.page("/first", &values, "");
        assert_eq!(page.len(), 201);
        assert!(!more);
        assert_eq!(
            browse.page("/second", &values, "item-200"),
            (vec![(200, &values[200])], false)
        );
    }

    #[test]
    fn bulk_expansion_applies_to_unseen_paths_and_preserves_loaded_pages() {
        let mut browse = Browse::default();
        browse.toggle("");
        assert!(browse.open(""));
        assert!(!browse.open("/routes"));
        browse.more("/routes");
        browse.set_all(true);
        assert!(browse.open("/routes/100"));
        browse.toggle("/routes");
        assert!(!browse.open("/routes"));
        browse.set_all(false);
        assert!(!browse.open(""));
        assert!(!browse.open("/routes"));
        assert_eq!(browse.limits["/routes"], 2 * PAGE);
    }

    #[test]
    fn exposes_named_disclosures_with_unambiguous_json_pointers() {
        let value = json!({"a/b~": [true, null, 2, "<script>"]});
        let path = member_path("", "a/b~");
        assert_eq!(value.pointer(&path), value.get("a/b~"));
        let html = dioxus::ssr::render_element(rsx! {
            StructuredView { id: "find", label: "Draft", value, initially_expanded: true }
        });
        assert!(html.contains("class=\"ui-pane-body ui-structured\""));
        assert!(html.contains("aria-label=\"Draft values\""));
        assert!(html.contains("aria-expanded=\"true\""));
        assert!(html.contains("aria-label=\"Copy path /a~1b~0/0\""));
        assert!(html.contains("Expand all") && html.contains("Collapse all"));
        assert!(html.contains("for=\"find\""));
        for kind in ["object", "array", "boolean", "null", "number", "string"] {
            assert!(html.contains(&format!("data-kind=\"{kind}\"")));
        }
        assert!(!html.contains("<script>"));
        assert!(html.contains("&#60;script&#62;"));
        assert!(!html.contains("role=\"tree\""));
    }

    #[test]
    fn search_and_highlighting_agree_on_escaped_keys() {
        let value = json!({"start\nend": false, "other": true});
        let html = dioxus::ssr::render_element(rsx! {
            StructuredView { id: "escaped", value, initial_query: r"\n" }
        });
        assert!(html.contains(r"start<mark>\n</mark>end"));
        assert!(!html.contains("Copy path /other"));
    }

    #[test]
    fn root_array_renders_one_page_and_search_reaches_later_items() {
        let mut values = vec![Value::Null; PAGE];
        values.push(json!({"pier": "north pier"}));
        let html = dioxus::ssr::render_element(rsx! {
            StructuredView { id: "items", value: Value::Array(values.clone()) }
        });
        assert_eq!(html.matches("aria-label=\"Copy path /").count(), PAGE);
        assert!(html.contains("Show more"));
        assert!(!html.contains("north pier"));
        let found = dioxus::ssr::render_element(rsx! {
            StructuredView { id: "items", value: Value::Array(values), initial_query: "pier" }
        });
        assert!(found.contains("Copy path /100/pier"));
        assert_eq!(found.matches("<mark>pier</mark>").count(), 2);
        assert!(!found.contains("Show more"));
    }

    #[test]
    fn nested_collections_start_closed_and_missing_matches_have_a_status() {
        let html = dioxus::ssr::render_element(rsx! {
            StructuredView { id: "one", value: json!({"nested": ["in a drawer"]}) }
            StructuredView { id: "two", value: json!({}), initial_query: "missing" }
        });
        assert!(html.contains("aria-label=\"Expand /nested\""));
        assert!(html.contains("aria-expanded=\"false\""));
        assert!(!html.contains("in a drawer"));
        assert!(html.contains("role=\"status\">No matches"));
    }
}
