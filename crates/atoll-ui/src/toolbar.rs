//! Single-row action groups. CSS selects the visible commands and the matching
//! overflow menu, even in a split pane or an unmounted gallery specimen.

use crate::{Button, ButtonVariant, ControlSize, DropdownMenu, Glyph, MenuItem};
use dioxus::prelude::*;
use std::{cell::RefCell, rc::Rc};

/// Declare the smallest toolbar that can accommodate this action.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ToolbarPriority {
    /// Always visible. Keep this to one short label or a pair of small controls.
    Primary,
    /// Inline at 32rem and above.
    Secondary,
    /// Inline at 52rem and above.
    Tertiary,
    /// Always in More, useful for an unbounded list of additional commands.
    Overflow,
}

impl ToolbarPriority {
    /// Keep a bounded number of inline buttons for caller-provided command lists.
    pub(crate) fn for_index(index: usize) -> Self {
        match index {
            0 => Self::Primary,
            1 => Self::Secondary,
            2 => Self::Tertiary,
            _ => Self::Overflow,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Secondary => "secondary",
            Self::Tertiary => "tertiary",
            Self::Overflow => "overflow",
        }
    }
}

// One handler shared by the inline button and its menu equivalents. Own it
// with the action so dynamic command lists can shrink without retaining drafts.
#[derive(Clone)]
struct Handler(Rc<RefCell<dyn FnMut()>>);

impl PartialEq for Handler {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// A command with the same name, availability and behavior in both locations.
#[derive(Clone, PartialEq)]
pub struct ToolbarAction {
    id: Option<String>,
    label: String,
    priority: ToolbarPriority,
    handler: Handler,
    icon: Option<Glyph>,
    icon_only: bool,
    variant: ButtonVariant,
    disabled: bool,
    pressed: Option<bool>,
    pending: Option<String>,
    controls: Option<String>,
    described_by: Option<String>,
}

impl ToolbarAction {
    /// Create an enabled command. Use a short, descriptive verb phrase.
    pub fn new(
        label: impl Into<String>,
        priority: ToolbarPriority,
        on_press: impl FnMut() + 'static,
    ) -> Self {
        Self {
            id: None,
            label: label.into(),
            priority,
            handler: Handler(Rc::new(RefCell::new(on_press))),
            icon: None,
            icon_only: false,
            variant: ButtonVariant::default(),
            disabled: false,
            pressed: None,
            pending: None,
            controls: None,
            described_by: None,
        }
    }

    /// Assign a document-unique ID to the inline button.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Show a leading icon.
    pub fn icon(mut self, icon: Glyph) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Use a square inline button. The menu always includes the full label.
    pub fn icon_only(mut self, icon: Glyph) -> Self {
        self.icon = Some(icon);
        self.icon_only = true;
        self
    }

    /// Set the inline button's visual intent independently of priority.
    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Block activation in either location.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Expose a controlled toggle as a pressed button or a checked menu item.
    pub fn pressed(mut self, pressed: bool) -> Self {
        self.pressed = Some(pressed);
        self
    }

    /// Reserve the inline label and prevent duplicate submissions while busy.
    pub fn pending(mut self, pending: Option<String>) -> Self {
        self.pending = pending;
        self
    }

    /// Reference the element operated by this command.
    pub fn controls(mut self, id: impl Into<String>) -> Self {
        self.controls = Some(id.into());
        self
    }

    /// Reference the hint or explanation for this command.
    pub fn described_by(mut self, id: impl Into<String>) -> Self {
        self.described_by = Some(id.into());
        self
    }

    fn activate(&self) {
        if !self.disabled && self.pending.is_none() {
            (self.handler.0.borrow_mut())();
        }
    }

