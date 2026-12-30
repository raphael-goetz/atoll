use crate::{Button, ButtonVariant, Glyph, Icon, Review, overlay::Panel};
use dioxus::prelude::*;
use std::ops::Range;

/// Palette choices can navigate or request approval. They cannot execute writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandIntent {
    /// Open a route and focus its heading.
    Navigate(String),
    /// Show a local result without putting its key in the browser address.
    Inspect(String),
    /// Go on with this text in the owner's own search. Never put it in an
    /// address, because it can be a name.
    Find(String),
    /// Present this proposal for scoped confirmation.
    Review(Review),
    /// Open a registered workflow, provided its owner and name still match.
    Action {
        /// Mounted component that registered this workflow.
        owner: usize,
        /// Position in the owner's action list.
        index: usize,
        /// Expected name, checked again before invoking it.
        name: String,
    },
}

/// One permitted result. Use stable IDs without whitespace and put recent
/// destinations first. The palette filters the supplied choices synchronously.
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

fn matches<'a>(commands: &'a [Command], needle: &str, studio: bool) -> Vec<&'a Command> {
    if studio && needle.is_empty() {
        let actions = commands.iter().filter(|cmd| cmd.group == "Do").take(6);
        let places = commands
            .iter()
            .filter(|cmd| cmd.group == "Go to" && cmd.id.starts_with("place-"));
        return actions.chain(places).collect();
    }
    let mut groups: Vec<(&str, Vec<&Command>)> = Vec::new();
    for cmd in commands {
        if studio && cmd.group == "Operations" && !needle.contains('.') {
            continue;
        }
        if !needle.is_empty()
            && ![&cmd.group, &cmd.label, &cmd.context]
                .iter()
                .any(|s| s.to_lowercase().contains(needle))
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

// Lowercasing can change the number of bytes and even expand a character.
// Map matches back to whole source characters so we never slice a label at
// an offset taken from a different string.
fn match_ranges(text: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let mut hits = lower.match_indices(needle).peekable();
    let mut ranges = Vec::new();
    let mut bytes = 0;
    let mut start = None;
    for (offset, ch) in text.char_indices() {
        let Some(&(index, hit)) = hits.peek() else {
            break;
        };
        bytes += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if index < bytes {
            let from = *start.get_or_insert(offset);
            if index + hit.len() <= bytes {
                ranges.push(from..offset + ch.len_utf8());
                hits.next();
                start = None;
            }
        }
    }
    ranges
}

fn marked_text(text: &str, needle: &str) -> Element {
    let mut end = 0;
    let mut parts = Vec::new();
    for range in match_ranges(text, needle) {
        let prefix = &text[end..range.start];
        end = range.end;
        parts.push((prefix, &text[range]));
    }
    let tail = &text[end..];
    rsx! {
        for (prefix, hit) in parts {
            "{prefix}"
            mark { "{hit}" }
        }
        "{tail}"
    }
}

/// Search permitted commands, grouping matches without changing their order
/// within a group. Mount on demand, remove after either callback.
/// `fallback` may add one last choice for the text as it was typed.
/// Set `pending` while refreshing permissions, or supply safe guidance in
/// `error` on failure. Both hide previous results and retain the search field
/// and query. An error takes precedence over a pending refresh.
#[component]
pub fn CommandPalette(
    id: String,
    commands: Vec<Command>,
    on_select: EventHandler<CommandIntent>,
    on_dismiss: EventHandler<()>,
    #[props(default)] initial_query: String,
    /// Share the text with the owner when it can search beyond the local choices.
    query: Option<Signal<String>>,
    /// Progress or limits for additional results. Local choices stay available.
    search_status: Option<String>,
    #[props(default)] pending: bool,
    error: Option<String>,
    fallback: Option<Callback<String, Option<Command>>>,
    #[props(default)] studio: bool,
) -> Element {
    let local = use_signal(|| initial_query);
    let mut query = query.unwrap_or(local);
    let mut highlighted = use_signal(|| None::<String>);
    let needle = query.read().trim().to_lowercase();
    let loading = pending && error.is_none();
    let unavailable = loading || error.is_some();
    let last = fallback
        .filter(|_| !unavailable && !needle.is_empty())
        .and_then(|offer| offer.call(query.read().trim().to_owned()));
    let mut items = if unavailable {
        Vec::new()
    } else {
        matches(&commands, &needle, studio)
    };
    items.extend(&last);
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
            options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
            el.scroll_into_view_with_scroll_into_view_options(&options);
        }
    }));
    let prompt = if studio {
        "Find a page, a player or an action"
    } else {
        "Search commands and groups"
    };
    rsx! {
        Panel { id: id.clone(), class: "ui-palette", initial: "input", on_dismiss,
            header { class: "ui-panel-title",
                h2 { id: "{id}-title", "Find a command" }
                if studio { Icon { glyph: Glyph::Search, size: 20 } }
                Button { label: "Close", variant: ButtonVariant::Quiet, icon: Glyph::Close, icon_only: true, on_press: on_dismiss }
            }
            input {
                id: field_id, role: "combobox", aria_label: prompt, aria_controls: "{id}-results",
                aria_expanded: "true", aria_autocomplete: "list", aria_activedescendant: active,
                aria_describedby: unavailable.then(|| format!("{id}-notice")),
                readonly: error.is_some(),
                autocomplete: "off", placeholder: prompt, value: "{query}",
                oninput: move |e| { query.set(e.value()); highlighted.set(None); },
                onkeydown: move |event| {
                    if event.is_composing() || !event.default_action_enabled()
                        || !event.modifiers().is_empty() || count == 0 {return;}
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
            div { id: "{id}-results", role: "listbox", aria_label: "Commands", aria_busy: loading.then_some("true"),
                for (i, cmd) in items.iter().enumerate() {
                    if i == 0 || items[i-1].group != cmd.group {
                        div { role: "presentation", class: "ui-eyebrow", {marked_text(&cmd.group, &needle)} }
                    }
                    {
                        let intent = cmd.intent.clone();
                        let context = if studio && matches!(cmd.group.as_str(), "Do" | "Go to" | "Account") { "" } else { &cmd.context };
                        rsx! {
                            div { key: "{cmd.id}", id: "{id}-option-{cmd.id}", role: "option", aria_selected: "{i == index}",
                                aria_label: "{cmd.group}, {cmd.label}, {context}",
                                onmousedown: move |event| event.prevent_default(),
                                onclick: move |_| on_select.call(intent.clone()),
                                Icon { glyph: cmd.icon }
                                strong { {marked_text(&cmd.label, &needle)} }
                                span { class: "ui-caption", {marked_text(context, &needle)} }
                                if let Some(hint) = &cmd.shortcut { kbd { "{hint}" } }
                                if i == index { Icon { glyph: Glyph::ArrowRight } }
                            }
                        }
                    }
                }
            }
            div { class: "ui-row", "data-search-status": search_status.is_some().then_some("true"),
                if let Some(message) = &error {
                    span { id: "{id}-notice", role: "alert", "{message}" }
                } else {
                    span { role: "status", id: loading.then(|| format!("{id}-notice")),
                        if loading { "Loading commands" }
                        else if let Some(message) = &search_status { "{message}" }
                        else if count == 0 { "No commands found" }
                        else if count == 1 { "1 command" }
                        else { "{count} commands" }
                    }
                }
                if !unavailable && count == 0 && !needle.is_empty() {
                    Button { label: "Clear", on_press: move |_| {
                        query.set(String::new());
                        highlighted.set(None);
                        crate::focus_id(&clear_id);
                    } }
                }
            }
            footer { class: "ui-caption",
                if count == 0 {
                    span { kbd { "Esc" } "Close" }
                } else if commands.len() == 1 {
                    "↑ ↓ Move · Enter Choose · Esc Close"
                } else {
                    if count > 1 {
                        span { kbd { "↑" } kbd { "↓" } "Move" }
                    }
                    span { kbd { "Enter" } "Choose" }
                    span { kbd { "Esc" } "Close" }
                }
            }
        }
    }
}

pub(crate) const CSS: &str = r#"
.ui dialog.ui-palette { gap: var(--space-3) }
@media (width >= 768px) { .ui dialog.ui-palette { max-block-size: min(560px,80dvh) } }
.ui-palette input { flex: none; min-block-size: var(--size-lg); padding: var(--space-2) var(--space-3);
  background: var(--canvas); border: var(--stroke-hairline) solid var(--edge); border-radius: var(--radius-control) }
.ui-palette input:hover,.ui-force-hover .ui-palette input { border-color: var(--edge-strong,var(--text)) }
.ui-palette input:read-only { color: var(--muted); border-color: var(--border) }
.ui-palette [role=alert] { color: var(--danger) }
.ui-force-focus .ui-palette input { outline: var(--stroke-focus) solid var(--focus); outline-offset: var(--stroke-offset) }
.ui-palette [role=listbox] { flex: 1 1 auto; overflow: auto; position: relative; overscroll-behavior: contain; min-block-size: var(--space-10) }
.ui-palette [role=listbox]:empty { min-block-size: 0; flex: none }
.ui-palette .ui-eyebrow { padding: var(--space-2) var(--space-3) }
.ui-palette [role=option] + .ui-eyebrow { margin-block-start: var(--space-2); border-block-start: var(--stroke-hairline) solid var(--card-edge) }
.ui-palette [role=option] { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-2); cursor: pointer;
  min-block-size: max(var(--ui-target),var(--space-10)); padding: var(--space-1) var(--space-3);
  border: var(--stroke-strong) solid transparent; border-radius: var(--radius-control) }
