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
            (line.len(), "muted")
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
            (end, "success")
        } else if first.is_alphanumeric() || first == '_' {
            let i = line
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(line.len());
            let role = match &line[..i] {
                "true" | "false" | "null" | "let" | "fn" | "pub" | "mut" | "if" | "else"
                | "return" => "accent",
                _ if first.is_ascii_digit() => "info",
                _ => "text",
            };
            (i, role)
        } else {
            (first.len_utf8(), "text")
        };
        let (part, rest) = line.split_at(end);
        spans.push((part, role));
        line = rest;
    }
    rsx! { for (text, role) in spans { span { color: "var(--{role})", "{text}" } } }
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
    let tools = use_tools(false);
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
    use_effect(use_reactive((&id, &found), |(id, found)| {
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
    rsx! {
        section { class: "ui-pane", aria_label: "Code · {name}",
            header { class: "ui-pane-bar",
                h3 { "{name}" }
                span { class: "ui-pane-meta", "{language}" }
                if !editable { Icon { glyph: Glyph::Lock } "Read only" }
                if unsaved { "Unsaved" }
                TextTools { tools, count: matches.len(), text: value.clone() }
                if editable {
                    Button { label: "Indent", size: ControlSize::Small,
                        on_press: { let edit = change_indent.clone(); move |_| edit(false) } }
                    Button { label: "Outdent", size: ControlSize::Small, on_press: move |_| change_indent(true) }
                    Button { label: "Save draft", size: ControlSize::Small, on_press: save.clone(),
                        pending: saving.then(|| "Saving".to_owned()) }
                }
            }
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
}
