//! Text tools for Studio. Owners supply authorized, scoped data and handle operations.
//! No transcript is parsed as HTML, ANSI escapes or game formatting.

use crate::{Button, Connection, ConnectionStatus, ControlSize, Glyph, Icon, Scope};
use dioxus::prelude::*;

mod console;
mod editor;
#[cfg(feature = "gallery")]
mod gallery;
mod logs;

pub use console::*;
pub use editor::*;
#[cfg(feature = "gallery")]
pub use gallery::*;
pub use logs::*;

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

    /// The same text shown in the viewer.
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

fn use_tools(wrapped: bool) -> Tools {
    Tools {
        query: use_signal(String::new),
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
fn TextTools(mut tools: Tools, count: usize, text: String) -> Element {
    let mut feedback = use_signal(|| "");
    let position = tools.index(count) + 1;
    let query = (tools.query)();
    rsx! {
        label { class: "ui-pane-field",
            "Find"
            input {
                r#type: "search", placeholder: "Find text", value: "{query}",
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
            Button { label: "Find previous", icon: Glyph::ChevronUp, icon_only: true, size: ControlSize::Small,
                disabled: count == 0, on_press: move |_| tools.step(count, true) }
            Button { label: "Find next", icon: Glyph::ChevronDown, icon_only: true, size: ControlSize::Small,
                disabled: count == 0, on_press: move |_| tools.step(count, false) }
        }
        Button { label: "Wrap", size: ControlSize::Small, pressed: (tools.wrap)(),
            on_press: move |_| tools.wrap.toggle() }
        Button { label: "Copy", size: ControlSize::Small, icon: Glyph::Copy, disabled: text.is_empty(),
            on_press: move |_| {
                let text = text.clone();
                spawn(async move {
                    let result = if copy(&text).await { "Copied" } else { "Select the text to copy it manually." };
                    feedback.set(result);
                });
            }
        }
        span { role: "status", class: "ui-pane-meta", "{feedback}" }
    }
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

// Keep the document's own scroll position intact. A result can be in a drawer.
fn reveal(_id: &str) {
    #[cfg(target_arch = "wasm32")]
    if let Some(row) = element(_id) {
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_block(web_sys::ScrollLogicalPosition::Nearest);
        options.set_inline(web_sys::ScrollLogicalPosition::Nearest);
        row.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

pub(crate) const CSS: &str = r#"
.ui-pane {
  min-inline-size:0; color:var(--text); background:var(--surface);
  border:1px solid var(--border); border-radius:var(--radius-panel);
  font-variant-numeric:tabular-nums; container:ui-pane / inline-size;
}
.ui-pane-bar,.ui-pane-foot {
  display:flex; flex-wrap:wrap; align-items:center; gap:var(--space-2);
  min-block-size:var(--layout-toolbar); padding:var(--space-1h) var(--space-3);
}
.ui-pane-bar { border-block-end:1px solid var(--border) }
.ui-pane-foot { border-block-start:1px solid var(--border); min-block-size:var(--size-md) }
.ui-pane-bar > *, .ui-pane-foot > * { max-inline-size:100%; overflow-wrap:anywhere }
.ui-pane-bar h3 { font:var(--type-subhead); letter-spacing:var(--tracking-subhead); margin:0; margin-inline-end:auto }
.ui-pane-meta,.ui-pane time { color:var(--muted); font:var(--type-caption); letter-spacing:var(--tracking-caption) }
.ui-pane-bar > .ui-field { flex-flow:row wrap; align-items:center }
.ui-pane-field { display:flex; align-items:center; gap:var(--space-1h); flex-wrap:wrap; font:var(--type-label); letter-spacing:var(--tracking-label) }
.ui-pane-field :is(input,textarea) {
  color:var(--text); background:var(--canvas); border:1px solid var(--edge);
  border-radius:var(--radius-control); min-inline-size:var(--ui-target); max-inline-size:100%;
  min-block-size:var(--ui-target); padding-inline:var(--space-3);
  font:var(--type-body); letter-spacing:var(--tracking-body);
}
.ui-pane-field input { inline-size:10rem }
.ui-pane-field :is(input,textarea):hover { border-color:var(--accent) }
.ui-pane-field input::placeholder { color:var(--muted); opacity:1 }
.ui-pane-body,.ui-pane .ui-console-draft,.ui-pane-code,.ui-pane-body pre {
  font:var(--type-code); letter-spacing:var(--tracking-code); tab-size:2;
  color:var(--text); font-variant-numeric:tabular-nums;
}
.ui-pane-body {
  background:var(--canvas); min-block-size:200px; max-block-size:max(200px,45dvh);
  overflow:auto; margin:var(--space-1); padding:var(--space-3);
  border-radius:var(--radius-control); overscroll-behavior:contain;
}
.ui-pane pre { margin:0 }
.ui-pane [data-wrap=false] :is(.ui-plain,.ui-line,.ui-log-message),
.ui-pane [data-wrap=false] .ui-pane-code { white-space:pre; overflow-wrap:normal }
.ui-pane [data-wrap=true] :is(.ui-plain,.ui-line,.ui-log-message,.ui-pane-code) { white-space:pre-wrap; overflow-wrap:anywhere }
.ui-pane mark { background:var(--selected); color:var(--accent); text-decoration:underline }
.ui-pane [data-match=true] { background:var(--raised); box-shadow:inset 2px 0 var(--focus) }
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
.ui-console-target { display:flex; gap:var(--space-2); flex-wrap:wrap; padding:var(--space-3); overflow-wrap:anywhere }
.ui-console-entry { margin-block-end:var(--space-3) }
.ui-console-entry > div { display:flex; gap:var(--space-2); flex-wrap:wrap; align-items:center }
.ui-console-entry span { display:inline-flex; gap:var(--space-1h); align-items:center }
.ui-console-prompt { flex:1 1 12rem }
.ui-pane .ui-console-draft { flex:1 1 8rem; min-block-size:var(--size-lg); padding-block:var(--space-3); resize:vertical }
.ui-log-line { display:grid; grid-template-columns:96px 72px 144px minmax(0,1fr); overflow-wrap:anywhere }
.ui-log-line time { font:inherit; letter-spacing:inherit }
.ui-log-gap { color:var(--warning); border-block:1px dashed var(--edge); margin-block:var(--space-2) }
.ui-log-level[data-level=Info] { color:var(--info) }
.ui-log-level[data-level=Warning] { color:var(--warning) }
.ui-log-level[data-level=Error] { color:var(--danger) }
@container ui-pane (width < 768px) {
  .ui-log-line { grid-template-columns:minmax(0,1fr) minmax(0,1fr); gap:0 var(--space-2); margin-block-end:var(--space-2) }
  .ui-log-line .ui-log-source,.ui-log-line .ui-log-message { grid-column:1/-1 }
  .ui-pane-body .ui-log-line .ui-log-message { white-space:pre-wrap; overflow-wrap:anywhere }
}
@media (forced-colors:active) {
  .ui-code-editor:has(textarea:focus-visible) { outline-color:Highlight }
  .ui-code-editor pre { visibility:hidden }
  .ui-code-editor textarea { color:CanvasText; caret-color:CanvasText }
  .ui-pane [data-match=true] { border-inline-start:2px solid Highlight }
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