.ui-palette [role=option]:hover,.ui-force-hover .ui-palette [role=option]:last-child {
  background: var(--raised); border-color: var(--card-edge-hover,var(--edge)) }
.ui-palette [role=option][aria-selected=true] { background: var(--selected); border-inline-start-color: var(--focus); color: var(--text) }
.ui-palette [role=option] strong { font: var(--type-body); font-weight: 600; letter-spacing: var(--tracking-body) }
.ui-palette [role=option] .ui-caption { margin-inline-end: auto; font: var(--type-body); letter-spacing: var(--tracking-body); text-transform: none }
.ui-palette [role=option][aria-selected=true] .ui-caption { color: inherit }
.ui-palette mark { background: var(--tag-yellow,var(--action)); color: var(--on-tag-yellow,var(--on-action));
  text-decoration: underline; text-underline-offset: 0.1em }
.ui-palette > .ui-row { justify-content: space-between }
.ui-palette footer { display: flex; flex-wrap: wrap; align-items: center; gap: var(--space-3); min-block-size: var(--size-md);
  padding-block-start: var(--space-3); border-block-start: var(--stroke-hairline) solid var(--card-edge);
  font: var(--type-body); letter-spacing: var(--tracking-body); text-transform: none }
.ui-palette footer > span { display: inline-flex; gap: var(--space-1h); align-items: center }
.ui .ui-palette kbd,.ui-palette footer:not(:has(span)) { background: var(--canvas); color: var(--text); border-radius: var(--radius-sm);
  border: var(--stroke-hairline) solid var(--edge); border-block-end-width: var(--stroke-strong); padding: var(--space-half) var(--space-1h);
  font: var(--type-label); letter-spacing: var(--tracking-label); text-transform: none }
