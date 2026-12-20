use dioxus::prelude::{Key, Modifiers};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Bold,
    Italic,
    Code,
    Link,
    Heading,
    List,
    Quote,
}

impl Format {
    pub(super) const ALL: [Self; 7] = [
        Self::Bold,
        Self::Italic,
        Self::Code,
        Self::Link,
        Self::Heading,
        Self::List,
        Self::Quote,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Bold => "Bold",
            Self::Italic => "Italic",
            Self::Code => "Code",
            Self::Link => "Link",
            Self::Heading => "Heading",
            Self::List => "List",
            Self::Quote => "Quote",
        }
    }

    pub(super) fn shortcuts(self) -> Option<&'static str> {
        match self {
            Self::Bold => Some("Control+B Meta+B"),
            Self::Italic => Some("Control+I Meta+I"),
            Self::Link => Some("Control+K Meta+K"),
            _ => None,
        }
    }

    pub(super) fn shortcut(key: Key, modifiers: Modifiers) -> Option<Self> {
        let Key::Character(c) = key else { return None };
        if modifiers != Modifiers::CONTROL && modifiers != Modifiers::META {
            return None;
        }
        match c.to_ascii_lowercase().as_str() {
            "b" => Some(Self::Bold),
            "i" => Some(Self::Italic),
            "k" => Some(Self::Link),
            _ => None,
        }
    }
}

/// Textarea selections count UTF-16 units. Do all slicing on UTF-8 boundaries.
pub(super) struct Edit {
    pub(super) text: String,
    pub(super) selection: Range<usize>,
}

fn byte_at(text: &str, units: usize) -> usize {
    let mut offset = 0;
    for (i, c) in text.char_indices() {
        offset += c.len_utf16();
        if offset > units {
            return i;
        }
    }
    text.len()
}

fn replace(source: &str, bytes: Range<usize>, left: &str, selected: &str, right: &str) -> Edit {
    let before = &source[..bytes.start];
    let after = &source[bytes.end..];
    let start = before.encode_utf16().count() + left.encode_utf16().count();
    let end = start + selected.encode_utf16().count();
    Edit {
        text: format!("{before}{left}{selected}{right}{after}"),
        selection: start..end,
    }
}

