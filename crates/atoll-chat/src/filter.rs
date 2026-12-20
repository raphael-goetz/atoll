//! Compile once per profile revision, off the dispatch path. Literal patterns
//! use a shared Aho-Corasick automaton. Overlap and edit-distance work have
//! deterministic ceilings, independent of host speed or clock precision.
//!
//! Both rules and input receive NFKD, lowercase conversion, a curated set of
//! common Latin lookalikes and digit substitutions, and removal of combining
//! marks and separators. This is intentionally lossy. Use only for comparisons,
//! never for rendering, attribution or signature verification.

use std::collections::BTreeMap;

use aho_corasick::AhoCorasick;
use atoll_types::chat::filter::{Action, FilterSet, Matcher};
use thiserror::Error;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub(crate) const MAX_BYTES: usize = 4096;
const MAX_SCALARS: usize = 4096;
const MAX_RULES: usize = 8192;
const MAX_RULE_BYTES: usize = 256;
const MAX_PROFILE_BYTES: usize = 256 * 1024;
const MAX_HITS: usize = 8192;
const MAX_FUZZY_RULES: usize = 64;
const MAX_FUZZY_LENGTH: usize = 32;
const MAX_CELLS: usize = 512 * 1024;

/// Text-free diagnostic codes. Every evaluation error must stop dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum FilterError {
    /// Invalid profile metadata or aggregate size.
    #[error("invalid filter profile")]
    InvalidSet,
    /// Invalid condition or action, or matcher failure.
    #[error("invalid filter rule")]
    InvalidRule,
    /// Raw input or normalized expansion exceeded its limit.
    #[error("chat input too long")]
    TooLong,
    /// Overlap enumeration or fuzzy comparison exhausted its budget.
    #[error("filter work limit reached")]
    WorkLimit,
}

/// Internal comparison result. Never log the folded key or return it to staff.
pub struct Evaluation {
    /// Action chosen in configuration order.
    pub action: Action,
    /// Ephemeral key for duplicate detection.
    pub folded: String,
}

struct Fuzzy {
    index: usize,
    needle: Vec<char>,
    distance: usize,
}

/// Prepared indexes for one immutable filter revision. Rule indices preserve
/// first-match precedence across exact, overlapping literal and fuzzy matches.
pub struct CompiledFilter {
    exact: BTreeMap<String, usize>,
    patterns: Option<AhoCorasick>,
    pattern_indices: Vec<usize>,
    fuzzy: Vec<Fuzzy>,
    actions: Vec<Action>,
}

impl CompiledFilter {
    /// Validate every rule before making the revision available to dispatch.
    pub fn compile(set: &FilterSet) -> Result<Self, FilterError> {
        if set.revision == 0
            || set.rules.len() > MAX_RULES
            || set.name.len() > 64
            || !set.name.starts_with(|c: char| c.is_ascii_lowercase())
            || !set
                .name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.:/-".contains(&c))
        {
            return Err(FilterError::InvalidSet);
        }
        let mut exact = BTreeMap::new();
        let mut literals = BTreeMap::new();
        let mut fuzzy = Vec::new();
        let mut actions = Vec::new();
        let mut bytes = 0;
        for (index, rule) in set.rules.iter().enumerate() {
            if let Action::Reject { reason } = &rule.action
                && (reason.len() > MAX_RULE_BYTES
                    || reason.trim().is_empty()
                    || reason.chars().any(char::is_control))
            {
                return Err(FilterError::InvalidRule);
            }
            let text = match &rule.matcher {
                Matcher::Exact(s) | Matcher::Pattern(s) | Matcher::Fuzzy { text: s, .. } => s,
            };
            if text.len() > MAX_RULE_BYTES {
                return Err(FilterError::InvalidRule);
            }
            let key = fold(text)?;
            if key.is_empty() || key.len() > MAX_RULE_BYTES {
                return Err(FilterError::InvalidRule);
            }
            bytes += key.len();
            if bytes > MAX_PROFILE_BYTES {
                return Err(FilterError::InvalidSet);
            }
            match rule.matcher {
                Matcher::Exact(_) => {
                    exact.entry(key).or_insert(index);
                }
                Matcher::Pattern(_) => {
                    // Duplicate folded keys cannot win after their first
                    // occurrence. Avoid replicating them on failure links.
                    literals.entry(key).or_insert(index);
                }
                Matcher::Fuzzy { distance, .. } => {
                    let distance = usize::from(distance);
                    let needle: Vec<_> = key.chars().collect();
                    if fuzzy.len() >= MAX_FUZZY_RULES
                        || !(1..=2).contains(&distance)
                        || needle.len() <= distance * 2
                        || needle.len() > MAX_FUZZY_LENGTH
                    {
                        return Err(FilterError::InvalidRule);
                    }
                    fuzzy.push(Fuzzy {
                        index,
                        needle,
                        distance,
                    });
                }
            }
            actions.push(rule.action.clone());
        }
        let pattern_indices = literals.values().copied().collect();
        let patterns = if literals.is_empty() {
            None
        } else {
            Some(AhoCorasick::new(literals.into_keys()).map_err(|_| FilterError::InvalidRule)?)
        };
        Ok(Self {
            exact,
            patterns,
            pattern_indices,
            fuzzy,
            actions,
        })
    }

