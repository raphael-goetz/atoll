//! Dioxus reads a key only on the first root of a block. On anything inside an
//! element it drops the key without a word, and the state that should start
//! again stays.
use super::styles::audit;
use std::io;

/// Lines with a key inside an element. The children of a component are a block
/// of their own, and so is what `if`, `for`, `match` and `rsx!` hold.
fn dropped(source: &str) -> Vec<usize> {
    let mut found = Vec::new();
    // For each open bracket, whether an element opened it and where its
    // current item begins.
    let mut open = vec![(false, 0)];
    let mut at = 0;
    while let (Some(next), Some(&(_, start))) = (source[at..].chars().next(), open.last()) {
        let item = source[start..at].trim();
        let mut end = at + next.len_utf8();
        let mut begin = start;
        if let Some(after) = skip(source, at) {
            end = after;
            if item.is_empty() {
                begin = end;
            }
        } else if matches!(next, ',' | ';') {
            begin = end;
        } else if matches!(next, '{' | '(' | '[') {
            open.push((next == '{' && element(item), end));
            begin = end;
        } else if matches!(next, '}' | ')' | ']') {
            open.pop();
            let outer = open.last().map_or(0, |level| level.1);
            begin = if next == '}' { end } else { outer };
        } else if item.is_empty()
            && open.iter().nth_back(1).is_some_and(|parent| parent.0)
            && source[at..]
                .strip_prefix("key")
                .and_then(|rest| rest.trim_start().strip_prefix(':'))
                .is_some_and(|value| value.trim_start().starts_with('"'))
        {
            found.push(source[..at].matches('\n').count() + 1);
        }
        if let Some(level) = open.last_mut() {
            level.1 = begin;
        }
        at = end;
    }
    assert_eq!(open.len(), 1, "misread the brackets of {source:.80}");
    found
}

fn element(item: &str) -> bool {
    item != "else"
        && item.starts_with(|c: char| c.is_ascii_lowercase())
        && item.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The end of a comment or literal that begins here. It can hold brackets.
fn skip(source: &str, at: usize) -> Option<usize> {
    let rest = &source[at..];
    let after = |from: usize, end: &str| {
        let found = rest[from..].find(end).map(|i| from + i + end.len());
        Some(at + found.unwrap_or(rest.len()))
    };
    if rest.starts_with("//") {
        return after(2, "\n");
    }
    if rest.starts_with('"') {
        let before = source[..at].trim_end_matches('#');
        if before.ends_with('r') {
            return after(1, &format!("\"{}", "#".repeat(at - before.len())));
        }
        let mut escaped = true;
        let quote = rest.find(|c| {
            let ends = c == '"' && !escaped;
            escaped = !escaped && c == '\\';
            ends
        });
        return Some(at + quote.map_or(rest.len(), |i| i + 1));
    }
    // A lifetime has no second quote.
    let mut text = rest.strip_prefix('\'')?.chars();
    match text.next()? {
        '\\' => after(2 + text.next()?.len_utf8(), "'"),
        letter => (text.next()? == '\'').then_some(at + 2 + letter.len_utf8()),
    }
}

#[test]
fn every_key_is_where_dioxus_reads_it() -> io::Result<()> {
    let sample = r#"rsx! {
        li { key: "{id}", "{name}" }
        section { class: "a }", // {
            "text" Notes { id, key: "{id}" }
            p { key:"{id}" }
            if open == '{' { p { key: "{id}" } } else { p { key: "{id}" } }
            for row in rows { Row { key: "{row}", row } }
            match row { Some(id) => rsx! { p { key: "{id}" } }, None => rsx! {} }
            Details { Notes { key: "{id}", id } }
        }
    }"#;
    assert_eq!(dropped(sample), [4, 5]);
    let dropped = audit(dropped)?;
    assert!(
        dropped.is_empty(),
        "Give these keys a block of their own, as in `for id in [id] {{ Notes {{ key: \"{{id}}\" }} }}`: {}",
        dropped.join(", ")
    );
    Ok(())
}