fn lines(source: &str, bytes: Range<usize>, marker: &str) -> Edit {
    let start = source[..bytes.start].rfind('\n').map_or(0, |i| i + 1);
    // A selection ending at the start of the next line excludes that line.
    let end = if !bytes.is_empty() && source[..bytes.end].ends_with('\n') {
        bytes.end - 1
    } else {
        source[bytes.end..]
            .find('\n')
            .map_or(source.len(), |i| bytes.end + i)
    };
    let block = &source[start..end];
    let remove = block.split('\n').all(|line| line.starts_with(marker));
    let formatted = block
        .split('\n')
        .map(|line| {
            if remove {
                line.strip_prefix(marker).unwrap_or(line).to_owned()
            } else {
                format!("{marker}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    if bytes.is_empty() {
        let mut edit = replace(source, start..end, "", &formatted, "");
        let caret = if remove {
            bytes.start.saturating_sub(marker.len()).max(start)
        } else {
            bytes.start + marker.len()
        };
        let pos = edit.text[..caret].encode_utf16().count();
        edit.selection = pos..pos;
        edit
    } else {
        replace(source, start..end, "", &formatted, "")
    }
}

// Use a delimiter longer than any run of backticks inside the selection.
fn code_span(text: &str) -> (String, String) {
    let mut run = 0;
    let mut longest = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let ticks = "`".repeat(longest + 1);
    let pad = if text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && !text.trim().is_empty())
    {
        " "
    } else {
        ""
    };
    (format!("{ticks}{pad}"), format!("{pad}{ticks}"))
}

pub(super) fn apply(action: Format, source: &str, selection: Range<usize>) -> Edit {
    let mut start = byte_at(source, selection.start);
    let mut end = byte_at(source, selection.end).max(start);
    // Double-click selection often includes a space. Markdown emphasis
    // requires the delimiters to touch the first and last non-space character.
    if matches!(action, Format::Bold | Format::Italic) {
        let selection = &source[start..end];
        start = end - selection.trim_start().len();
        end = start + selection.trim().len();
    }
    let bytes = start..end;
    let selected = &source[bytes.clone()];
    let text = if selected.is_empty() {
        action.label()
    } else {
        selected
    };
    let (left, right) = match action {
        Format::Heading => return lines(source, bytes, "## "),
        Format::List => return lines(source, bytes, "- "),
        Format::Quote => return lines(source, bytes, "> "),
        Format::Link if selected.is_empty() => {
            return replace(source, bytes, "[", text, "](https://)");
        }
        Format::Link => {
            let label = text
                .replace('\\', "\\\\")
                .replace('[', "\\[")
                .replace(']', "\\]");
            return replace(source, bytes, &format!("[{label}]("), "https://", ")");
        }
        Format::Bold => ("**".to_owned(), "**".to_owned()),
        Format::Italic => ("*".to_owned(), "*".to_owned()),
        Format::Code => code_span(text),
    };
    // A second activation on the same selection removes its delimiters.
    let combined = source[..start].ends_with("***") && source[end..].starts_with("***");
    let bold = source[..start].ends_with("**") && source[end..].starts_with("**");
    if !selected.is_empty()
        && source[..start].ends_with(&left)
        && source[end..].starts_with(&right)
        && (action != Format::Italic || !bold || combined)
    {
        return replace(source, start - left.len()..end + right.len(), "", text, "");
    }
    replace(source, bytes, &left, text, &right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_commands_keep_utf16_selection_and_toggle_off() {
        for (command, wrapped, expected) in [
            (Format::Bold, "🌴 **café🌊**!", 5..11),
            (Format::Italic, "🌴 *café🌊*!", 4..10),
            (Format::Code, "🌴 `café🌊`!", 4..10),
        ] {
            let original = "🌴 café🌊!";
            let edit = apply(command, original, 3..9);
            assert_eq!(edit.text, wrapped);
            assert_eq!(edit.selection, expected);
            let undo = apply(command, &edit.text, edit.selection);
            assert_eq!(undo.text, original);
            assert_eq!(undo.selection, 3..9);
        }
        let italic = apply(Format::Italic, "**bay**", 2..5);
        assert_eq!(italic.text, "***bay***");
        assert_eq!(
            apply(Format::Italic, &italic.text, italic.selection).text,
            "**bay**"
        );
    }

    #[test]
    fn emphasis_puts_selected_whitespace_outside_the_delimiters() {
        let formatted = apply(Format::Bold, "a  reef  dive", 1..9);
        assert_eq!(formatted.text, "a  **reef**  dive");
        assert_eq!(formatted.selection, 5..9);
        let formatted = apply(Format::Italic, "  ", 0..2);
        assert_eq!(formatted.text, "  *Italic*");
    }

    #[test]
    fn links_select_destination_and_new_spans_select_placeholder() {
        let edit = apply(Format::Link, "Go home", 3..7);
        assert_eq!(edit.text, "Go [home](https://)");
        assert_eq!(edit.selection, 10..18);
        let label = apply(Format::Link, r"Gate ] \ [", 0..10);
        assert_eq!(label.text, r"[Gate \] \\ \[](https://)");
        assert_eq!(&label.text[label.selection], "https://");
        for (command, text, selection) in [
            (Format::Link, "[Link](https://)", 1..5),
            (Format::Code, "`Code`", 1..5),
            (Format::Bold, "**Bold**", 2..6),
            (Format::Italic, "*Italic*", 1..7),
        ] {
            let edit = apply(command, "", 0..0);
            assert_eq!(edit.text, text);
            assert_eq!(edit.selection, selection);
        }
    }

    #[test]
    fn line_actions_cover_whole_lines_and_exclude_trailing_boundary() {
        for (action, marker) in [
            (Format::Heading, "## "),
            (Format::List, "- "),
            (Format::Quote, "> "),
        ] {
            let original = "one\ntwo\nthree\nfour";
            let edit = apply(action, original, 5..14);
            assert_eq!(edit.text, format!("one\n{marker}two\n{marker}three\nfour"));
            assert_eq!(apply(action, &edit.text, edit.selection).text, original);
            let empty = apply(action, "🎣\n", 3..3);
            assert_eq!(empty.text, format!("🎣\n{marker}"));
            assert_eq!(empty.selection, 3 + marker.len()..3 + marker.len());
        }
    }

    #[test]
    fn code_handles_backticks_and_offsets_never_split_surrogate_pairs() {
        let edit = apply(Format::Code, "`a` `b`", 0..7);
        assert_eq!(edit.text, "`` `a` `b` ``");
        assert_eq!(
            apply(Format::Code, &edit.text, edit.selection).text,
            "`a` `b`"
        );
        assert_eq!(apply(Format::Bold, "🌊", 1..99).text, "**🌊**");
        assert_eq!(apply(Format::List, "🌊", 99..99).text, "- 🌊");
    }

    #[test]
    fn shortcuts_accept_control_or_command_only() {
        for (key, action) in [
            ("b", Format::Bold),
            ("I", Format::Italic),
            ("k", Format::Link),
        ] {
            for modifier in [Modifiers::CONTROL, Modifiers::META] {
                assert_eq!(
                    Format::shortcut(Key::Character(key.into()), modifier),
                    Some(action)
                );
                for extra in [Modifiers::SHIFT, Modifiers::ALT] {
                    assert_eq!(
                        Format::shortcut(Key::Character(key.into()), modifier | extra),
                        None
                    );
                }
            }
        }
        assert_eq!(
            Format::shortcut(Key::Character("k".into()), Modifiers::empty()),
            None
        );
        assert_eq!(
            Format::shortcut(Key::Character("x".into()), Modifiers::META),
            None
        );
        assert_eq!(Format::shortcut(Key::Enter, Modifiers::CONTROL), None);
    }
}
