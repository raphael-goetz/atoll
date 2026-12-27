//! Menus own transient focus and expansion. The caller owns check state and
//! decides which actions are available, including any shortcut bindings.

use super::floating::{Side, use_outside, use_position};
use crate::{Glyph, Icon, focus_id};
use dioxus::prelude::*;
use std::rc::Rc;

/// An operation, a controlled check mark or a submenu. Give each item a
/// distinct, stable ID across the entire tree. Only leaf IDs are emitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    id: String,
    label: String,
    icon: Option<Glyph>,
    shortcut: Option<String>,
    disabled: bool,
    busy: bool,
    controls: Option<String>,
    described_by: Option<String>,
    kind: ItemKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ItemKind {
    Action,
    Check(bool),
    Submenu(Rc<[MenuItem]>),
}

impl MenuItem {
    /// Create an enabled operation.
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            shortcut: None,
            disabled: false,
            busy: false,
            controls: None,
            described_by: None,
            kind: ItemKind::Action,
        }
    }

    /// Show a decorative glyph alongside the label.
    pub fn icon(mut self, icon: Glyph) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Advertise a keyboard equivalent registered by the owner. Use
    /// `aria-keyshortcuts` notation, for example `Control+S`.
    pub fn shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Expose a checkbox. The owner toggles this value on selection.
    pub fn checked(mut self, checked: bool) -> Self {
        self.kind = ItemKind::Check(checked);
        self
    }

    /// Replace the operation with a nested menu of related items.
    pub fn submenu(mut self, items: Vec<Self>) -> Self {
        self.kind = ItemKind::Submenu(items.into());
        self
    }

    /// Keep a disabled item discoverable with the arrow keys, without
    /// allowing activation or opening a submenu.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    // Keep references and progress intact when a toolbar action moves here.
    pub(crate) fn toolbar_state(
        mut self,
        controls: Option<String>,
        described_by: Option<String>,
        busy: bool,
    ) -> Self {
        self.controls = controls;
        self.described_by = described_by;
        self.busy = busy;
        self.disabled |= busy;
        self
    }

    fn can_expand(&self) -> bool {
        !self.disabled && matches!(self.kind, ItemKind::Submenu(_))
    }
}

/// A menu button. Down opens the first item, Up opens the last. Pass an
/// `initial_submenu` ID with `initial_open` to start inside a specific branch.
/// An optional `icon` precedes the label. Use `Glyph::More` to show only
/// the dots and keep the label as the accessible name. For repeated triggers, pass a
/// `subject` to name the button “Actions for reef-02” while showing “Actions”.
#[component]
pub fn DropdownMenu(
    id: String,
    label: String,
    icon: Option<Glyph>,
    subject: Option<String>,
    items: Vec<MenuItem>,
    on_select: EventHandler<String>,
    #[props(default)] disabled: bool,
    #[props(default)] initial_open: bool,
    initial_submenu: Option<String>,
) -> Element {
    rsx! {
        MenuButton { id, label, icon, subject, items, on_select, disabled, initial_open, initial_submenu, context: false }
    }
}

/// A context menu for optional content. Right-click positions the menu at the
/// pointer. Shift+F10 and the Menu key work on the trigger or a focused child.
/// The always visible button offers the same actions on touch screens.
#[component]
pub fn ContextMenu(
    id: String,
    label: String,
    icon: Option<Glyph>,
    subject: Option<String>,
    items: Vec<MenuItem>,
    on_select: EventHandler<String>,
    #[props(default)] disabled: bool,
    #[props(default)] initial_open: bool,
    initial_submenu: Option<String>,
    children: Option<Element>,
) -> Element {
    rsx! {
        MenuButton { id, label, icon, subject, items, on_select, disabled, initial_open, initial_submenu, context: true, children }
    }
}

#[derive(Clone, Default, PartialEq)]
struct Opening {
    point: Option<(f64, f64)>,
    last: bool,
    branch: Option<String>,
    #[cfg(target_arch = "wasm32")]
    invoker: Option<web_sys::HtmlElement>,
}

