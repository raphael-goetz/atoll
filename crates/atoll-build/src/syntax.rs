//! What a builder types for a pattern and a mask. The grammar with examples
//! is in `docs/guide/building.md`.
//!
//! ```text
//! pattern = share { "," share }
//! share   = [ weight "*" ] block
//! mask    = part { "&" part }
//! part    = [ "!" ] block { "," block }
//! block   = name [ "[" property "=" value { "," property "=" value } "]" ]
//! ```
//!
//! There are no spaces. A name without a namespace means `minecraft:`.

use std::collections::BTreeSet;

use atoll_pumpkin::{UnknownBlock, state_with, states_with};

use crate::edit::{Cell, Mask, Pattern};

/// Longest text of a pattern or a mask.
pub const MAX_TEXT: usize = 1024;

/// Why a text was not understood.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("character {at}: {reason}")]
pub struct SyntaxError {
    /// Where, counted from 1.
    pub at: usize,
    /// What is wrong there.
    pub reason: String,
}

struct Reader<'a> {
    text: &'a str,
    /// Byte offset of the next character.
    next: usize,
}

struct Named<'a> {
    at: usize,
    name: String,
    /// Position, key and value of each property.
    properties: Vec<(usize, &'a str, &'a str)>,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Result<Self, SyntaxError> {
        let reader = Self { text, next: 0 };
        if text.len() > MAX_TEXT {
            return Err(reader.error(0, format!("longer than {MAX_TEXT} characters")));
        }
        Ok(reader)
    }

    /// `offset` counts bytes, the message characters.
    fn error(&self, offset: usize, reason: impl Into<String>) -> SyntaxError {
        let before = self.text.char_indices().filter(|(at, _)| *at < offset);
        SyntaxError {
            at: before.count() + 1,
            reason: reason.into(),
        }
    }

    fn peek(&self) -> Option<char> {
        self.text.get(self.next..)?.chars().next()
    }

    fn take(&mut self, wanted: char) -> bool {
        let found = self.peek() == Some(wanted);
        if found {
            self.next += wanted.len_utf8();
        }
        found
    }

    fn word(&mut self, what: &str) -> Result<(usize, &'a str), SyntaxError> {
        let start = self.next;
        while let Some('a'..='z' | '0'..='9' | '_' | '-' | '.' | '/' | ':') = self.peek() {
            self.next += 1;
        }
        let word = &self.text[start..self.next];
        if word.is_empty() {
            return Err(match self.peek() {
                None => self.error(start, format!("{what} is missing at the end")),
                Some(found) => self.error(start, format!("expected {what}, found \"{found}\"")),
            });
        }
        Ok((start, word))
    }

    fn block(&mut self) -> Result<Named<'a>, SyntaxError> {
        let (at, name) = self.word("a block")?;
        self.named(at, name)
    }

    /// The rest of a block after its name.
    fn named(&mut self, at: usize, name: &str) -> Result<Named<'a>, SyntaxError> {
        let name = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        let mut properties = Vec::new();
        let open = self.next;
        if self.take('[') {
            loop {
                let (start, key) = self.word("a property")?;
                if !self.take('=') {
                    return Err(self.error(self.next, "expected \"=\" after the property"));
                }
                let (_, value) = self.word("a value")?;
                properties.push((start, key, value));
                if self.take(']') {
                    break;
                }
                if !self.take(',') {
                    return Err(match self.peek() {
                        None => self.error(open, "this \"[\" is never closed"),
                        Some(_) => self.error(self.next, "expected \",\" or \"]\""),
                    });
                }
            }
        }
        Ok(Named {
            at,
            name,
            properties,
        })
    }

    fn resolve<T>(
        &self,
        block: &Named<'_>,
        look_up: impl Fn(&str, &[(&str, &str)]) -> Result<T, UnknownBlock>,
    ) -> Result<T, SyntaxError> {
        let pairs: Vec<_> = block
            .properties
            .iter()
            .map(|(_, key, value)| (*key, *value))
            .collect();
        look_up(&block.name, &pairs).map_err(|error| match error {
            UnknownBlock::Name => self.error(block.at, format!("unknown block {}", block.name)),
            UnknownBlock::Property(index) => {
                let (at, key, value) = block.properties[index];
                let name = &block.name;
                self.error(at, format!("{name} has no state with {key}={value}"))
            }
        })
    }

    fn end(&self, expected: &str) -> Result<(), SyntaxError> {
        match self.peek() {
            None => Ok(()),
            Some(found) => {
                Err(self.error(self.next, format!("expected {expected}, found \"{found}\"")))
            }
        }
    }
}

