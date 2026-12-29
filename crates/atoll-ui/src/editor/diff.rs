use std::{ops::Range, rc::Rc};

use crate::{Button, ButtonVariant, ControlSize, PaneFrame, ToolbarAction, ToolbarPriority};
use dioxus::prelude::*;
use similar::{Algorithm, ChangeTag, DiffTag, TextDiff, utils::diff_words};

/// How to arrange the original and revised lines in a diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffMode {
    /// Show removed lines before their replacements in a single column.
    #[default]
    Unified,
    /// Align replacements across two columns, leaving gaps for unmatched lines.
    Split,
}

#[derive(Default, PartialEq)]
struct Comparison {
    added: usize,
    removed: usize,
    blocks: Vec<Block>,
}

#[derive(PartialEq)]
enum Block {
    Common {
        old: usize,
        new: usize,
        lines: Rc<[String]>,
    },
    Edit {
        removed: Vec<Line>,
        added: Vec<Line>,
    },
}

#[derive(PartialEq)]
struct Line {
    number: usize,
    spans: Vec<(bool, String)>,
    ending: Option<&'static str>,
}

fn content(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn ending(line: &str) -> &'static str {
    match &line[content(line).len()..] {
        "\r\n" => "CRLF",
        "\r" => "CR",
        "\n" => "LF",
        _ => "No newline",
    }
}

impl Comparison {
    fn new(before: &str, after: &str) -> Self {
        let mut result = Self::default();
        if before == after {
            return result;
        }
        let diff = TextDiff::from_lines(before, after);
        for op in diff.ops() {
            let (tag, old, new) = op.as_tag_tuple();
            let left = &diff.old_slices()[old.clone()];
            let right = &diff.new_slices()[new.clone()];
            if tag == DiffTag::Equal {
                result.blocks.push(Block::Common {
                    old: old.start + 1,
                    new: new.start + 1,
                    lines: left.iter().map(|s| content(s).to_owned()).collect(),
                });
                continue;
            }

            // Pair only within this replacement. A longer side keeps its
            // remaining lines as independent insertions or deletions.
            result.removed += old.len();
            result.added += new.len();
            let mut removed = Vec::with_capacity(old.len());
            let mut added = Vec::with_capacity(new.len());
            for offset in 0..old.len().max(new.len()) {
                let a = left.get(offset).copied();
                let b = right.get(offset).copied();
                let words = match (a, b) {
                    (Some(a), Some(b)) => diff_words(Algorithm::Myers, content(a), content(b)),
                    _ => Vec::new(),
                };
                let line = |number, text: &str, other: Option<&str>, skip| {
                    let spans = if other.is_some() {
                        words
                            .iter()
                            .filter(|(tag, _)| *tag != skip)
                            .map(|(tag, word)| (*tag != ChangeTag::Equal, (*word).to_owned()))
                            .collect()
                    } else {
                        vec![(false, content(text).to_owned())]
                    };
                    let eol = ending(text);
                    let ending = (other.map_or("LF", ending) != eol).then_some(eol);
                    Line {
                        number,
                        spans,
                        ending,
                    }
                };
                if let Some(text) = a {
                    removed.push(line(old.start + offset + 1, text, b, ChangeTag::Insert));
                }
                if let Some(text) = b {
                    added.push(line(new.start + offset + 1, text, a, ChangeTag::Delete));
                }
            }
            result.blocks.push(Block::Edit { removed, added });
        }
        result
    }
}

// File boundaries need context only on the side adjacent to an edit.
// Overlapping context windows leave nothing hidden.
fn folded(len: usize, first: bool, last: bool, context: usize) -> Range<usize> {
    let start = if first { 0 } else { context.min(len) };
    let end = if last {
        len
    } else {
        len.saturating_sub(context)
    };
    start..end.max(start)
}