impl Opening {
    // A keyboard context request may come from a focusable child of the
    // target area. Preserve that exact node even if it has no document ID.
    fn from_keyboard() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            use wasm_bindgen::JsCast;
            let invoker = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|doc| doc.active_element())
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok());
            Self {
                invoker,
                ..Self::default()
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        Self::default()
    }
}

#[component]
fn MenuButton(
    id: String,
    label: String,
    icon: Option<Glyph>,
    subject: Option<String>,
    items: Vec<MenuItem>,
    on_select: EventHandler<String>,
    disabled: bool,
    initial_open: bool,
    initial_submenu: Option<String>,
    context: bool,
    children: Option<Element>,
) -> Element {
    let mut opening = use_signal(|| {
        (initial_open && !disabled).then_some(Opening {
            branch: initial_submenu,
            ..Opening::default()
        })
    });
    use_effect(use_reactive((&disabled,), move |(disabled,)| {
        if disabled {
            opening.set(None);
        }
    }));
    let shown = opening().filter(|_| !disabled);
    let open = shown.is_some();
    let trigger = format!("{id}-trigger");
    let ellipsis = matches!(label.as_str(), "⋯" | "…" | "...");
    let dots = ellipsis || icon == Some(Glyph::More);
    let description = if ellipsis { "More actions" } else { &label };
    let name = subject
        .filter(|value| !value.trim().is_empty())
        .map(|value| format!("{description} for {value}"))
        .or_else(|| dots.then(|| description.to_owned()));
    let panel = format!("{id}-menu");
    let origin = trigger.clone();
    let close = use_callback(move |()| {
        let Some(_previous) = opening.take() else {
            return;
        };
        #[cfg(target_arch = "wasm32")]
        if let Some(target) = _previous.invoker
            && target.is_connected()
            && target.focus().is_ok()
        {
            return;
        }
        focus_id(&origin);
    });
    // A container query can retire an open toolbar trigger. Drop its menu
    // without restoring focus to a button that no longer has a layout box.
    let mut watch_trigger = Vec::new();
    if open {
        watch_trigger.push(dioxus::html::onresize(move |event: ResizeEvent| {
            if event
                .get_border_box_size()
                .is_ok_and(|size| size.width == 0.0 && size.height == 0.0)
            {
                opening.set(None);
            }
        }));
    }

    rsx! {
        div {
            id: "{id}", class: "ui-menu-root",
            onkeydown: move |event| {
                // Leave Tab to the browser or the enclosing dialog's trap.
                if open && event.key() == Key::Tab && event.default_action_enabled() {
                    opening.set(None);
                }
            },
            div {
                class: "ui-menu-target",
                oncontextmenu: move |event| {
                    if context && !disabled && event.default_action_enabled() {
                        event.prevent_default();
                        event.stop_propagation();
                        let point = event.client_coordinates();
                        opening.set(Some(Opening { point: Some((point.x, point.y)), ..Opening::default() }));
                    }
                },
                onkeydown: move |event| {
                    if !context || disabled || event.is_composing() || !event.default_action_enabled() { return; }
                    if (event.key() == Key::F10 && event.modifiers() == Modifiers::SHIFT)
                        || (event.key() == Key::ContextMenu && event.modifiers().is_empty())
                    {
                        event.prevent_default();
                        event.stop_propagation();
                        opening.set(Some(Opening::from_keyboard()));
                    }
                },
                if let Some(content) = children {
                    div {
                        class: "ui-menu-content",
                        onpointerdown: move |_| if open { opening.set(None); },
                        {content}
                    }
                }
                button {
                    class: "ui-btn ui-menu-trigger", id: "{trigger}", r#type: "button", disabled,
                    "data-variant": "neutral", "data-size": "md",
                    "data-square": dots.then_some("true"),
                    aria_label: name,
                    aria_haspopup: "menu", aria_expanded: "{open}", aria_controls: open.then(|| panel.clone()),
                    tabindex: open.then_some("-1"),
                    onkeydown: move |event| {
                        if disabled || !event.default_action_enabled() || event.is_composing()
                            || !event.modifiers().is_empty() { return; }
                        if matches!(event.key(), Key::ArrowDown | Key::ArrowUp) {
                            event.prevent_default();
                            event.stop_propagation();
                            opening.set(Some(Opening { last: event.key() == Key::ArrowUp, ..Opening::default() }));
                        } else if open && event.key() == Key::Escape {
                            event.prevent_default();
                            event.stop_propagation();
                            close.call(());
                        }
                    },
                    onclick: move |_| {
                        if !disabled {
                            opening.set((!open).then(Opening::default));
                        }
                    },
                    ..watch_trigger,
                    if dots {
                        Icon { glyph: Glyph::More }
                    } else {
                        if let Some(glyph) = icon { Icon { glyph } }
                        span { class: "ui-btn-text", title: "{label}", span { "{label}" } }
                        Icon { glyph: if context { Glyph::More } else { Glyph::ChevronDown } }
                    }
                }
            }
            if let Some(at) = shown {
                OpenMenu {
                    root: id.clone(), anchor: trigger.clone(), panel: panel.clone(), items, at, on_back: close,
                    on_outside: move |_| opening.set(None),
                    on_select: move |key| {
                        close.call(());
                        on_select.call(key);
                    },
                }
            }
        }
    }
}