.ui-palette footer:not(:has(span)) { align-self: flex-start }
.ui-studio dialog.ui-palette { gap:0; inline-size:min(42.5rem,calc(100vw - 2rem)); margin-block:clamp(1rem,12vh,7rem) auto;
  padding:0; max-block-size:min(74dvh,38rem); background:var(--card); border:1px solid var(--border) }
.ui-studio .ui-palette .ui-panel-title { position:absolute; inset:0 0 auto; padding:0 var(--space-4);
  min-block-size:3.75rem; border:0; pointer-events:none; justify-content:space-between }
.ui-studio .ui-palette .ui-panel-title button { pointer-events:auto }
.ui-studio .ui-palette h2,.ui-studio .ui-palette footer,.ui-studio .ui-palette:has([role=option]) > .ui-row:not([data-search-status]) {
  position:absolute; inline-size:1px; block-size:1px; padding:0; overflow:hidden; clip-path:inset(50%) }
.ui-studio .ui-palette input { min-block-size:3.75rem; padding-inline:3.375rem; border:0;
  border-block-end:1px solid var(--border); background:transparent; font:400 1.25rem/1.4 var(--font-body) }
.ui-studio .ui-palette input { margin:var(--space-1); inline-size:calc(100% - var(--space-2)) }
.ui-studio .ui-palette [role=option],.ui-studio .ui-palette > .ui-row { min-block-size:2.875rem;
  gap:.875rem; padding:.375rem 1.25rem; border:0 }