/// Review two authorized text revisions. The initial mode defaults to unified.
/// The toolbar switches layout locally. Keep three unchanged lines beside each
/// edit by default. Each replacement counts as both a removal and an addition.
#[component]
pub fn DiffView(
    before: String,
    after: String,
    #[props(default = "Revision changes".to_owned())] label: String,
    #[props(default)] mode: DiffMode,
    #[props(default = 3)] context: usize,
) -> Element {
    let mut layout = use_signal(|| mode);
    let comparison = use_memo(use_reactive((&before, &after), |(before, after)| {
        Comparison::new(&before, &after)
    }));
    let diff = comparison.read();
    let split = layout() == DiffMode::Split;
    let empty = diff.added == 0 && diff.removed == 0;
    let commands = [(DiffMode::Unified, "Unified"), (DiffMode::Split, "Split")]
        .into_iter()
        .filter(|_| !empty)
        .map(|(choice, name)| {
            ToolbarAction::new(name, ToolbarPriority::Primary, move || layout.set(choice))
                .pressed(layout() == choice)
        })
        .collect();
    rsx! {
        PaneFrame {
            title: label.clone(),
            commands,
            actions: rsx! {
                span { class: "ui-diff-counts",
                    span { class: "ui-diff-added", "+{diff.added}" span { class: "ui-sr-only", " added" } }
                    span { class: "ui-diff-removed", "−{diff.removed}" span { class: "ui-sr-only", " removed" } }
                }
            },
            if empty {
                p { class: "ui-diff-empty", "No changes" }
            } else {
                div { class: "ui-data-scroll", role: "region", aria_label: "{label} lines", tabindex: "0",
                    table { class: "ui-diff", "data-split": "{split}",
                        caption { class: "ui-sr-only", "{label}" }
                        thead { tr {
                            if split {
                                th { scope: "col", colspan: "2", "Before" }
                                th { scope: "col", colspan: "2", "After" }
                            } else {
                                th { scope: "col", "Old" }
                                th { scope: "col", "New" }
                                th { scope: "col", "Changes" }
                            }
                        } }
                        for (index, block) in diff.blocks.iter().enumerate() {
                            match block {
                                Block::Common { old, new, lines } => rsx! {
                                    ContextRows {
                                        old: *old, new: *new, lines: lines.clone(), split,
                                        hidden: folded(lines.len(), index == 0, index + 1 == diff.blocks.len(), context),
                                    }
                                },
                                Block::Edit { removed, added } => edit_rows(removed, added, split),
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ContextRows(
    old: usize,
    new: usize,
    lines: Rc<[String]>,
    split: bool,
    hidden: Range<usize>,
) -> Element {
    let mut open = use_signal(|| false);
    let id = format!("ui-diff-context-{}", dioxus::core::current_scope_id().0);
    let count = hidden.len();
    let noun = if count == 1 { "line" } else { "lines" };
    let verb = if open() { "Hide" } else { "Show" };
    let row = |i: usize| {
        rsx! {
            tr {
                td { class: "ui-diff-number", "{old + i}" }
                if split { td { class: "ui-diff-text", "{lines[i]}" } }
                td { class: "ui-diff-number", "{new + i}" }
                td { class: "ui-diff-text", "{lines[i]}" }
            }
        }
    };
    rsx! {
        tbody { for i in 0..hidden.start { {row(i)} } }
        if count > 0 {
            tbody { tr { td { class: "ui-diff-fold", colspan: if split { "4" } else { "3" },
                Button {
                    label: "{verb} {count} unchanged {noun}",
                    expanded: open(), controls: id.clone(), size: ControlSize::Small,
                    variant: ButtonVariant::Link, on_press: move |_| open.toggle(),
                }
            } } }
            tbody { id, hidden: !open(),
                if open() { for i in hidden.clone() { {row(i)} } }
            }
        }
        tbody { for i in hidden.end..lines.len() { {row(i)} } }
    }
}

fn edit_rows(removed: &[Line], added: &[Line], split: bool) -> Element {
    rsx! {
        tbody {
            if split {
                for i in 0..removed.len().max(added.len()) {
                    tr {
                        {edit_cells(removed.get(i), false, true)}
                        {edit_cells(added.get(i), true, true)}
                    }
                }
            } else {
                for line in removed { tr { {edit_cells(Some(line), false, false)} } }
                for line in added { tr { {edit_cells(Some(line), true, false)} } }
            }
        }
    }
}

fn edit_cells(line: Option<&Line>, added: bool, split: bool) -> Element {
    let Some(line) = line else {
        return rsx! { td { colspan: "2", class: "ui-diff-gap" } };
    };
    let (class, sign, name) = if added {
        ("ui-diff-added", "+", "Added")
    } else {
        ("ui-diff-removed", "−", "Removed")
    };
    rsx! {
        if added && !split { td { class: "ui-diff-number {class}" } }
        td { class: "ui-diff-number {class}", "{line.number}" }
        if !added && !split { td { class: "ui-diff-number {class}" } }
        td { class: "ui-diff-text {class}",
            span { class: "ui-diff-sign", aria_hidden: "true", "{sign}" }
            span { class: "ui-sr-only", "{name} " }
            for (changed, text) in &line.spans {
                if *changed { mark { "{text}" } } else { "{text}" }
            }
            if let Some(ending) = line.ending { mark { class: "ui-diff-ending", "{ending}" } }
        }
    }
}

pub(super) const CSS: &str = r#"
.ui-diff-counts, .ui-diff {
  font:var(--type-code); letter-spacing:var(--tracking-code); font-variant-numeric:tabular-nums
}
.ui-diff-counts {display:flex; gap:var(--space-3); padding-inline:var(--space-2)}
.ui-diff-added {color:var(--success)}
.ui-diff-removed {color:var(--danger)}
.ui-diff-empty {padding:var(--space-4); background:var(--canvas); color:var(--muted)}
.ui-pane:fullscreen > .ui-data-scroll:has(> .ui-diff) {flex:1; max-block-size:none}
.ui-data-scroll .ui-diff :is(th,td) {padding-inline:var(--space-2)}
.ui-data-scroll .ui-diff td {vertical-align:top; block-size:0; padding-block:var(--space-1); border:0}
.ui-data-scroll .ui-diff .ui-diff-number {
  color:var(--muted); inline-size:1%; text-align:end; user-select:none; white-space:nowrap;
  border-inline-end:var(--stroke-hairline) solid var(--border)
}
.ui-data-scroll .ui-diff .ui-diff-text {
  position:relative; white-space:pre-wrap; overflow-wrap:anywhere; tab-size:4;
  padding-inline-start:var(--space-6)
}
.ui-diff[data-split=true] .ui-diff-text {inline-size:49%; min-inline-size:16ch}
.ui-diff[data-split=true] :is(th:nth-child(2),td:nth-child(3)) {border-inline-start:var(--stroke-hairline) solid var(--border)}
.ui-diff .ui-diff-sign {position:absolute; inset-inline-start:var(--space-2); user-select:none}
.ui-diff .ui-diff-added {background:var(--success-soft)}
.ui-diff .ui-diff-removed {background:var(--danger-soft)}
.ui-diff .ui-diff-number:is(.ui-diff-added,.ui-diff-removed) {color:var(--text)}
.ui-diff .ui-diff-text mark {
  color:var(--canvas); font-weight:600; text-decoration:underline; text-underline-offset:var(--space-half)
}
.ui-diff .ui-diff-added mark {background:var(--success)}
.ui-diff .ui-diff-removed mark {background:var(--danger)}
.ui-diff-ending {margin-inline-start:var(--space-2); padding-inline:var(--space-1)}
.ui-data-scroll .ui-diff .ui-diff-fold {background:var(--surface); padding:var(--space-1h) var(--space-2)}
.ui-diff-gap {background:var(--raised)}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insertions_and_deletions_shift_independent_line_numbers() {
        for (before, after, plus, minus) in [
            ("", "a\nb\n", 2, 0),
            ("a\nb\n", "", 0, 2),
            ("a\n", "a\n", 0, 0),
            ("", "", 0, 0),
            ("a\n\nb", "a\nb", 0, 1),
        ] {
            let comparison = Comparison::new(before, after);
            assert_eq!((comparison.added, comparison.removed), (plus, minus));
        }
        let diff = Comparison::new("one\ntwo\nthree\n", "one\ninsert\ntwo\n");
        assert!(matches!(
            diff.blocks[2],
            Block::Common { old: 2, new: 3, .. }
        ));
        assert!(matches!(&diff.blocks[3], Block::Edit { removed, .. } if removed[0].number == 3));
    }

    #[test]
    fn replacements_preserve_spaces_and_mark_only_changed_words() {
        let diff = Comparison::new("a\nCafé  at dusk\n", "a\nCafé  at dawn\nextra\n");
        assert_eq!((diff.added, diff.removed), (2, 1));
        let Block::Edit { removed, added } = &diff.blocks[1] else {
            panic!("expected replacement")
        };
        assert_eq!(
            removed[0].spans,
            [(false, "Café  at ".into()), (true, "dusk".into())]
        );
        assert_eq!(
            added[0].spans,
            [(false, "Café  at ".into()), (true, "dawn".into())]
        );
        assert_eq!(added[1].spans, [(false, "extra".into())]);
        assert_eq!((removed[0].number, added[1].number), (2, 3));
    }

    #[test]
    fn unpaired_lines_expose_nondefault_endings() {
        for (text, label) in [
            ("a", Some("No newline")),
            ("a\r\n", Some("CRLF")),
            ("a\n", None),
        ] {
            for (before, after) in [("", text), (text, "")] {
                let diff = Comparison::new(before, after);
                let Block::Edit { removed, added } = &diff.blocks[0] else {
                    panic!("expected an edit")
                };
                assert_eq!(removed.iter().chain(added).next().unwrap().ending, label);
            }
        }
    }

    #[test]
    fn newline_only_edits_remain_visible() {
        let diff = Comparison::new("text\r\n", "text");
        let Block::Edit { removed, added } = &diff.blocks[0] else {
            panic!("expected replacement")
        };
        assert_eq!(removed[0].ending, Some("CRLF"));
        assert_eq!(added[0].ending, Some("No newline"));
    }

    #[test]
    fn folds_omit_only_lines_outside_each_context_window() {
        assert_eq!(folded(8, true, false, 3), 0..5);
        assert_eq!(folded(8, false, false, 3), 3..5);
        assert_eq!(folded(8, false, true, 3), 3..8);
        assert_eq!(folded(8, false, false, 0), 0..8);
        assert!(folded(4, false, false, 3).is_empty());
        assert!(folded(4, false, false, usize::MAX).is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn both_modes_label_lines_counts_changes_and_disclosures() {
        for mode in [DiffMode::Unified, DiffMode::Split] {
            let html = dioxus::ssr::render_element(rsx! {
                DiffView {
                    label: "Greeting", mode, context: 1,
                    before: "skip me\nnear\nHello dusk\n",
                    after: "skip me\nnear\nHello dawn\n<script>\n",
                }
            });
            for part in [
                "class=\"ui-data-scroll\"",
                "aria-label=\"Greeting lines\"",
                "tabindex=\"0\"",
                "class=\"ui-diff\"",
                "aria-pressed=\"true\"",
                "aria-expanded=\"false\"",
                "aria-controls=\"ui-diff-context-",
                "id=\"ui-diff-context-",
                "Show 1 unchanged line",
                "+2",
                "−1",
                "near",
                "<mark>dusk</mark>",
                "<mark>dawn</mark>",
                "&#60;script&#62;",
            ] {
                assert!(html.contains(part), "missing {part} in {html}");
            }
            assert!(!html.contains("<script>") && !html.contains("skip me"));
            assert_eq!(html.contains("ui-diff-gap"), mode == DiffMode::Split);
            assert_eq!(
                html.matches("near").count(),
                if mode == DiffMode::Split { 2 } else { 1 }
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn identical_inputs_report_no_changes() {
        let html = dioxus::ssr::render_element(rsx! { DiffView { before: "yes", after: "yes" } });
        assert!(html.contains("No changes") && !html.contains("<table"));
    }
}
