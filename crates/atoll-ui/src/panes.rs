//! Text tools for Studio. Owners supply authorized, scoped data and handle operations.
//! Server output admits only a small palette of game colors, never HTML or ANSI.

use crate::{
    Button, Connection, ConnectionStatus, ControlSize, Glyph, Icon, Scope, Toolbar, ToolbarAction,
    ToolbarPriority::{Primary, Secondary, Tertiary},
};
use dioxus::prelude::*;

mod chat;
mod console;
mod editor;
mod frame;
#[cfg(feature = "gallery")]
mod gallery;
mod logs;
mod split;
mod terminal;

pub use console::*;
pub use editor::*;
pub use frame::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use logs::*;
pub use split::*;
use terminal::*;

/// A field classified by its producer before constructing a transcript.
pub enum Fragment<'a> {
    /// Text the current viewer may read and copy.
    Visible(&'a str),
    /// A protected value. Its contents never enter the view model.
    Protected,
}

/// Inert, display-safe transcript data, shared by rendering, search, recall and export.
///
/// Apply the server's data policy before sending anything to Studio. This type
/// takes an explicit classification because text alone cannot reveal permissions.
#[derive(Clone, PartialEq, Eq)]
pub struct Transcript(String);

impl Transcript {
    /// Replace protected fields and make terminal control characters visible.
    pub fn redacted<'a>(parts: impl IntoIterator<Item = Fragment<'a>>) -> Self {
        let mut text = String::new();
        for part in parts {
            match part {
                Fragment::Protected => text.push_str("[redacted]"),
                Fragment::Visible(value) => text.extend(value.chars().map(|c| match c {
                    '\u{1b}' => '␛',
                    '\n' => '␊',
                    '\r' => '␍',
                    c if c.is_control() => '�',
                    _ => c,
                })),
            }
        }
        Self(text)
    }

    /// Redacted source. Server output may contain game color markers.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Tools {
    query: Signal<String>,
    cursor: Signal<usize>,
    wrap: Signal<bool>,
}

fn use_tools(wrapped: bool, initial_query: &str) -> Tools {
    Tools {
        query: use_signal(|| initial_query.to_owned()),
        cursor: use_signal(|| 0),
        wrap: use_signal(|| wrapped),
    }
}

impl Tools {
    fn index(self, total: usize) -> usize {
        (self.cursor)().min(total.saturating_sub(1))
    }

    fn step(mut self, count: usize, backwards: bool) {
        if count > 0 {
            let offset = if backwards { count - 1 } else { 1 };
            self.cursor.set((self.index(count) + offset) % count);
        }
    }
}

#[component]
fn FindText(mut tools: Tools, count: usize) -> Element {
    let position = tools.index(count) + 1;
    let query = (tools.query)();
    rsx! {
        label { class: "ui-pane-field",
            span { class: "ui-pane-find-label", "Find" }
            input {
                r#type: "search", aria_label: "Find", placeholder: "Find text", value: "{query}",
                oninput: move |event| {
                    tools.query.set(event.value());
                    tools.cursor.set(0);
                },
                onkeydown: move |event| {
                    if event.default_action_enabled() && !event.is_composing() && event.key() == Key::Enter {
                        event.prevent_default();
                        tools.step(count, event.modifiers().contains(Modifiers::SHIFT));
                    }
                }
            }
        }
        if !query.is_empty() {
            span { role: "status",
                if count == 0 { "No matches" } else { "{position} of {count}" }
            }
        }
    }
}

fn use_text_actions(
    mut tools: Tools,
    count: usize,
    text: String,
    copy_label: &str,
) -> (Vec<ToolbarAction>, Element) {
    let mut actions = Vec::new();
    if !tools.query.read().is_empty() {
        for (label, icon, previous) in [
            ("Find previous", Glyph::ChevronUp, true),
            ("Find next", Glyph::ChevronDown, false),
        ] {
            actions.push(
                ToolbarAction::new(label, Secondary, move || tools.step(count, previous))
                    .disabled(count == 0)
                    .icon_only(icon),
            );
        }
    }
    actions.push(
        ToolbarAction::new("Wrap", Secondary, move || tools.wrap.toggle()).pressed((tools.wrap)()),
    );
    let (copy, feedback) = use_copy_action(text, copy_label, Tertiary);
    actions.push(copy);
    (actions, feedback)
}