.ui-studio .ui-palette [role=option] strong { font-weight:500 }
.ui-studio .ui-palette .ui-eyebrow { border:0; margin:0; padding:1rem 1.25rem .25rem; color:var(--muted) }
.ui-studio .ui-palette mark { background:transparent; color:inherit; font-weight:700; text-decoration:none }
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn studio_keeps_technical_names_behind_a_dot_or_the_console() {
        let mut items = commands();
        items[0].group = "Operations".into();
        items[0].label = "group.scale".into();
        assert!(matches(&items, "", true).is_empty());
        assert!(matches(&items, "scale", true).is_empty());
        assert_eq!(matches(&items, "group.", true), [&items[0]]);
        items[0].group = "Developer console".into();
        assert_eq!(matches(&items, "scale", true), [&items[0]]);
    }

    #[test]
    fn a_blank_studio_search_offers_six_actions_then_only_the_primary_places() {
        let mut items = commands();
        items[0].group = "Go to".into();
        items[0].id = "place-home".into();
        items[1].group = "Go to".into();
        items[1].id = "page-trends".into();
        items[1].label = "Trends".into();
        for i in 1..=8 {
            items.push(Command {
                id: format!("action-{i}"),
                group: "Do".into(),
                label: format!("Answer {i}"),
                ..items[2].clone()
            });
        }
        let first = matches(&items, "", true);
        assert_eq!(first.len(), 7);
        assert!(first[..6].iter().all(|c| c.group == "Do"));
        assert_eq!(first[6].id, "place-home");
        assert_eq!(matches(&items, "answer 8", true), [&items[10]]);
        assert_eq!(matches(&items, "trends", true), [&items[1]]);
    }

    fn commands() -> Vec<Command> {
        [
            ("logs", "Recent", "View <Logs>", "Lobby", Some("L")),
            ("archive", "Logs", "Open archive", "Network", None),
            ("audit", "Recent", "Review changes", "Audit logs", None),
        ]
        .map(|(id, group, label, context, hint)| Command {
            id: id.into(),
            group: group.into(),
            label: label.into(),
            context: context.into(),
            shortcut: hint.map(String::from),
            icon: Glyph::Terminal,
            intent: CommandIntent::Navigate(id.into()),
        })
        .into()
    }

    fn render(root: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    #[test]
    fn marks_all_original_characters_even_when_lowercase_changes_width() {
        for (text, query, expected) in [
            ("Log log LOG", "log", vec!["Log", "log", "LOG"]),
            ("İtem → Item", "i", vec!["İ", "I"]),
            ("İtem → Item", "tem", vec!["tem", "tem"]),
            ("界 Kiosk", "kio", vec!["Kio"]),
            ("Kiosk", "", vec![]),
        ] {
            let hits: Vec<_> = match_ranges(text, query)
                .into_iter()
                .map(|range| &text[range])
                .collect();
            assert_eq!(hits, expected);
        }
    }

    #[test]
    fn palette_preserves_groups_and_names_while_marking_the_search_terms() {
        let html = render(|| {
            rsx! {
                CommandPalette { id: "jump", commands: commands(), initial_query: "  lOgS ",
                    on_select: |_| {}, on_dismiss: |_| {} }
            }
        });
        for part in [
            r#"class="ui-palette""#,
            r#"role="dialog""#,
            r#"aria-modal="true""#,
            r#"aria-labelledby="jump-title""#,
            r#"role="combobox""#,
            r#"aria-expanded="true""#,
            r#"aria-controls="jump-results""#,
            r#"aria-activedescendant="jump-option-logs""#,
            r#"id="jump-results" role="listbox""#,
            r#"id="jump-option-logs" role="option" aria-selected="true""#,
            r#"class="ui-eyebrow"><mark>Logs</mark>"#,
            "View &#60;<mark>Logs</mark>&#62;",
            "Audit <mark>logs</mark>",
            "<kbd>L</kbd>",
            "<kbd>Enter</kbd>",
            "<kbd>Esc</kbd>",
            "3 commands",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        assert_eq!(html.matches("aria-selected=\"true\"").count(), 1);
        assert_eq!(html.matches("<mark>").count(), 3);
        assert!(
            html.find("jump-option-audit").unwrap() < html.find("jump-option-archive").unwrap()
        );
    }

    #[test]
    fn a_partial_search_keeps_local_choices_and_never_reports_a_false_miss() {
        let html = render(|| {
            let query = use_signal(|| "Logs".to_owned());
            rsx! {
                CommandPalette { id: "partial", commands: commands(), query,
                    search_status: "More matches are available.", on_select: |_| {}, on_dismiss: |_| {} }
                CommandPalette { id: "checking", commands: vec![], query,
                    search_status: "Checking for matches…", on_select: |_| {}, on_dismiss: |_| {} }
            }
        });
        assert!(html.contains("partial-option-logs"));
        assert!(html.contains("More matches are available."));
        assert!(html.contains("Checking for matches…"));
        assert!(!html.contains("No commands found"));
    }

    #[test]
    fn empty_palette_has_clear_and_no_dangling_active_descendant() {
        let html = render(|| {
            rsx! {
                CommandPalette { id: "empty", commands: commands(), initial_query: "Cove",
                    on_select: |_| {}, on_dismiss: |_| {} }
            }
        });
        assert!(html.contains(r#"role="status">No commands found"#));
        assert!(html.contains("Clear"));
        assert!(!html.contains("aria-activedescendant"));
        assert!(!html.contains(r#"role="option""#));
        assert!(!html.contains("<mark>"));
    }

    #[test]
    fn the_last_choice_keeps_the_typed_text_and_needs_some() {
        let html = render(|| {
            let offer = use_callback(|text: String| {
                Some(Command {
                    id: "earlier".into(),
                    group: "Players".into(),
                    label: format!("Look for “{text}”"),
                    context: String::new(),
                    shortcut: None,
                    icon: Glyph::Search,
                    intent: CommandIntent::Find(text),
                })
            });
            rsx! {
                CommandPalette { id: "typed", commands: commands(), initial_query: " Logs", fallback: offer,
                    on_select: |_| {}, on_dismiss: |_| {} }
                CommandPalette { id: "blank", commands: commands(), fallback: offer,
                    on_select: |_| {}, on_dismiss: |_| {} }
                CommandPalette { id: "busy", commands: commands(), initial_query: "Logs", pending: true, fallback: offer,
                    on_select: |_| {}, on_dismiss: |_| {} }
            }
        });
        assert_eq!(html.matches("-option-earlier\"").count(), 1);
        let last = html.find("typed-option-earlier").unwrap();
        assert!(html.find("typed-option-archive").unwrap() < last);
        assert!(html.contains("4 commands"));
        assert!(html.contains("aria-label=\"Players, Look for “Logs”, \""));
    }

    #[test]
    fn pending_and_failed_queries_never_offer_outdated_commands() {
        let html = render(|| {
            rsx! {
                CommandPalette { id: "busy", commands: commands(), pending: true,
                    on_select: |_| {}, on_dismiss: |_| {} }
                CommandPalette { id: "failed", commands: commands(), error: "Reconnect and try again.",
                    on_select: |_| {}, on_dismiss: |_| {} }
            }
        });
        for part in [
            r#"aria-describedby="busy-notice""#,
            r#"aria-busy="true""#,
            r#"id="busy-notice">Loading commands"#,
            r#"aria-describedby="failed-notice""#,
            r#"id="failed-notice" role="alert">Reconnect and try again."#,
            "readonly",
        ] {
            assert!(html.contains(part), "missing {part} in {html}");
        }
        for part in [
            "aria-activedescendant",
            r#"role="option""#,
            "Clear",
            "disabled",
        ] {
            assert!(!html.contains(part), "unexpected {part} in {html}");
        }
    }
}
