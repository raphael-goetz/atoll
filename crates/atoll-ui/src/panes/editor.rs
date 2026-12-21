use super::*;

/// A diagnostic over a single line. Positions count Unicode scalar values.
#[derive(Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// One-based line number.
    pub line: usize,
    /// One-based column number.
    pub column: usize,
    /// Number of characters to select.
    pub length: usize,
    /// A written correction, safe to display.
    pub message: String,
}

/// A change to the owner's draft or a request to persist that draft.
#[derive(Clone, PartialEq, Eq)]
pub enum CodeIntent {
    /// Keep this value even if validation fails.
    Edit(String),
    /// Save this exact buffer.
    Save(String),
}

fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
}

impl Diagnostic {
    fn range(&self, line: &str) -> std::ops::Range<usize> {
        let start = self.column.saturating_sub(1);
        byte_at(line, start)..byte_at(line, start.saturating_add(self.length))
    }
}

// The searchable text layer scrolls independently of the native textarea.
// Mirror a programmatic reveal so the caret stays aligned with its text.
fn reveal_line(id: &str, number: usize) {
    reveal(&format!("{id}-line-{number}"));
    #[cfg(target_arch = "wasm32")]
    if let (Some(area), Some(layer)) = (textarea(id), element(&format!("{id}-ink"))) {
        area.set_scroll_top(layer.scroll_top());
        area.set_scroll_left(layer.scroll_left());
    }
}

// Use UTF-16 only at the DOM boundary. Out-of-date ranges clamp to line ends.
fn select_diagnostic(id: &str, diagnostic: &Diagnostic, editable: bool) {
    reveal_line(id, diagnostic.line);
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsCast;
        if editable {
            if let Some(area) = textarea(id) {
                let value = area.value();
                let mut offset = 0;
                for (i, line) in value.split('\n').enumerate() {
                    if i + 1 == diagnostic.line {
                        let range = diagnostic.range(line);
                        let start = offset + line[..range.start].encode_utf16().count();
                        let end = offset + line[..range.end].encode_utf16().count();
                        let _ = area.focus();
                        let _ = area.set_selection_range(start as u32, end as u32);
                        break;
                    }
                    offset += line.encode_utf16().count() + 1;
                }
            }
        } else if let Some(row) = element(&format!("{id}-line-{}", diagnostic.line))
            .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = row.focus();
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = editable;
}

#[cfg(target_arch = "wasm32")]
fn textarea(id: &str) -> Option<web_sys::HtmlTextAreaElement> {
    use wasm_bindgen::JsCast;
    element(id)?.dyn_into().ok()
}

fn sync_layer(_id: &str, _scroll: ScrollEvent) {
    #[cfg(target_arch = "wasm32")]
    if let Some(layer) = element(&format!("{_id}-ink")) {
        layer.set_scroll_top(_scroll.scroll_top() as i32);
        layer.set_scroll_left(_scroll.scroll_left() as i32);
    }
}

fn current_line(_id: &str) -> usize {
    #[cfg(target_arch = "wasm32")]
    if let Some(area) = textarea(_id) {
        let pos = area.selection_start().ok().flatten().unwrap_or_default();
        return 1 + area
            .value()
            .encode_utf16()
            .take(pos as usize)
            .filter(|c| *c == 10)
            .count();
    }
    1
}

