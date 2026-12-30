//! The SPDX subset used by the SDK check and the archive license collector.
//! Parse both sides even when one decides the result, so invalid input fails.

pub(super) fn covered(expression: &str, mut has_text: impl FnMut(&str) -> bool) -> bool {
    let normalized = expression
        .replace('/', " OR ")
        .replace('(', " ( ")
        .replace(')', " ) ");
    let mut tokens = normalized.split_whitespace().peekable();
    alternatives(&mut tokens, &mut has_text, 0) == Some(true) && tokens.next().is_none()
}

type Tokens<'a> = std::iter::Peekable<std::str::SplitWhitespace<'a>>;

fn alternatives(
    tokens: &mut Tokens<'_>,
    covered: &mut dyn FnMut(&str) -> bool,
    depth: u8,
) -> Option<bool> {
    let mut allowed = conjunction(tokens, covered, depth)?;
    while tokens.next_if_eq(&"OR").is_some() {
        allowed |= conjunction(tokens, covered, depth)?;
    }
    Some(allowed)
}

fn conjunction(
    tokens: &mut Tokens<'_>,
    covered: &mut dyn FnMut(&str) -> bool,
    depth: u8,
) -> Option<bool> {
    let mut allowed = term(tokens, covered, depth)?;
    while tokens.next_if_eq(&"AND").is_some() {
        allowed &= term(tokens, covered, depth)?;
    }
    Some(allowed)
}

fn term(tokens: &mut Tokens<'_>, covered: &mut dyn FnMut(&str) -> bool, depth: u8) -> Option<bool> {
    if tokens.next_if_eq(&"(").is_some() {
        if depth >= 64 {
            return None;
        }
        let allowed = alternatives(tokens, covered, depth + 1)?;
        tokens.next_if_eq(&")")?;
        return Some(allowed);
    }
    let license = identifier(tokens)?;
    if tokens.next_if_eq(&"WITH").is_some() {
        let exception = identifier(tokens)?;
        return Some(covered(&format!("{license} WITH {exception}")));
    }
    Some(covered(license))
}

fn identifier<'a>(tokens: &mut Tokens<'a>) -> Option<&'a str> {
    tokens.next().filter(|word| {
        !matches!(*word, "AND" | "OR" | "WITH")
            && word
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-+:".contains(&c))
    })
}
