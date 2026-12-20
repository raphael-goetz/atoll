//! Versioned chat policy shared by staff tools and enforcement.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An immutable revision of a named profile. The first matching rule wins.
/// No match permits the original message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilterSet {
    /// Canonical profile name.
    pub name: String,
    /// Positive revision within this profile.
    pub revision: u64,
    /// Ordered rules, including any explicit exceptions.
    pub rules: Vec<Rule>,
}

/// One condition and its decision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Applied to the same folded form as the configured text.
    pub matcher: Matcher,
    /// Final decision on a match.
    pub action: Action,
}

/// Matching operates on Unicode scalars after normalization and folding.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Matcher {
    /// Whole-message equality.
    Exact(String),
    /// Literal substring, including across punctuation and whitespace.
    Pattern(String),
    /// Substring within a bounded Levenshtein distance.
    Fuzzy {
        /// Three to 32 folded scalars, longer than twice the distance.
        text: String,
        /// One or two insertions, deletions or substitutions.
        distance: u8,
    },
}

/// Staff-configured disposition of a matched message.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Permit unchanged text.
    Allow,
    /// Replace the entire body. Folded offsets cannot safely index the original.
    Mask,
    /// Withhold pending staff review.
    Hold,
    /// Refuse delivery with a fixed, player-facing explanation.
    Reject {
        /// Reviewed literal, never a substitution of chat text.
        reason: String,
    },
}