fn indent(buffer: &str, line: usize, remove: bool) -> String {
    buffer
        .split('\n')
        .enumerate()
        .map(|(i, s)| {
            if i + 1 != line {
                s.to_owned()
            } else if remove {
                s.strip_prefix("  ")
                    .or_else(|| s.strip_prefix([' ', '\t']))
                    .unwrap_or(s)
                    .to_owned()
            } else {
                format!("  {s}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// A lightweight lexical preview. The owner performs language-specific validation.
fn syntax(mut line: &str) -> Element {
    let mut spans = Vec::new();
    while let Some(first) = line.chars().next() {
        let (end, role) = if line.starts_with('#') || line.starts_with("//") {
            (line.len(), "comment")
        } else if matches!(first, '"' | '\'') {
            let mut escaped = false;
            let mut end = line.len();
            for (i, c) in line.char_indices().skip(1) {
                if c == first && !escaped {
                    end = i + 1;
                    break;
                }
                escaped = c == '\\' && !escaped;
            }
            (end, "string")
        } else if first.is_alphanumeric() || first == '_' {
            let i = line
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(line.len());
            let role = match &line[..i] {
                "true" | "false" | "null" | "let" | "fn" | "pub" | "mut" | "if" | "else"
                | "return" => "keyword",
                _ if first.is_ascii_digit() => "number",
                _ if line[i..].trim_start().starts_with(['=', ':']) => "key",
                _ => "text",
            };
            (i, role)
        } else if first.is_whitespace() {
            let end = line
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(line.len());
            (end, "text")
        } else {
            (first.len_utf8(), "text")
        };
        let (part, rest) = line.split_at(end);
        spans.push((part, role));
        line = rest;
    }
    rsx! {
        for (text, role) in spans {
            if role == "text" { "{text}" }
            else { span { class: "ui-code-token", "data-token": role, "{text}" } }
        }
    }
}

fn render_line(line: &str, diagnostic: Option<&Diagnostic>, query: &str) -> Element {
    if let Some(d) = diagnostic {
        let range = d.range(line);
        return rsx! {
            {syntax(&line[..range.start])}
            span { class: "ui-code-error", {highlighted(&line[range.clone()], query)} }
            {syntax(&line[range.end..])}
        };
    }
    if !query.is_empty() && line.contains(query) {
        highlighted(line, query)
    } else {
        syntax(line)
    }
}

/// A controlled draft editor and selectable read-only preview. Give each
/// instance a unique DOM ID and key it by document. Tab always leaves the editor.
#[component]
pub fn CodePane(
    id: String,
    name: String,
    language: String,
    value: String,
    #[props(default)] editable: bool,
    #[props(default)] unsaved: bool,
    #[props(default)] saving: bool,
    diagnostic: Option<Diagnostic>,
    on_intent: EventHandler<CodeIntent>,
) -> Element {
    let tools = use_tools(false, "");
    let mut active = use_signal(|| 1usize);
    let query = (tools.query)();
    let wrap = (tools.wrap)();
    let lines = value.split('\n').collect::<Vec<_>>();
    let matches: Vec<_> = lines
        .iter()
        .enumerate()
        .filter(|(_, s)| !query.is_empty() && s.contains(&query))
        .map(|(i, _)| i + 1)
        .collect();
    let found = matches.get(tools.index(matches.len())).copied();
    use_effect(use_reactive((&id, &found, &query), |(id, found, _)| {
        if let Some(line) = found {
            reveal_line(&id, line);
        }
    }));
    let save = {
        let value = value.clone();
        move |_| {
            if !saving && editable {
                on_intent.call(CodeIntent::Save(value.clone()));
            }
        }
    };
    let change_indent = {
        let value = value.clone();
        move |remove| on_intent.call(CodeIntent::Edit(indent(&value, active(), remove)))
    };
    let refresh = {
        let id = id.clone();
        move || active.set(current_line(&id))
    };
    let (mut commands, feedback) =
        use_text_actions(tools, matches.len(), value.clone(), "Copy code");
    if editable {
        let submit = save.clone();
        commands.insert(
            0,
            ToolbarAction::new("Save draft", Primary, move || submit(()))
                .variant(crate::ButtonVariant::Primary)
                .pending(saving.then(|| "Saving".to_owned())),
        );
        for (label, remove) in [("Indent", false), ("Outdent", true)] {
            let edit = change_indent.clone();
            commands.push(ToolbarAction::new(label, Tertiary, move || edit(remove)));
        }
    }
    rsx! {
        PaneFrame {
            title: name.clone(),
            label: "Code · {name}",
            actions: rsx! {
                span { class: "ui-code-language", "{language}" }
                if !editable {
                    span { class: "ui-code-state", Icon { glyph: Glyph::Lock } "Read only" }
                }
                if unsaved { span { class: "ui-code-state", "data-unsaved": "true", "Unsaved" } }
                {feedback}
            },
            commands,
            search: rsx! { FindText { tools, count: matches.len() } },
            div {
                class: "ui-pane-body", class: if editable { "ui-code-editor" },
                "data-wrap": "{wrap}", tabindex: (!editable).then_some("0"),
                role: (!editable).then_some("region"), aria_label: (!editable).then_some(name.as_str()),
                pre {
                    id: "{id}-ink", aria_hidden: editable.then_some("true"),
                    for (i, line) in lines.iter().enumerate() {
                        span {
                            class: "ui-line", id: "{id}-line-{i+1}", tabindex: (!editable).then_some("-1"),
                            "data-active": "{editable && active() == i+1}", "data-match": "{found == Some(i+1)}",
                            span { class: "ui-code-gutter", aria_hidden: "true", "{i+1}" }
                            {render_line(line, diagnostic.as_ref().filter(|d| d.line == i+1), &query)}
                        }
                    }
                }
                if editable {
                    textarea {
                        class: "ui-pane-code", id: "{id}", aria_label: "Edit {name}",
                        aria_invalid: diagnostic.is_some().then_some("true"),
                        aria_describedby: diagnostic.as_ref().map(|_| format!("{id}-error")),
                        spellcheck: "false", wrap: if wrap { "soft" } else { "off" },
                        value: "{value}",
                        onscroll: { let id = id.clone(); move |event| sync_layer(&id, event) },
                        onclick: { let mut refresh = refresh.clone(); move |_| refresh() },
                        onkeyup: { let mut refresh = refresh.clone(); move |_| refresh() },
                        oninput: { let mut refresh = refresh; move |event| {
                            refresh();
                            on_intent.call(CodeIntent::Edit(event.value()));
                        } },
                        onkeydown: move |event| {
                            if !event.is_composing() && event.default_action_enabled()
                                && event.modifiers().intersects(Modifiers::CONTROL | Modifiers::META)
                                && matches!(event.key(), Key::Character(c) if c.eq_ignore_ascii_case("s")) {
                                event.prevent_default();
                                event.stop_propagation();
                                if !event.is_auto_repeating() { save(()); }
                            }
                        },
                        "{value}"
                    }
                }
            }
            if let Some(d) = diagnostic {
                footer { class: "ui-pane-foot", id: "{id}-error",
                    Icon { glyph: Glyph::Warning }
                    Button { label: "Line {d.line}, column {d.column} · {d.message}", size: ControlSize::Small,
                        on_press: { let id = id.clone(); move |_| select_diagnostic(&id, &d, editable) } }
                }
            }
        }
    }
}

/// A selectable code sample for documentation and onboarding. The filename
/// takes precedence over the language in the caption. Highlighted lines are
/// one-based. Copy always uses the original source, including line endings.
#[component]
pub fn CodeBlock(
    code: String,
    #[props(default)] language: String,
    filename: Option<String>,
    #[props(default)] mut highlight_lines: Vec<usize>,
) -> Element {
    let filename = filename.as_deref().filter(|name| !name.trim().is_empty());
    let tab = filename
        .or_else(|| (!language.trim().is_empty()).then_some(language.as_str()))
        .unwrap_or("Text");
    highlight_lines.sort_unstable();
    let (copy, feedback) = use_copy_action(code.clone(), "Copy code", Primary);
    rsx! {
        figure { class: "ui-code-block",
            figcaption {
                Toolbar { label: "Code actions · {tab}", actions: vec![copy],
                    span { class: "ui-code-tab", "data-filename": "{filename.is_some()}", "{tab}" }
                }
                {feedback}
            }
            pre { class: "ui-code-scroll", role: "region", aria_label: "Code · {tab}", tabindex: "0",
                code {
                    for (i, line) in code.split('\n').enumerate() {
                        {
                            let number = i + 1;
                            let highlighted = highlight_lines.binary_search(&number).is_ok();
                            rsx! {
                                span { class: "ui-code-row", "data-highlighted": highlighted.then_some("true"),
                                    span { class: "ui-code-gutter", aria_hidden: "true", "{number}" }
                                    if highlighted {
                                        span { class: "ui-sr-only", "Highlighted line {number}. " }
                                    }
                                    {syntax(line.strip_suffix('\r').unwrap_or(line))}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) const EDITOR_CSS: &str = r#"
.ui-code-token[data-token=keyword] { color:var(--accent) }
.ui-code-token[data-token=key] { color:var(--warning) }
.ui-code-token[data-token=string] { color:var(--success) }
.ui-code-token[data-token=number] { color:var(--info) }
.ui-code-token[data-token=comment] { color:var(--muted) }
.ui-code-state {
  display:inline-flex; align-items:center; gap:var(--space-1);
  font:var(--type-caption); letter-spacing:var(--tracking-caption); text-transform:uppercase; color:var(--muted);
}
.ui-code-state[data-unsaved=true] { color:var(--warning) }
.ui-code-block {
  margin:0; inline-size:100%; min-inline-size:0; max-inline-size:100%; contain:inline-size;
  background:var(--card); color:var(--text); border-radius:var(--radius-panel);
  border:var(--stroke-hairline) solid var(--card-edge,var(--border));
}
.ui-code-block figcaption {
  padding-inline:var(--space-3); border-block-end:var(--stroke-hairline) solid var(--border);
  min-block-size:var(--layout-toolbar); justify-content:space-between;
}
.ui-code-block .ui-toolbar-action { flex:none; margin-inline-start:auto; padding-block:var(--space-1h) }
.ui-code-language,.ui-code-tab {
  font:var(--type-label); letter-spacing:var(--tracking-label); text-transform:uppercase;
  overflow-wrap:anywhere;
}
.ui-code-language { color:var(--muted) }
.ui-code-tab {
  align-self:stretch; display:flex; align-items:center; padding:var(--space-2);
  border-block-end:var(--stroke-strong) solid var(--accent);
}
.ui-code-tab[data-filename=true] { font:var(--type-code); letter-spacing:var(--tracking-code); text-transform:none }
.ui-code-scroll {
  margin:0; padding-block:var(--space-3); max-inline-size:100%; overflow-x:auto; position:relative;
  overscroll-behavior-inline:contain; background:var(--canvas); tab-size:2;
  font:var(--type-code); font-family:var(--font-mono,ui-monospace); user-select:text;
}
.ui-code-scroll > code {
  display:block; min-inline-size:100%; inline-size:max-content; white-space:pre;
  font:inherit; letter-spacing:var(--tracking-code);
}
.ui-code-row {
  display:block; position:relative; min-block-size:1lh;
  padding-inline:var(--layout-bar) var(--space-3); border-inline-start:var(--stroke-strong) solid transparent;
}
.ui-code-row .ui-code-gutter {
  position:absolute; inset-inline-start:0; inline-size:var(--space-12); text-align:end;
  color:var(--muted); user-select:none;
}
.ui-code-row .ui-sr-only { user-select:none }
.ui-code-row[data-highlighted=true] { background:var(--raised); border-inline-start-color:var(--focus) }
.ui-code-row[data-highlighted=true] .ui-code-gutter { color:var(--text) }
@media (forced-colors:active) {
  .ui-code-row[data-highlighted=true] { border-inline-start-color:Highlight }
  .ui-code-row:not([data-highlighted]) { border-inline-start-color:Canvas }
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indent_edits_only_the_current_line_and_keeps_final_newline() {
        let source = "let a =\n  4;\n";
        let adjusted = indent(source, 2, false);
        assert_eq!(adjusted, "let a =\n    4;\n");
        assert_eq!(indent(&adjusted, 2, true), source);
        assert_eq!(indent("", 1, false), "  ");
    }

    #[test]
    fn diagnostics_clamp_to_unicode_boundaries() {
        let d = Diagnostic {
            line: 1,
            column: 3,
            length: 10,
            message: String::new(),
        };
        let text = "🪸🌊é";
        assert_eq!(&text[d.range(text)], "é");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn code_pane_labels_copy_and_hides_its_line_numbers_from_speech() {
        let mut dom = VirtualDom::new(|| {
            rsx! {
                CodePane {
                    id: "sample", name: "lobby.toml", language: "TOML",
                    value: "limit = 24\nopen = true", on_intent: |_| {},
                }
            }
        });
        dom.rebuild_in_place();
        let html = dioxus::ssr::render(&dom);
        assert!(html.contains("role=\"toolbar\"") && html.contains("Copy code"));
        assert!(html.contains("Read only") && html.contains("data-token=\"number\""));
        assert_eq!(
            html.matches("class=\"ui-code-gutter\" aria-hidden=\"true\"")
                .count(),
            2
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn code_block_has_a_named_scroll_region_and_one_based_highlights() {
        let html = dioxus::ssr::render_element(rsx! {
            CodeBlock {
                filename: "lobby.toml", language: "TOML",
                code: "# <script>\r\nname = \"Driftwood\"\nlimit = 24\nopen = true",
                highlight_lines: vec![3usize, 0, 3, 10, 1],
            }
        });
        assert!(html.contains("<figure class=\"ui-code-block\""));
        assert!(html.contains("role=\"toolbar\"") && html.contains("Copy code"));
        assert!(
            html.contains("aria-label=\"Code · lobby.toml\"") && html.contains("tabindex=\"0\"")
        );
        assert!(html.contains("<pre class=\"ui-code-scroll\"") && html.contains("<code>"));
        assert_eq!(html.matches("data-highlighted=\"true\"").count(), 2);
        assert!(html.contains("Highlighted line 1.") && html.contains("Highlighted line 3."));
        assert_eq!(html.matches("class=\"ui-code-gutter\"").count(), 4);
        for token in ["comment", "key", "string", "number", "keyword"] {
            assert!(html.contains(&format!("data-token=\"{token}\"")));
        }
        assert!(!html.contains("<script>"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn code_block_falls_back_to_language_and_disables_empty_copy() {
        let html = dioxus::ssr::render_element(rsx! { CodeBlock { language: "Rust", code: "" } });
        assert!(html.contains("aria-label=\"Code · Rust\""));
        assert!(html.contains("Copy code") && html.contains("disabled"));
        assert!(!html.contains("data-highlighted="));
    }
}