    /// Evaluate without mutating rate, duplicate, delivery or evidence state.
    /// Any exceeded budget fails the entire evaluation, including partial hits.
    pub fn evaluate(&self, raw: &str) -> Result<Evaluation, FilterError> {
        let folded = fold(raw)?;
        let mut winner = self
            .exact
            .get(&folded)
            .copied()
            .unwrap_or(self.actions.len());
        if let Some(patterns) = &self.patterns {
            let hits = patterns
                .try_find_overlapping_iter(&folded)
                .map_err(|_| FilterError::InvalidRule)?;
            for (count, hit) in hits.enumerate() {
                if count >= MAX_HITS {
                    return Err(FilterError::WorkLimit);
                }
                winner = winner.min(self.pattern_indices[hit.pattern().as_usize()]);
            }
        }
        if !self.fuzzy.is_empty() {
            let length = folded.chars().count();
            let mut cells = MAX_CELLS;
            for rule in &self.fuzzy {
                if rule.index >= winner {
                    break;
                }
                cells = cells
                    .checked_sub(length * rule.needle.len())
                    .ok_or(FilterError::WorkLimit)?;
                if rule.matches(&folded) {
                    winner = rule.index;
                    break;
                }
            }
        }
        let action = self.actions.get(winner).cloned().unwrap_or(Action::Allow);
        Ok(Evaluation { action, folded })
    }
}

impl Fuzzy {
    fn matches(&self, text: &str) -> bool {
        // Levenshtein over scalars. A free prefix (column zero) lets a match
        // begin anywhere. Each completed row tests a possible end position.
        let mut row: [usize; MAX_FUZZY_LENGTH + 1] = std::array::from_fn(|i| i);
        for ch in text.chars() {
            let mut diagonal = 0;
            for (i, &expected) in self.needle.iter().enumerate() {
                let above = row[i + 1];
                row[i + 1] = (diagonal + usize::from(ch != expected)).min(1 + above.min(row[i]));
                diagonal = above;
            }
            if row[self.needle.len()] <= self.distance {
                return true;
            }
        }
        false
    }
}