#[component]
fn OpenMenu(
    root: String,
    anchor: String,
    panel: String,
    items: Vec<MenuItem>,
    at: Opening,
    on_back: EventHandler<()>,
    on_outside: EventHandler<()>,
    on_select: EventHandler<String>,
) -> Element {
    // All descendants share a single outside listener and dismissal boundary.
    use_outside(&root, on_outside);
    let rows: Rc<[MenuItem]> = items.into();
    rsx! { MenuLevel { anchor, panel, items: rows, at, on_back, on_select } }
}

#[derive(Default)]
struct Typeahead {
    prefix: String,
    last_ms: f64,
}

impl Typeahead {
    fn find(&mut self, items: &[MenuItem], current: usize, key: &str, now: f64) -> Option<usize> {
        let key = key.to_lowercase();
        if now - self.last_ms > 600.0 || self.prefix == key {
            self.prefix.clear();
        }
        self.last_ms = now;
        // Repeated initials cycle. Extend a prefix from the current match.
        let start = current + usize::from(self.prefix.is_empty());
        self.prefix.push_str(&key);
        (0..items.len())
            .map(|offset| (start + offset) % items.len())
            .find(|&index| items[index].label.to_lowercase().starts_with(&self.prefix))
    }
}

fn event_ms(_event: &KeyboardEvent) -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        use dioxus::web::WebEventExt;
        _event
            .try_as_web_event()
            .map(|e| e.time_stamp())
            .unwrap_or_default()
    }
    #[cfg(not(target_arch = "wasm32"))]
    0.0
}

fn next_index(current: usize, count: usize, key: &Key) -> Option<usize> {
    let last = count.checked_sub(1)?;
    match key {
        Key::ArrowDown => Some((current + 1) % count),
        Key::ArrowUp => Some((current + last) % count),
        Key::Home => Some(0),
        Key::End => Some(last),
        _ => None,
    }
}