/// Copy the current text on activation. Feedback describes the last completed
/// attempt so a toolbar, field or command can announce success or failure.
pub fn use_copy(text: String) -> (EventHandler<()>, Signal<&'static str>) {
    let mut feedback = use_signal(|| "");
    let mut attempt = use_signal(|| 0u64);
    let copy_text = use_callback(move |()| {
        let text = text.clone();
        let ticket = attempt().wrapping_add(1);
        attempt.set(ticket);
        feedback.set("");
        spawn(async move {
            let copied = copy(&text).await;
            if attempt() != ticket {
                return;
            }
            if copied {
                feedback.set("Copied");
                #[cfg(target_arch = "wasm32")]
                {
                    gloo_timers::future::TimeoutFuture::new(2000).await;
                    if attempt() == ticket {
                        feedback.set("");
                    }
                }
            } else {
                feedback.set("Select the text to copy it manually.");
            }
        });
    });
    (copy_text, feedback)
}

fn use_copy_action(
    text: String,
    label: &str,
    priority: crate::ToolbarPriority,
) -> (ToolbarAction, Element) {
    let disabled = text.is_empty();
    let (copy_text, feedback) = use_copy(text);
    let action = ToolbarAction::new(label, priority, move || copy_text.call(()))
        .disabled(disabled)
        .icon(if feedback() == "Copied" {
            Glyph::Check
        } else {
            Glyph::Copy
        });
    (
        action,
        rsx! { span { role: "status", class: "ui-pane-meta ui-copy-status", "{feedback}" } },
    )
}

async fn copy(_text: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window().filter(|w| w.is_secure_context()) {
        let clipboard = window.navigator().clipboard();
        if !wasm_bindgen::JsValue::from(clipboard.clone()).is_undefined() {
            return wasm_bindgen_futures::JsFuture::from(clipboard.write_text(_text))
                .await
                .is_ok();
        }
    }
    false
}

