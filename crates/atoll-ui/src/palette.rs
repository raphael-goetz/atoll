use crate::{Button, ButtonVariant, Glyph, Icon, Review, overlay::Panel};
use dioxus::prelude::*;

/// Palette choices can navigate or request approval. They cannot execute writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandIntent {
    /// Open a route and focus its heading.
    Navigate(String),
    /// Present this proposal for scoped confirmation.
    Review(Review),
}

/// One permitted result. Use stable IDs without whitespace and put recent
/// destinations first. Filtering is synchronous, with no outstanding requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// Local ID used in active-descendant references.
    pub id: String,
    /// Group heading.
    pub group: String,
    /// Verb and target.
    pub label: String,
    /// Additional searchable context.
    pub context: String,
    /// Optional keyboard equivalent.
    pub shortcut: Option<String>,
    /// Leading decorative mark.
    pub icon: Glyph,
    /// Typed operation passed to the owner.
    pub intent: CommandIntent,
}

fn matches<'a>(commands: &'a [Command], query: &str) -> Vec<&'a Command> {
    let query = query.trim().to_lowercase();
    let mut groups: Vec<(&str, Vec<&Command>)> = Vec::new();
    for cmd in commands {
        if ![&cmd.group, &cmd.label, &cmd.context]
            .iter()
            .any(|s| s.to_lowercase().contains(&query))
        {
            continue;
        }
        if let Some((_, group)) = groups.iter_mut().find(|(key, _)| *key == cmd.group) {
            group.push(cmd);
        } else {
            groups.push((&cmd.group, vec![cmd]));
        }
    }
    groups.into_iter().flat_map(|(_, group)| group).collect()
}

/// Search permitted commands, grouping matches without changing their order
/// within a group. Mount on demand, remove after either callback.
#[component]
pub fn CommandPalette(
    id: String,
    commands: Vec<Command>,
    on_select: EventHandler<CommandIntent>,
    on_dismiss: EventHandler<()>,
    #[props(default)] initial_query: String,
) -> Element {
    let mut query = use_signal(|| initial_query);
    let mut highlighted = use_signal(|| None::<String>);
    let items = matches(&commands, &query());
    let count = items.len();
    let index = items
        .iter()
        .position(|c| Some(&c.id) == highlighted.read().as_ref())
        .unwrap_or_default();
    let active = items.get(index).map(|c| format!("{id}-option-{}", c.id));
    let choices: Vec<_> = items
        .iter()
        .map(|c| (c.id.clone(), c.intent.clone()))
        .collect();
    let field_id = format!("{id}-search");
    let clear_id = field_id.clone();
    #[cfg(target_arch = "wasm32")]
    use_effect(use_reactive((&active,), |(active,)| {
        if let Some(el) =
            active.and_then(|id| web_sys::window()?.document()?.get_element_by_id(&id))
        {
            let options = web_sys::ScrollIntoViewOptions::new();
            options.set_block(web_sys::ScrollLogicalPosition::Nearest);
            el.scroll_into_view_with_scroll_into_view_options(&options);
        }
    }));
    rsx! {
        Panel { id: id.clone(), class: "ui-palette", initial: "input", on_dismiss,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", "Find a command" }
                Button { label: "Close", variant: ButtonVariant::Quiet, icon: Glyph::Close, icon_only: true, on_press: on_dismiss }
            }
            input {
                id: field_id, role: "combobox", aria_label: "Search commands and groups", aria_controls: "{id}-results",
                aria_expanded: "true", aria_autocomplete: "list", aria_activedescendant: active,
                autocomplete: "off", placeholder: "Search commands and groups", value: "{query}",
                oninput: move |e| { query.set(e.value()); highlighted.set(None); },
                onkeydown: move |event| {
                    if event.is_composing() || !event.default_action_enabled() || count == 0 {return;}
                    let next = match event.key() {
                        Key::ArrowUp => (index + count - 1) % count,
                        Key::ArrowDown => (index + 1) % count,
                        Key::Enter => {
                            event.prevent_default();
                            if !event.is_auto_repeating() {on_select.call(choices[index].1.clone());}
                            return;
                        }
                        _ => return,
                    };
                    event.prevent_default();
                    highlighted.set(Some(choices[next].0.clone()));
                }
            }
            div { id: "{id}-results", role: "listbox", aria_label: "Commands",
                for (i, cmd) in items.iter().enumerate() {
                    if i == 0 || items[i-1].group != cmd.group {
                        div { role: "presentation", class: "ui-eyebrow", "{cmd.group}" }
                    }
                    {
                        let intent = cmd.intent.clone();
                        rsx! {
                            div { key: "{cmd.id}", id: "{id}-option-{cmd.id}", role: "option", aria_selected: "{i == index}",
                                aria_label: "{cmd.group}, {cmd.label}, {cmd.context}",
                                onmousedown: move |event| event.prevent_default(),
                                onclick: move |_| on_select.call(intent.clone()),
                                Icon { glyph: cmd.icon }
                                strong { "{cmd.label}" }
                                span { class: "ui-caption", "{cmd.context}" }
                                if let Some(hint) = &cmd.shortcut { kbd { "{hint}" } }
                                if i == index { Icon { glyph: Glyph::ArrowRight } }
                            }
                        }
                    }
                }
            }
            div { class: "ui-row",
                span { role: "status",
                    if count == 0 { "No commands found" }
                    else if count == 1 { "1 command" }
                    else { "{count} commands" }
                }
                if count == 0 {
                    Button { label: "Clear", on_press: move |_| {
                        query.set(String::new());
                        highlighted.set(None);
                        crate::focus_id(&clear_id);
                    } }
                }
            }
            footer { class: "ui-caption", "↑ ↓ Move · Enter Choose · Esc Close" }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui dialog.ui-palette { gap: var(--space-3); max-block-size: min(560px,80dvh) }
.ui-palette input { min-block-size: var(--size-lg); padding-inline: var(--space-4); background: var(--canvas); border: 1px solid var(--edge); border-radius: var(--radius-control) }
.ui-palette input:hover { border-color: var(--accent) }
.ui-palette [role=listbox] { overflow: auto; min-block-size: var(--space-10) }
.ui-palette .ui-eyebrow { padding: var(--space-2) var(--space-3) }
.ui-palette [role=option] { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); cursor: pointer;
  min-block-size: max(var(--ui-target),var(--space-10)); padding: var(--space-1) var(--space-3); border-radius: var(--radius-control) }
.ui-palette [role=option]:hover { background: var(--raised) }
.ui-palette [role=option][aria-selected=true] { background: var(--selected); color: var(--accent) }
.ui-palette .ui-caption { margin-inline-end: auto }
.ui-palette footer { display: flex; align-items: center; min-block-size: var(--size-md) }
"#;