#[component]
fn MenuLevel(
    anchor: String,
    panel: String,
    mut items: Rc<[MenuItem]>,
    at: Opening,
    #[props(default)] nested: bool,
    on_back: EventHandler<()>,
    on_select: EventHandler<String>,
) -> Element {
    let side = if nested { Side::Right } else { Side::Bottom };
    let placement = use_position(&anchor, &panel, side, at.point);
    if items.is_empty() {
        items = Rc::from([MenuItem::new("empty", "No actions available").disabled(true)]);
    }
    let mut active = use_signal(|| {
        at.branch.clone().or_else(|| {
            if at.last { items.last() } else { items.first() }.map(|item| item.id.clone())
        })
    });
    let mut branch = use_signal(|| at.branch);
    let mut search = use_signal(Typeahead::default);
    let index = items
        .iter()
        .position(|item| Some(&item.id) == active.read().as_ref())
        .unwrap_or_default();
    let selected = &items[index];
    let expanded = selected.can_expand() && Some(&selected.id) == branch.read().as_ref();
    let target = format!("{panel}-item-{index}");
    use_effect(use_reactive(
        (&target, &selected.id, &expanded, &at.point),
        |(target, _, expanded, _)| {
            if !expanded {
                focus_id(&target);
            }
        },
    ));

    let keys = items.clone();
    rsx! {
        div {
            id: "{panel}", class: "ui-floating ui-menu-panel", role: "menu", aria_labelledby: anchor,
            onkeydown: move |event| {
                if event.is_composing() || !event.default_action_enabled()
                    || !(event.modifiers() - Modifiers::SHIFT).is_empty() { return; }
                let key = event.key();
                let next = match &key {
                    Key::Escape => { on_back.call(()); None }
                    Key::ArrowLeft if nested => { on_back.call(()); None }
                    Key::ArrowRight => {
                        if keys[index].can_expand() { branch.set(Some(keys[index].id.clone())); }
                        None
                    }
                    Key::Character(c) if c != " " && c.chars().count() == 1 => {
                        search.write().find(&keys, index, c, event_ms(&event))
                    }
                    _ => {
                        let Some(next) = next_index(index, keys.len(), &key) else { return; };
                        search.write().prefix.clear();
                        Some(next)
                    }
                };
                event.prevent_default();
                event.stop_propagation();
                if let Some(next) = next {
                    branch.set(None);
                    active.set(Some(keys[next].id.clone()));
                }
            },
            ..placement,
            for (i, item) in items.iter().enumerate() {
                {
                    let child = matches!(item.kind, ItemKind::Submenu(_));
                    let checked = match item.kind { ItemKind::Check(value) => Some(value), _ => None };
                    let opened = index == i && expanded;
                    let row = format!("{panel}-item-{i}");
                    let sub = format!("{row}-menu");
                    let disabled = item.disabled;
                    let key = item.id.clone();
                    let focus_key = key.clone();
                    rsx! {
                        div { key: "{item.id}", role: "none", class: "ui-menu-entry",
                            button {
                                id: "{row}", class: "ui-menu-item", r#type: "button",
                                role: if checked.is_some() { "menuitemcheckbox" } else { "menuitem" },
                                aria_label: "{item.label}", aria_disabled: disabled.then_some("true"),
                                aria_checked: checked.map(|value| value.to_string()),
                                aria_haspopup: child.then_some("menu"),
                                aria_expanded: child.then(|| opened.to_string()),
                                aria_controls: if opened { Some(sub.clone()) } else { item.controls.clone() },
                                aria_describedby: item.described_by.clone(),
                                aria_busy: item.busy.then_some("true"),
                                aria_keyshortcuts: item.shortcut.clone(),
                                tabindex: if i == index && !expanded { "0" } else { "-1" },
                                onfocus: move |_| {
                                    if i != index {
                                        active.set(Some(focus_key.clone()));
                                        branch.set(None);
                                    }
                                },
                                onclick: move |event| {
                                    event.stop_propagation();
                                    if disabled { return; }
                                    if child {
                                        active.set(Some(key.clone()));
                                        branch.set((!opened).then(|| key.clone()));
                                    } else {
                                        on_select.call(key.clone());
                                    }
                                },
                                if disabled {
                                    Icon { glyph: Glyph::Lock }
                                } else if let Some(icon) = item.icon {
                                    Icon { glyph: icon }
                                }
                                span { class: "ui-menu-label", title: "{item.label}", "{item.label}" }
                                if let Some(shortcut) = &item.shortcut { kbd { "{shortcut}" } }
                                if let Some(checked) = checked {
                                    span { class: "ui-menu-check", aria_hidden: "true",
                                        if checked { Icon { glyph: Glyph::Check } }
                                    }
                                } else if child {
                                    Icon { glyph: Glyph::ChevronRight }
                                }
                            }
                            if opened && let ItemKind::Submenu(children) = &item.kind {
                                MenuLevel {
                                    anchor: row.clone(), panel: sub.clone(), items: children.clone(), nested: true,
                                    at: Opening::default(), on_select, on_back: move |_| branch.set(None),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-menu-root { min-inline-size:0; max-inline-size:100% }
.ui-menu-target { display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2) }
.ui-menu-content { flex:1 1 auto; max-inline-size:100% }
.ui-menu-panel { inline-size:18rem; padding:var(--space-1h); scroll-padding:var(--space-1h) }
.ui .ui-menu-item {
  display:flex; flex-wrap:wrap; gap:var(--space-2); align-items:center; text-align:start;
  inline-size:100%; min-block-size:max(var(--size-md),var(--ui-target)); padding:var(--space-1h) var(--space-2);
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:none;
  color:var(--text); background:transparent; border-radius:var(--radius-control);
  border-inline-start:var(--stroke-strong) solid transparent; scroll-margin-block:var(--space-1)
}
.ui-menu-label { flex:1 1 5rem; white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
.ui .ui-menu-item kbd {
  font:var(--type-label); letter-spacing:var(--tracking-label); background:var(--canvas); border:var(--stroke-hairline) solid var(--edge);
  color:inherit; border-radius:var(--radius-sm); text-transform:none; white-space:normal; overflow-wrap:anywhere; max-inline-size:100%
}
.ui-menu-check { display:grid; place-items:center; border:var(--stroke-hairline) solid var(--edge); inline-size:18px; block-size:18px }
.ui .ui-menu-item[aria-checked=true] .ui-menu-check { background:var(--action); color:var(--on-action); border-color:var(--action-edge) }
.ui .ui-menu-item[aria-disabled=true] { color:var(--muted); background:var(--canvas); border-color:var(--border); cursor:default }
.ui .ui-menu-item:not([aria-disabled=true]):hover,
.ui-force-hover .ui-menu-root > .ui-menu-panel > .ui-menu-entry:first-child > .ui-menu-item {
  background:var(--raised); border-inline-start-color:var(--card-edge-hover,var(--text))
}
.ui .ui-menu-item[aria-expanded=true], .ui .ui-menu-item:not([aria-disabled=true]):active,
.ui-force-active .ui-menu-root > .ui-menu-panel > .ui-menu-entry:first-child > .ui-menu-item {
  background:var(--selected); border-inline-start-color:currentColor
}
.ui-force-focus .ui-menu-root > .ui-menu-panel > .ui-menu-entry:first-child > .ui-menu-item {
  outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)
}
.gallery .ui-menu-panel { overflow:visible }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn render(root: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    #[test]
    fn more_buttons_have_one_icon_and_a_spoken_action() {
        let html = render(|| {
            rsx! {
                DropdownMenu { id:"server", label:"⋯", subject:"Lobby", items:vec![], on_select: |_| {} }
                DropdownMenu { id:"choose", label:"Choose a server", icon:Glyph::More, items:vec![], on_select: |_| {} }
                ContextMenu { id:"game", label:"More actions", icon:Glyph::More, items:vec![], on_select: |_| {} }
            }
        });
        assert!(html.contains(r#"aria-label="More actions for Lobby""#));
        assert!(html.contains(r#"aria-label="Choose a server""#));
        assert!(html.contains(r#"aria-label="More actions""#));
        assert_eq!(html.matches("data-square=").count(), 3);
        assert_eq!(html.matches("<svg").count(), 3);
        assert!(!html.contains("ui-btn-text"));
    }

    #[test]
    fn repeated_menu_buttons_include_the_subject_and_keep_the_icon_decorative() {
        let html = render(|| {
            rsx! {
                for subject in ["reef-01", "reef-02"] {
                    DropdownMenu {
                        id: "actions-{subject}", label: "Actions", subject, icon: Glyph::Settings,
                        items: vec![MenuItem::new("logs", "View logs")], on_select: |_| {},
                    }
                }
            }
        });
        let icon = dioxus::ssr::render_element(rsx! { Icon { glyph: Glyph::Settings } });
        for subject in ["reef-01", "reef-02"] {
            let trigger = html
                .split_once(&format!("id=\"actions-{subject}-trigger\""))
                .unwrap()
                .1
                .split_once("</button>")
                .unwrap()
                .0;
            assert!(trigger.contains(&format!("aria-label=\"Actions for {subject}\"")));
            assert!(trigger.find(&icon).unwrap() < trigger.find(">Actions<").unwrap());
        }
    }

    #[test]
    fn dropdown_names_nested_menus_and_has_one_roving_stop() {
        let html = render(|| {
            rsx! {
                DropdownMenu {
                    id: "tools", label: "Tools", initial_open: true, initial_submenu: "export",
                    items: vec![
                        MenuItem::new("rename", "Rename").icon(Glyph::Files).shortcut("F2"),
                        MenuItem::new("grid", "Show grid").checked(true),
                        MenuItem::new("guides", "Guides").checked(false).disabled(true),
                        MenuItem::new("export", "Export").submenu(vec![
                            MenuItem::new("map", "Map"), MenuItem::new("logs", "Logs")
                        ]),
                    ],
                    on_select: |_| {},
                }
            }
        });
        assert_eq!(html.matches("role=\"menu\"").count(), 2);
        assert_eq!(html.matches("role=\"menuitemcheckbox\"").count(), 2);
        assert_eq!(html.matches("role=\"menuitem\"").count(), 4);
        assert_eq!(html.matches("tabindex=\"0\"").count(), 1);
        assert_eq!(html.matches("aria-expanded=\"true\"").count(), 2);
        for expected in [
            "aria-labelledby=\"tools-trigger\"",
            "aria-labelledby=\"tools-menu-item-3\"",
            "aria-controls=\"tools-menu-item-3-menu\"",
            "aria-checked=\"true\"",
            "aria-checked=\"false\"",
            "aria-disabled=\"true\"",
            "aria-keyshortcuts=\"F2\"",
            "class=\"ui-btn-text\" title=\"Tools\"",
            "class=\"ui-menu-label\" title=\"Show grid\"",
            "<kbd>F2</kbd>",
            "class=\"ui-floating ui-menu-panel\"",
            "class=\"ui-icon\"",
        ] {
            assert!(html.contains(expected), "missing {expected} in {html}");
        }
    }

    #[test]
    fn context_menu_keeps_a_button_alternative_and_handles_empty_and_disabled_states() {
        let html = render(|| {
            rsx! {
                ContextMenu {
                    id: "map", label: "Map actions", initial_open: true, items: vec![], on_select: |_| {},
                    p { "Map preview" }
                }
                ContextMenu {
                    id: "tools", label: "Tools", initial_open: true, disabled: true,
                    items: vec![MenuItem::new("copy", "Copy")], on_select: |_| {},
                }
            }
        });
        assert!(html.contains("Map preview"));
        assert!(html.contains("Map actions"));
        assert!(html.contains("aria-labelledby=\"map-trigger\""));
        assert_eq!(html.matches("aria-haspopup=\"menu\"").count(), 2);
        assert_eq!(html.matches("role=\"menu\"").count(), 1);
        assert!(html.contains("No actions available"));
        assert!(html.contains("aria-disabled=\"true\""));
        assert!(html.contains("aria-expanded=\"false\""));
        assert!(!html.contains("aria-controls=\"tools-menu\""));
    }

    #[test]
    fn navigation_wraps_and_disabled_branches_are_discoverable_but_closed() {
        assert_eq!(next_index(0, 3, &Key::ArrowUp), Some(2));
        assert_eq!(next_index(2, 3, &Key::ArrowDown), Some(0));
        assert_eq!(next_index(1, 3, &Key::Home), Some(0));
        assert_eq!(next_index(1, 3, &Key::End), Some(2));
        assert_eq!(next_index(0, 0, &Key::ArrowUp), None);
        let branch = MenuItem::new("more", "More").submenu(Vec::new());
        assert!(branch.can_expand());
        assert!(!branch.disabled(true).can_expand());
    }

    #[test]
    fn incremental_search_cycles_repeated_initials_and_expires() {
        let items = [
            MenuItem::new("a", "Apply"),
            MenuItem::new("b", "Archive"),
            MenuItem::new("c", "Add"),
            MenuItem::new("d", "Éditer"),
        ];
        let mut search = Typeahead::default();
        assert_eq!(search.find(&items, 0, "a", 0.0), Some(1));
        assert_eq!(search.find(&items, 1, "A", 100.0), Some(2));
        assert_eq!(search.find(&items, 2, "p", 220.0), Some(0));
        assert_eq!(search.find(&items, 0, "p", 320.0), Some(0));
        assert_eq!(search.find(&items, 0, "x", 400.0), None);
        assert_eq!(search.find(&items, 0, "é", 1100.0), Some(3));
        assert_eq!(search.find(&[], 0, "a", 1800.0), None);
    }
}