fn highlighted(text: &str, query: &str) -> Element {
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

#[cfg(target_arch = "wasm32")]
fn element(id: &str) -> Option<web_sys::Element> {
    web_sys::window()?.document()?.get_element_by_id(id)
}

// Only scroll the document surface inside the pane. scrollIntoView would
// also move the surrounding page or drawer, and a row can be wider than it.
fn reveal(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(row) = element(_id)
        && let Ok(Some(view)) = row.closest(".ui-code-editor pre, .ui-pane-body")
    {
        let hit = row.query_selector("mark").ok().flatten().unwrap_or(row);
        let bounds = hit.get_bounding_client_rect();
        let viewport = view.get_bounding_client_rect();
        let dx = reveal_offset(
            bounds.left() - viewport.left(),
            bounds.width(),
            view.client_width(),
        );
        let dy = reveal_offset(
            bounds.top() - viewport.top(),
            bounds.height(),
            view.client_height(),
        );
        view.set_scroll_left(view.scroll_left() + dx);
        view.set_scroll_top(view.scroll_top() + dy);
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn reveal_offset(start: f64, length: f64, available: i32) -> i32 {
    let available = f64::from(available);
    if start < 0.0 || length > available {
        start.floor() as i32
    } else {
        (start + length - available).max(0.0).ceil() as i32
    }
}

pub(crate) const CSS: &str = r#"
.ui-pane {
  min-inline-size:0; color:var(--text); background:var(--card,var(--surface));
  border:var(--stroke-hairline) solid var(--card-edge); border-radius:var(--radius-panel);
  font-variant-numeric:tabular-nums; container:ui-pane / inline-size;
}
.ui-pane:fullscreen {
  display:flex; flex-direction:column; inline-size:100%; block-size:100%; overflow:auto; border:0;
}
.ui-pane:fullscreen > * { flex:none }
.ui-pane:fullscreen > .ui-pane-body { flex:1 0 200px; max-block-size:none }
.ui-pane-bar,.ui-pane-foot {
  display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2);
  min-block-size:var(--layout-toolbar); padding:var(--space-1h) var(--space-3);
}
.ui-pane-bar { border-block-end:var(--stroke-hairline) solid var(--card-edge,var(--border)) }
.ui-pane-filters { background:var(--surface); padding-block:var(--space-3) }
.ui-pane-foot { border-block-start:var(--stroke-hairline) solid var(--border); min-block-size:var(--size-md) }
.ui-pane-bar > *, .ui-pane-foot > * { max-inline-size:100% }
/* Heading, the square full-screen button, then any toolbar, in reading order. */
.ui-pane-header { display:grid; grid-template-columns:fit-content(32%) auto minmax(0,1fr) }
.ui-pane-header[data-standalone=true] { grid-template-columns:minmax(0,1fr) auto }
.ui-pane-heading { row-gap:var(--space-1) }
.ui-pane-header .ui-toolbar,.ui-pane-foot .ui-toolbar { justify-content:flex-end }
.ui-pane .ui-toolbar .ui-pane-field { flex:1 1 10rem; max-inline-size:14rem; flex-wrap:nowrap }
.ui-pane .ui-toolbar .ui-pane-field input { flex:1 1 0; inline-size:0; padding-inline:var(--space-2) }
.ui-pane .ui-toolbar [role=status] { font:var(--type-code); white-space:nowrap; overflow:hidden; text-overflow:ellipsis }
.ui-pane .ui-toolbar .ui-field { flex:1 1 12rem; max-inline-size:20rem }
.ui-pane .ui-toolbar > .ui-field { margin-inline-end:auto }
.ui-pane-filters .ui-toolbar { flex:1 1 27rem }
.ui-log-history [id$="-previous"] svg { rotate:180deg }
.ui-log-history .ui-pane-meta { margin-inline-end:auto }
@container ui-toolbar (width < 24rem) {
  .ui-pane-find-label { display:none }
  .ui-pane .ui-toolbar .ui-pane-field { flex-basis:5rem; min-inline-size:var(--ui-target) }
  .ui-pane .ui-toolbar [role=status] { max-inline-size:5rem }
}
.ui-pane-bar h3 {
  font:400 1.75rem/1 var(--font-display,ui-monospace); letter-spacing:normal;
  margin:0; margin-inline-end:auto;
}
.ui-pane-meta { color:var(--muted); font:var(--type-body); letter-spacing:var(--tracking-body) }
.ui-pane-heading .ui-pane-meta:not(.ui-copy-status) { font:var(--type-code); letter-spacing:var(--tracking-code) }
.ui-copy-status:empty { position:absolute }
.ui-pane-bar > .ui-field { flex-flow:row wrap; align-items:center }
.ui-pane-field { display:flex; align-items:center; gap:var(--space-1h); flex-wrap:wrap }
.ui-pane-field,.ui-pane-filters .ui-field label,.ui-log-level {
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase;
}
.ui-pane-field :is(input,textarea) {
  color:var(--text); background:var(--canvas); border:var(--stroke-hairline) solid var(--edge);
  min-inline-size:var(--ui-target); max-inline-size:100%; text-transform:none;
  min-block-size:var(--ui-target); padding-inline:var(--space-3);
  font:var(--type-body); letter-spacing:var(--tracking-body);
}
.ui-pane-field input { inline-size:10rem }
.ui-pane-field :is(input,textarea):hover { border-color:var(--accent) }
.ui-pane-field input::placeholder { color:var(--muted); opacity:1 }
.ui-pane-body,.ui-pane .ui-console-draft,.ui-pane-code,.ui-pane-body pre {
  font:var(--type-code); font-family:var(--font-mono,ui-monospace);
  letter-spacing:var(--tracking-code); tab-size:2;
  color:var(--text); font-variant-numeric:tabular-nums;
}
.ui-pane-body {
  background:var(--canvas); min-block-size:200px; max-block-size:max(200px,45dvh);
  overflow:auto; position:relative; padding:var(--space-3); overscroll-behavior:contain;
}
.ui-pane pre { margin:0 }
.ui-pane [data-wrap=false] :is(.ui-plain,.ui-line,.ui-log-message),
.ui-pane [data-wrap=false] .ui-pane-code { white-space:pre; overflow-wrap:normal }
.ui-pane [data-wrap=true] :is(.ui-plain,.ui-line,.ui-log-message,.ui-pane-code) { white-space:pre-wrap; overflow-wrap:anywhere }
.ui-pane mark { background:var(--selected); color:var(--accent); text-decoration:underline }
.ui-pane [data-match=true] {
  background:var(--raised); outline:var(--stroke-hairline) solid var(--edge); outline-offset:calc(-1 * var(--stroke-hairline));
}
.ui-pane .ui-code-gutter { position:absolute; inset-inline-start:0; inline-size:var(--space-12); text-align:end; user-select:none; color:var(--muted) }
.ui-line { display:block; min-block-size:1lh; position:relative; padding-inline-start:var(--layout-bar) }
.ui-line[data-active=true] { background:var(--raised) }
.ui-code-editor { position:relative; padding:0; block-size:16rem }
.ui-code-editor:has(textarea:focus-visible) {
  outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset);
}
.ui-code-editor pre,.ui-code-editor textarea {
  position:absolute; inset:0; padding:var(--space-3); margin:0;
  inline-size:100%; block-size:100%; border:0; overflow:auto;
  resize:none; background:transparent; scrollbar-gutter:stable;
}
.ui-code-editor pre { pointer-events:none; scrollbar-color:transparent transparent }
.ui-code-editor textarea {
  padding-inline-start:calc(var(--space-3) + var(--layout-bar));
  color:transparent; caret-color:var(--text);
}
.ui-code-error { text-decoration:underline wavy var(--danger); text-decoration-skip-ink:none }
/* Keep the scroll region's focus ring on the surrounding palette. The
   transcript inside uses the dark palette for its fixed chat inks. */
.ui-terminal { background:var(--chat-black); user-select:text }
.ui-terminal[aria-live=polite] { overflow-anchor:none }
.ui-terminal-content { color:var(--text); background:var(--canvas) }
.ui-terminal pre { color:inherit }
.ui-terminal time,.ui-log-source { color:var(--muted) }
.ui-terminal mark,.ui-terminal ::selection {
  background:var(--tag-yellow); color:var(--on-tag-yellow)
}
.ui-pane-jump { justify-content:flex-end; background:var(--canvas-band,var(--surface)) }
.ui-pane-jump .ui-pane-meta { margin-inline-end:auto }
.ui-console-entry:not(:last-child) { margin-block-end:var(--space-4) }
.ui-console-entry > div { display:flex; gap:var(--space-2); flex-wrap:wrap; align-items:center }
.ui-command-prefix { color:var(--chat-aqua) }
.ui-console-prompt { flex:1 1 12rem }
.ui-pane .ui-console-draft { flex:1 1 8rem; min-block-size:var(--size-lg); padding-block:var(--space-3); resize:vertical }
.ui-log-line {
  display:grid; grid-template-columns: max(96px,10ch) max(88px,11ch) max(144px,16ch) minmax(0,1fr);
  align-items:baseline; gap:var(--space-2); overflow-wrap:anywhere; padding-block:var(--space-half);
}
.ui-log-gap { color:var(--chat-gold); border-block:var(--stroke-hairline) dashed var(--muted); margin-block:var(--space-2) }
.ui-log-level {
  display:inline-flex; align-items:center; gap:var(--space-1); justify-self:start;
  padding:var(--space-half) var(--space-1h);
  color:var(--on-tag-neutral); background:var(--tag-neutral);
}
.ui-log-level:is([data-level=Info],[data-level=Running]) {
  color:var(--on-tag-blue); background:var(--tag-blue);
}
.ui-log-level[data-level=Warning] { color:var(--on-tag-yellow); background:var(--tag-yellow) }
.ui-log-level[data-level=Completed] { color:var(--on-tag-green); background:var(--tag-green) }
.ui-log-level:is([data-level=Error],[data-level=Failed]) {
  color:var(--on-tag-red); background:var(--tag-red);
}
@container ui-pane (width < 768px) {
  .ui-pane-filters > .ui-field,.ui-pane-field:not(.ui-console-prompt) { flex:1 1 100% }
  .ui-pane-filters .ui-field-box,.ui-pane-field input { flex:1 1 8rem }
  .ui-pane-header { grid-template-columns:minmax(0,1fr) auto }
  .ui-pane-header > .ui-toolbar { grid-column:1 / -1; justify-content:flex-start }
  .ui-log-line { grid-template-columns:minmax(0,1fr) minmax(0,1fr); gap:0 var(--space-2); margin-block-end:var(--space-2) }
  .ui-log-line .ui-log-source,.ui-log-line .ui-log-message { grid-column:1/-1 }
  .ui-pane-body .ui-log-line .ui-log-message { white-space:pre-wrap; overflow-wrap:anywhere }
}
.ui-pane-examples .ui-preview-focus > .ui-btn {
  outline:var(--stroke-focus) solid var(--focus); outline-offset:var(--stroke-offset)
}
@media (forced-colors:active) {
  .ui-code-editor:has(textarea:focus-visible) { outline-color:Highlight }
  .ui-code-editor pre { visibility:hidden }
  .ui-code-editor textarea { color:CanvasText; caret-color:CanvasText }
  .ui-pane [data-match=true] { border-inline-start:var(--stroke-strong) solid Highlight }
}
"#;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod rendered {
    use super::*;

    fn render(root: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        dioxus::ssr::render(&dom)
    }

    fn scope() -> Scope {
        Scope {
            network: "Driftwood".into(),
            environment: "Preview".into(),
            target: "lobby-3".into(),
        }
    }

    fn example_session() -> ConsoleSession {
        ConsoleSession {
            id: 2,
            scope: scope(),
            group: "Lobby".into(),
            draft: String::new(),
            history: vec![CommandEntry {
                id: 1,
                timestamp: "08:40 UTC".into(),
                command: Transcript::redacted([Fragment::Visible("list")]),
                output: vec![Transcript::redacted([
                    Fragment::Visible("§a6§b4 players §r"),
                    Fragment::Protected,
                ])],
                state: CommandState::Completed,
            }],
        }
    }

    #[test]
    fn reveal_moves_only_as_far_as_the_match() {
        assert_eq!(reveal_offset(12.0, 28.0, 100), 0);
        assert_eq!(reveal_offset(-4.2, 28.0, 100), -5);
        assert_eq!(reveal_offset(87.2, 28.0, 100), 16);
        assert_eq!(reveal_offset(240.0, 170.0, 100), 240);
    }

    #[test]
    fn paused_panes_discard_their_snapshot_on_a_change_of_owner() {
        let mut dom = VirtualDom::new(|| {
            let first = dioxus::core::generation() == 0;
            let mut session = example_session();
            let mut target = scope();
            if !first {
                session.id += 1;
                session.history.clear();
                target.target = "lobby-4".into();
            }
            let mut feed = LogWindow::new(target.clone());
            if first {
                feed.push(LogRecord {
                    id: 1,
                    unix_seconds: 1,
                    time: "08:40".into(),
                    timestamp: "08:40 UTC".into(),
                    body: LogBody::Gap {
                        through: "08:45 UTC".into(),
                    },
                });
            }
            rsx! {
                ConsolePane { id: "commands", session, start_paused: true,
                    connection: Connection::Connected, on_intent: |_| {} }
                LogViewer { id: "log", scope: target, zone: "UTC", feed, start_paused: true,
                    connection: Connection::Connected, on_intent: |_| {} }
            }
        });
        dom.rebuild_in_place();
        let before = dioxus::ssr::render(&dom);
        assert!(before.contains("Completed") && before.contains("Missing records"));
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        let after = dioxus::ssr::render(&dom);
        assert!(after.contains("No commands run") && after.contains("Waiting for records"));
        assert!(!after.contains("ui-console-entry") && !after.contains("Missing records"));
    }

    #[test]
    fn paused_console_keeps_the_old_row_when_its_output_changes() {
        let mut dom = VirtualDom::new(|| {
            let mut session = example_session();
            if dioxus::core::generation() > 0 {
                session.history[0].output =
                    vec![Transcript::redacted([Fragment::Visible("Updated output")])];
            }
            rsx! {
                ConsolePane { id: "commands", session, start_paused: true,
                    connection: Connection::Connected, on_intent: |_| {} }
            }
        });
        dom.rebuild_in_place();
        dom.mark_dirty(ScopeId::APP);
        dom.render_immediate(&mut dioxus::core::NoOpMutations);
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("Paused · 1 new") && html.contains("[redacted]"));
        assert!(!html.contains("Updated output"));
    }

    #[test]
    fn following_terminals_have_named_toolbars_and_polite_logs() {
        let html = render(|| {
            rsx! {
                ConsolePane { id: "commands", session: example_session(),
                    connection: Connection::Connected, on_intent: |_| {} }
                LogViewer { id: "log", scope: scope(), zone: "UTC", feed: LogWindow::new(scope()),
                    connection: Connection::Connected, on_intent: |_| {} }
            }
        });
        let logs: Vec<_> = html
            .split('<')
            .filter(|tag| tag.contains("role=\"log\""))
            .collect();
        assert_eq!(logs.len(), 2);
        for log in logs {
            assert!(log.contains("tabindex=\"0\"") && log.contains("aria-live=\"polite\""));
            assert!(log.contains("aria-relevant=\"additions\""));
        }
        assert_eq!(
            html.matches("class=\"ui-terminal-content\" data-theme=\"dark\"")
                .count(),
            2
        );
        assert!(html.contains("role=\"toolbar\" aria-label=\"Console controls\""));
        assert!(html.contains("role=\"toolbar\" aria-label=\"Log controls\""));
        assert!(html.contains("Copy history") && html.contains("Copy page"));
        assert_eq!(html.matches("aria-label=\"Full screen\"").count(), 2);
        assert!(html.contains("data-level=\"Completed\"") && html.contains("--chat-green"));
        assert!(!html.contains("Jump to latest") && !html.contains('§'));
    }

    // A text label in a narrow header truncates. The square button keeps its
    // full name as the tooltip and accessible label at every pane width.
    #[test]
    fn full_screen_is_one_square_button_after_the_heading() {
        let html = render(|| {
            rsx! {
                PaneFrame { title: "Catalog", label: "Operation catalog", p { "Body" } }
                PaneFrame { title: "Inputs", commands: vec![ToolbarAction::new("Input schema", Primary, || {})],
                    p { "Body" } }
            }
        });
        let button = "aria-label=\"Full screen\"";
        let panes: Vec<_> = html.split("<section").skip(1).collect();
        assert_eq!(panes.len(), 2);
        for pane in &panes {
            let (before, _) = pane.split_once(button).unwrap();
            let tag = before.rsplit_once("<button").unwrap().1;
            assert!(tag.contains("data-square=\"true\""), "{tag}");
        }
        assert!(
            panes[0].contains("data-standalone=\"true\"") && !panes[0].contains("role=\"toolbar\"")
        );
        assert!(panes[0].find("Catalog").unwrap() < panes[0].find(button).unwrap());
        let inputs = panes[1].split_once(button).unwrap();
        assert!(inputs.0.contains("Inputs") && inputs.1.contains("aria-label=\"Inputs actions\""));
        assert!(!inputs.1.contains("Full screen") && !html.contains(">Full screen<"));
        assert!(
            !CSS.contains("11rem")
                && CSS.contains(".ui-pane-header > .ui-toolbar { grid-column:1 / -1")
        );
    }

    #[test]
    fn console_search_freezes_and_matches_across_color_changes() {
        let html = render(|| {
            rsx! {
                ConsolePane { id: "commands", session: example_session(), initial_query: "64 players",
                    connection: Connection::Connected, on_intent: |_| {} }
            }
        });
        assert!(html.contains("role=\"log\"") && html.contains("aria-live=\"off\""));
        assert!(html.contains("Jump to latest") && html.contains("1 of 1"));
        assert!(html.contains("<mark>64 players</mark>") && html.contains("[redacted]"));
        assert!(html.contains("data-match=\"true\""));
    }

    #[test]
    fn logs_are_escaped_quiet_and_scoped() {
        let html = render(|| {
            let mut feed = LogWindow::new(scope());
            feed.push(LogRecord {
                id: 1,
                unix_seconds: 1,
                time: "08:40".into(),
                timestamp: "08:40 UTC".into(),
                body: LogBody::Line {
                    level: LogLevel::Warning,
                    source: Transcript::redacted([Fragment::Visible("Map sync")]),
                    message: Transcript::redacted([
                        Fragment::Visible("<img>"),
                        Fragment::Protected,
                    ]),
                },
            });
            rsx! {
                LogViewer { id: "stream", scope: scope(), zone: "UTC", feed,
                    connection: Connection::Connected, start_paused: true, on_intent: |_| {} }
            }
        });
        assert!(html.contains("aria-live=\"off\""));
        assert!(html.contains("role=\"log\"") && html.contains("data-level=\"Warning\""));
        assert!(html.contains("aria-label=\"Log records · UTC\""));
        assert!(
            html.contains("Jump to latest") && html.contains("Export requires separate permission")
        );
        assert!(html.contains("Warning") && html.contains("&#60;img&#62;[redacted]"));
        assert!(!html.contains("<img>"));
    }

    #[test]
    fn a_mismatched_environment_disables_the_prompt_and_preserves_its_draft() {
        let html = render(|| {
            rsx! {
                ConsolePane {
                    id: "console",
                    session: ConsoleSession {
                        id: 1, scope: scope(), group: "Lobby".into(), draft: "list".into(), history: vec![],
                    },
                    active_scope: Scope { environment: "Live".into(), ..scope() },
                    can_run: true, direct_commands: vec!["list".into()], connection: Connection::Connected,
                    on_intent: |_| {},
                }
            }
        });
        assert!(html.contains("Commands paused") && html.contains("No commands run"));
        assert!(html.contains("readonly") && html.contains(">list</textarea>"));
        assert!(
            html.split("<button")
                .any(|s| s.contains(">Run<") && s.contains("disabled"))
        );
    }

    #[test]
    fn code_diagnostics_describe_the_native_editor() {
        let html = render(|| {
            rsx! {
                CodePane { id: "draft", name: "settings", language: "TOML", value: "min = -1",
                    editable: true, diagnostic: Diagnostic {
                        line: 1, column: 7, length: 2, message: "Use a positive value.".into()
                    },
                    on_intent: |_| {},
                }
            }
        });
        assert!(html.contains("aria-describedby=\"draft-error\""));
        assert!(html.contains("id=\"draft-error\"") && html.contains("aria-invalid=\"true\""));
        assert!(html.contains("Line 1, column 7") && html.contains("Use a positive value."));
        assert!(
            html.contains("aria-label=\"Edit settings\"") && html.contains("aria-hidden=\"true\"")
        );
    }
}