fn fold(text: &str) -> Result<String, FilterError> {
    if text.len() > MAX_BYTES {
        return Err(FilterError::TooLong);
    }
    let mut result = String::with_capacity(text.len());
    let mut budget = MAX_SCALARS;
    // NFKD maps lunate sigma to ordinary sigma, losing the C-shaped glyph.
    let glyphs = text.chars().map(|ch| match ch {
        'ϲ' | 'Ϲ' => 'c',
        _ => ch,
    });
    for ch in glyphs.nfkd().flat_map(char::to_lowercase) {
        budget = budget
            .checked_sub(if ch == 'ß' { 2 } else { 1 })
            .ok_or(FilterError::TooLong)?;
        let folded = match ch {
            '4' | '@' | 'а' | 'α' => 'a',
            '8' | 'в' | 'β' => 'b',
            'с' => 'c',
            'ԁ' => 'd',
            '3' | 'е' | 'ε' => 'e',
            'ɡ' | '9' => 'g',
            'һ' | 'н' | 'η' => 'h',
            '1' | 'і' | 'ι' | 'ı' => 'i',
            'ј' => 'j',
            'к' | 'κ' => 'k',
            'ӏ' => 'l',
            'м' | 'μ' => 'm',
            '0' | 'о' | 'ο' | 'ø' => 'o',
            'р' | 'ρ' => 'p',
            '5' | '$' | 'ѕ' => 's',
            '7' | 'т' | 'τ' => 't',
            'υ' => 'u',
            'ν' | 'ѵ' => 'v',
            'ԝ' => 'w',
            'х' | 'χ' => 'x',
            'у' => 'y',
            'ζ' => 'z',
            'ς' => 'σ',
            'ß' => {
                result.push('s');
                's'
            }
            // Hangul fillers can be alphabetic despite being invisible.
            '\u{115f}' | '\u{1160}' => continue,
            c if c.is_alphanumeric() && !is_combining_mark(c) => c,
            _ => continue,
        };
        result.push(folded);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use atoll_types::chat::filter::Rule;

    use super::*;

    fn profile(rules: Vec<Rule>) -> FilterSet {
        FilterSet {
            name: "test".into(),
            revision: 1,
            rules,
        }
    }

    fn rule(matcher: Matcher, action: Action) -> Rule {
        Rule { matcher, action }
    }

    #[test]
    fn folding_is_idempotent_and_preserves_matches_across_confusable_substitutions()
    -> Result<(), FilterError> {
        let filter = CompiledFilter::compile(&profile(vec![rule(
            Matcher::Pattern("code".into()),
            Action::Mask,
        )]))?;
        // Exhaust the product of substitutions and fragment separators. Also
        // exercise compatibility forms, decomposed accents and invisible marks.
        for c in ["C", "Ｃ", "с", "ϲ", "Ϲ", "c\u{301}", "𝐶"] {
            for o in ["0", "Ο", "о", "o", "ö", "Ø"] {
                for d in ["ԁ", "D", "𝑑", "Ḋ"] {
                    for e in ["3", "E", "е", "ε", "é"] {
                        for sep in ["", " ", ".-", "\u{200d}", "\u{3164}", "\u{fe0f}"] {
                            let variant = [c, o, d, e].join(sep);
                            let result = filter.evaluate(&variant)?;
                            assert_eq!(result.action, Action::Mask);
                            assert_eq!(result.folded, "code");
                            assert_eq!(fold(&result.folded)?, result.folded);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn normalization_keeps_unrelated_scripts_distinct() -> Result<(), FilterError> {
        for (one, two) in [
            ("Straße", "STRASSE"),
            ("café", "cafe\u{301}"),
            ("oﬃce", "office"),
            ("ＴＥＳＴ", "t3$7"),
            ("東京", "東 京"),
            ("한글", "한글"),
        ] {
            assert_eq!(fold(one)?, fold(two)?);
            assert!(!fold(one)?.is_empty());
        }
        assert_ne!(fold("東京")?, fold("大阪")?);
        Ok(())
    }

    #[test]
    fn precedence_is_rule_order_across_all_indexes_and_overlaps() -> Result<(), FilterError> {
        let reject = Action::Reject {
            reason: "Filtered".into(),
        };
        let filter = CompiledFilter::compile(&profile(vec![
            rule(Matcher::Exact("red apple".into()), Action::Allow),
            rule(Matcher::Pattern("apple".into()), Action::Hold),
            rule(Matcher::Pattern("app".into()), Action::Mask),
            rule(Matcher::Exact("green apple".into()), reject.clone()),
            rule(
                Matcher::Fuzzy {
                    text: "melon".into(),
                    distance: 1,
                },
                reject.clone(),
            ),
            rule(Matcher::Pattern("juice".into()), Action::Mask),
        ]))?;
        assert_eq!(filter.evaluate("red apple")?.action, Action::Allow);
        assert_eq!(filter.evaluate("a red apple")?.action, Action::Hold);
        assert_eq!(filter.evaluate("green apple")?.action, Action::Hold);
        assert_eq!(filter.evaluate("app")?.action, Action::Mask);
        for fruit in ["meXlon", "mlon", "meXon"] {
            assert_eq!(filter.evaluate(&format!("{fruit} juice"))?.action, reject);
        }
        assert_eq!(filter.evaluate("xxlon juice")?.action, Action::Mask);
        assert_eq!(filter.evaluate("pear")?.action, Action::Allow);
        Ok(())
    }

    #[test]
    fn invalid_configuration_is_rejected_before_publication() {
        for matcher in [
            Matcher::Exact("   ".into()),
            Matcher::Pattern("\u{200b}".into()),
            Matcher::Pattern("x".repeat(MAX_RULE_BYTES + 1)),
            Matcher::Fuzzy {
                text: "abcd".into(),
                distance: 2,
            },
            Matcher::Fuzzy {
                text: "abcdefgh".into(),
                distance: 3,
            },
        ] {
            assert!(matches!(
                CompiledFilter::compile(&profile(vec![rule(matcher, Action::Hold)])),
                Err(FilterError::InvalidRule)
            ));
        }
        let mut set = profile(Vec::new());
        set.revision = 0;
        assert!(matches!(
            CompiledFilter::compile(&set),
            Err(FilterError::InvalidSet)
        ));
    }

    #[test]
    fn raw_expansion_overlap_and_fuzzy_limits_never_return_partial_success()
    -> Result<(), FilterError> {
        let filter = CompiledFilter::compile(&profile(Vec::new()))?;
        for input in ["x".repeat(MAX_BYTES + 1), "\u{fdfa}".repeat(300)] {
            assert!(matches!(filter.evaluate(&input), Err(FilterError::TooLong)));
        }
        let overlap = CompiledFilter::compile(&profile(
            (1..=4)
                .map(|n| rule(Matcher::Pattern("a".repeat(n)), Action::Allow))
                .collect(),
        ))?;
        let fuzzy = CompiledFilter::compile(&profile(vec![
            rule(
                Matcher::Fuzzy {
                    text: "b".repeat(MAX_FUZZY_LENGTH),
                    distance: 2
                },
                Action::Hold
            );
            MAX_FUZZY_RULES
        ]))?;
        for filter in [overlap, fuzzy] {
            let input = "a".repeat(MAX_BYTES);
            let error = filter.evaluate(&input).err();
            assert_eq!(error, Some(FilterError::WorkLimit));
            assert!(!format!("{error:?}").contains(&input));
        }
        Ok(())
    }
}