/// Read a pattern: one block, or several with an optional weight each.
///
/// # Errors
///
/// Names the first character that does not fit.
pub fn pattern(text: &str) -> Result<Pattern, SyntaxError> {
    let mut reader = Reader::new(text)?;
    let mut shares = Vec::new();
    loop {
        let (at, word) = reader.word("a block")?;
        let (weight, block) = if reader.take('*') {
            let weight = word
                .parse::<u32>()
                .ok()
                .filter(|weight| (1..=10_000).contains(weight))
                .ok_or_else(|| reader.error(at, "expected a weight from 1 to 10000"))?;
            (weight, reader.block()?)
        } else {
            (1, reader.named(at, word)?)
        };
        let state = reader.resolve(&block, state_with)?;
        shares.push((weight, Cell::plain(state)));
        if !reader.take(',') {
            break;
        }
    }
    reader.end("\",\" or the end")?;
    Ok(match shares.as_slice() {
        [(_, cell)] => Pattern::One(cell.clone()),
        _ => Pattern::Weighted(shares),
    })
}

/// Read a mask: blocks that may change, or with `!` those that may not.
///
/// # Errors
///
/// Names the first character that does not fit.
pub fn mask(text: &str) -> Result<Mask, SyntaxError> {
    let mut reader = Reader::new(text)?;
    let mut parts = Vec::new();
    loop {
        let not = reader.take('!');
        let mut states = BTreeSet::new();
        loop {
            let block = reader.block()?;
            states.extend(reader.resolve(&block, states_with)?);
            if !reader.take(',') {
                break;
            }
        }
        let part = Mask::States(states);
        parts.push(if not { part.inverted() } else { part });
        if !reader.take('&') {
            break;
        }
    }
    reader.end("\",\", \"&\" or the end")?;
    Ok(match <[Mask; 1]>::try_from(parts) {
        Ok([part]) => part,
        Err(parts) => Mask::All(parts),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_from_name;

    fn state(name: &str) -> u16 {
        state_from_name(name).unwrap()
    }

    #[test]
    fn patterns_have_weights_and_partial_states() {
        let stone = Cell::plain(state("minecraft:stone"));
        assert_eq!(pattern("stone"), Ok(Pattern::One(stone.clone())));
        assert_eq!(pattern("minecraft:stone"), Ok(Pattern::One(stone.clone())));
        // Unnamed properties keep their default.
        let stairs =
            state("minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]");
        assert_eq!(
            pattern("3*stone,oak_stairs[facing=east]"),
            Ok(Pattern::Weighted(vec![
                (3, stone),
                (1, Cell::plain(stairs))
            ]))
        );
    }

    #[test]
    fn masks_match_kinds_states_and_their_opposite() {
        let Ok(Mask::States(kinds)) = mask("oak_log,air") else {
            panic!("a set of states");
        };
        // Three axes and air.
        assert_eq!(kinds.len(), 4);
        let Ok(Mask::States(upper)) = mask("oak_stairs[half=top]") else {
            panic!("a set of states");
        };
        assert_eq!(upper.len(), 40);
        let part = |text| mask(text).unwrap();
        assert_eq!(
            part("!air&!stone,dirt"),
            Mask::All(vec![part("air").inverted(), part("stone,dirt").inverted()])
        );
    }

    #[test]
    fn an_error_names_the_character() {
        let cases = [
            ("", 1, "missing at the end"),
            ("stone,", 7, "missing at the end"),
            ("stone,stnoe", 7, "unknown block minecraft:stnoe"),
            ("2*stone,0*dirt", 9, "weight"),
            ("oak_log[axis=q]", 9, "no state with axis=q"),
            (
                "oak_log[axis=x,facing=east]",
                16,
                "no state with facing=east",
            ),
            ("oak_log[axis=x", 8, "never closed"),
            ("oak_log[axis]", 13, "\"=\""),
            ("stone dirt", 6, "found \" \""),
            ("Stone", 1, "found \"S\""),
        ];
        for (text, at, reason) in cases {
            let error = pattern(text).unwrap_err();
            assert_eq!(error.at, at, "{text}: {error}");
            assert!(error.reason.contains(reason), "{text}: {error}");
        }
        for (text, at) in [("!", 2), ("stone&", 7), ("stone|dirt", 6), ("!!air", 2)] {
            assert_eq!(mask(text).unwrap_err().at, at, "{text}");
        }
        assert_eq!(mask(&"a".repeat(MAX_TEXT + 1)).unwrap_err().at, 1);
    }
}