    fn menu_item(&self, index: usize) -> MenuItem {
        let mut item = MenuItem::new(
            index.to_string(),
            self.pending.as_ref().unwrap_or(&self.label),
        )
        .disabled(self.disabled)
        .toolbar_state(
            self.controls.clone(),
            self.described_by.clone(),
            self.pending.is_some(),
        );
        if let Some(pressed) = self.pressed {
            item = item.checked(pressed);
        }
        if let Some(icon) = self.icon {
            item = item.icon(icon);
        }
        item
    }
}

fn overflow(actions: &[ToolbarAction], tier: ToolbarPriority) -> Vec<MenuItem> {
    actions
        .iter()
        .enumerate()
        .filter(|(_, action)| action.priority > tier)
        .map(|(index, action)| action.menu_item(index))
        .collect()
}

fn dom_id(scope: ScopeId) -> String {
    format!("ui-toolbar-{}", scope.0)
}

/// Responsive action row with an optional leading slot for a field or status.
/// Only one overflow trigger participates at a time. Each menu contains just
/// the commands missing from its row, so keyboard navigation and typeahead
/// never visit an invisible menu item. Pass a more specific `subject` when
/// several rows share the same short label.
#[component]
pub fn Toolbar(
    label: String,
    subject: Option<String>,
    #[props(default)] actions: Vec<ToolbarAction>,
    children: Option<Element>,
) -> Element {
    use ToolbarPriority::*;
    let scope = dioxus::core::current_scope_id();
    let id = dom_id(scope);
    let subject = subject.as_ref().unwrap_or(&label);
    #[cfg(target_arch = "wasm32")]
    dioxus::core::queue_effect(move || rove(scope, None));
    rsx! {
        div { class: "ui-toolbar", id: "{id}", role: "toolbar", aria_label: "{label}",
            onresize: move |_| {
                #[cfg(target_arch = "wasm32")]
                rove(scope, None);
            },
            onfocusin: move |_| {
                #[cfg(target_arch = "wasm32")]
                rove(scope, None);
            },
            onkeydown: move |event| {
                if event.default_action_enabled() && !event.is_composing() && event.modifiers().is_empty() {
                    #[cfg(target_arch = "wasm32")]
                    rove(scope, Some(&event));
                }
            },
            {children}
            for action in actions.iter().filter(|action| action.priority != Overflow) {
                div { class: "ui-toolbar-action", "data-priority": action.priority.name(),
                    Button { id: action.id.clone(), label: action.label.clone(), size: ControlSize::Small,
                        variant: action.variant, disabled: action.disabled, icon: action.icon, icon_only: action.icon_only,
                        pending: action.pending.clone(), pressed: action.pressed, controls: action.controls.clone(),
                        described_by: action.described_by.clone(),
                        on_press: { let action = action.clone(); move |_| action.activate() }
                    }
                }
            }
            for tier in [Primary, Secondary, Tertiary] {
                {
                    let items = overflow(&actions, tier);
                    rsx! {
                        if !items.is_empty() {
                            div { class: "ui-toolbar-more", "data-tier": tier.name(),
                                DropdownMenu {
                                    id: "{id}-{tier.name()}", label: "More", subject: subject.clone(), items,
                                    on_select: {
                                        let actions = actions.clone();
                                        move |key: String| {
                                            if let Ok(index) = key.parse::<usize>() && let Some(action) = actions.get(index) {
                                                action.activate();
                                            }
                                        }
                                    },
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
// Buttons share one Tab stop. Preserve native cursor and menu keys on the
// search and filter controls, which have their own Tab stops.
#[cfg(target_arch = "wasm32")]
fn rove(scope: ScopeId, event: Option<&KeyboardEvent>) {
    use wasm_bindgen::JsCast;
    use web_sys::HtmlElement;
    let Some(bar) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(&dom_id(scope)))
    else {
        return;
    };
    let Ok(nodes) = bar.query_selector_all(
        ".ui-toolbar-action > button:enabled, .ui-toolbar-more .ui-menu-trigger:enabled",
    ) else {
        return;
    };
    let buttons: Vec<_> = (0..nodes.length())
        .filter_map(|i| nodes.get(i)?.dyn_into::<HtmlElement>().ok())
        .filter(|button| button.offset_parent().is_some())
        .collect();
    let count = buttons.len();
    if count == 0
        || buttons
            .iter()
            .any(|button| button.get_attribute("aria-expanded").as_deref() == Some("true"))
    {
        return;
    }
    let focus = bar.owner_document().and_then(|d| d.active_element());
    let current = buttons
        .iter()
        .position(|b| Some(b.as_ref()) == focus.as_ref());
    let next = if let Some(event) = event {
        let Some(index) = current else { return };
        let rtl = bar.matches(":dir(rtl)").unwrap_or(false);
        let next = match event.key() {
            Key::Home => 0,
            Key::End => count - 1,
            Key::ArrowLeft | Key::ArrowRight => {
                if (event.key() == Key::ArrowRight) ^ rtl {
                    (index + 1) % count
                } else {
                    (index + count - 1) % count
                }
            }
            _ => return,
        };
        event.prevent_default();
        event.stop_propagation();
        next
    } else {
        current
            .or_else(|| buttons.iter().position(|b| b.tab_index() == 0))
            .unwrap_or_default()
    };
    for (index, button) in buttons.iter().enumerate() {
        button.set_tab_index(if index == next { 0 } else { -1 });
    }
    if event.is_some() {
        let _ = buttons[next].focus();
    }
}

pub(crate) const CSS: &str = r#"
.ui-toolbar {
  display:flex; flex-wrap:nowrap; align-items:center; gap:var(--space-2);
  container:ui-toolbar / inline-size; min-inline-size:0; inline-size:100%;
}
.ui-toolbar-action,.ui-toolbar-more { display:none }
.ui-toolbar-action { min-inline-size:0; max-inline-size:100% }
.ui-toolbar-action[data-priority=primary],.ui-toolbar-more[data-tier=primary] { display:flex }
.ui-toolbar-more,.ui-toolbar-action:has([data-square]) { flex:none }
.ui-toolbar-more .ui-menu-trigger { --control-height:max(var(--size-sm),var(--ui-target)); --control-padding:var(--space-2) }
@container ui-toolbar (width >= 32rem) {
  .ui-toolbar-action[data-priority=secondary],.ui-toolbar-more[data-tier=secondary] { display:flex }
  .ui-toolbar-more[data-tier=primary] { display:none }
}
@container ui-toolbar (width >= 52rem) {
  .ui-toolbar-action[data-priority=tertiary],.ui-toolbar-more[data-tier=tertiary] { display:flex }
  .ui-toolbar-more[data-tier=secondary] { display:none }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use ToolbarPriority::*;

    #[test]
    fn only_displaced_actions_appear_in_more_with_their_original_state() {
        let actions = [
            ToolbarAction::new("Save", Primary, || {}),
            ToolbarAction::new("Wrap", Secondary, || {}).pressed(true),
            ToolbarAction::new("Copy", Tertiary, || {})
                .icon(Glyph::Copy)
                .disabled(true),
            ToolbarAction::new("Export", Overflow, || {}).pending(Some("Exporting".into())),
        ];
        let copy = MenuItem::new("2", "Copy").icon(Glyph::Copy).disabled(true);
        let busy = MenuItem::new("3", "Exporting").toolbar_state(None, None, true);
        assert_eq!(
            overflow(&actions, Primary),
            [
                MenuItem::new("1", "Wrap").checked(true),
                copy.clone(),
                busy.clone()
            ]
        );
        assert_eq!(overflow(&actions, Secondary), [copy, busy.clone()]);
        assert_eq!(overflow(&actions, Tertiary), [busy]);
        assert!(overflow(&actions[..1], Primary).is_empty());
    }

    #[test]
    fn overflow_preserves_the_control_target_and_pending_explanation() {
        let mut dom = VirtualDom::new(|| {
            let action = ToolbarAction::new("Publish", Secondary, || {})
                .pending(Some("Publishing".into()))
                .controls("draft")
                .described_by("progress");
            rsx! {
                DropdownMenu { id: "export", label: "More", items: overflow(&[action], Primary),
                    initial_open: true, on_select: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        for attribute in [
            "aria-label=\"Publishing\"",
            "aria-disabled=\"true\"",
            "aria-busy=\"true\"",
            "aria-controls=\"draft\"",
            "aria-describedby=\"progress\"",
        ] {
            assert!(html.contains(attribute), "{attribute}");
        }
    }

    #[test]
    fn toolbar_renders_one_row_and_names_the_matching_menu_triggers() {
        let html = dioxus::ssr::render_element(rsx! {
            Toolbar { label: "Draft", actions: vec![
                ToolbarAction::new("Save", Primary, || {}),
                ToolbarAction::new("Copy", Secondary, || {}),
                ToolbarAction::new("History", Tertiary, || {}),
            ] }
        });
        assert!(html.contains("role=\"toolbar\" aria-label=\"Draft\""));
        for tier in ["primary", "secondary", "tertiary"] {
            assert!(html.contains(&format!("data-priority=\"{tier}\"")));
        }
        assert_eq!(html.matches("aria-label=\"More for Draft\"").count(), 2);
        assert!(!html.contains("data-tier=\"tertiary\""));
        assert!(CSS.contains("flex-wrap:nowrap"));
        assert_eq!(CSS.matches("@container ui-toolbar").count(), 2);
        assert!(CSS.contains(".ui-toolbar-more[data-tier=secondary] { display:none }"));
    }

    #[test]
    fn command_copies_dispatch_once_and_block_disabled_or_busy_actions() {
        let calls = Rc::new(RefCell::new(0));
        let next = calls.clone();
        let action = ToolbarAction::new("Apply", Secondary, move || *next.borrow_mut() += 1);
        action.clone().disabled(true).activate();
        action.clone().pending(Some("Applying".into())).activate();
        assert_eq!(*calls.borrow(), 0);
        action.clone().activate();
        assert_eq!(*calls.borrow(), 1);
    }
}
