//! What one player sees of one kind of entry. A list has a title, one row per
//! entry and the word that a click sends. Pages describe work of the staff
//! with operations, rights and forms, none of which a player has.

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::name;

/// Most entries that one opening of a list asks for: first those that the
/// player has taken up, then the others in the order of their keys. Every
/// entry costs one call of the function.
pub const LIST_ENTRIES: usize = 256;
/// Longest title, in characters. A window cuts more than this.
pub const TITLE_CHARS: usize = 48;
/// Longest message for a player without rows, in characters.
pub const NOTE_CHARS: usize = 120;

/// Rows for the player who opens the list. The host calls the function once
/// for each entry and draws the results in an ordinary menu.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Positive contract revision.
    #[schemars(range(min = 1))]
    pub version: u32,
    /// Type of the entries. Each of them can have one row.
    pub entry: String,
    /// Service function that describes one entry for one player.
    pub uses: String,
    /// Message above the rows.
    pub title: String,
    /// Ways to draw a row, in the order in which the rows appear.
    pub looks: Vec<Look>,
    /// Message for a player without any row.
    pub empty: String,
    /// Message when the rows cannot be read at the moment.
    pub failed: String,
}

/// One way to draw a row. The function chooses it by its ID.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Look {
    /// Permanent within the list, such as active.
    pub id: String,
    /// Item of Minecraft that stands for the row.
    pub picture: String,
    /// Messages below the name. {done} stands for that output of the function.
    #[serde(default)]
    pub lines: Vec<String>,
    /// Declared word that a click sends with the entry of the row.
    #[serde(default)]
    pub click: Option<String>,
}

/// Structural JSON Schema. Names and messages need a second check.
pub fn schema() -> schemars::Schema {
    schemars::schema_for!(List)
}

/// Text without control characters and without codes for colours and fonts.
pub(crate) fn plain(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() || c == '\u{a7}')
}

/// Names between braces, or nothing for a brace that opens no name.
pub fn placeholders(text: &str) -> Option<BTreeSet<&str>> {
    let mut names = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find(['{', '}']) {
        let (field, tail) = rest[at..].strip_prefix('{')?.split_once('}')?;
        if !name(field) {
            return None;
        }
        names.insert(field);
        rest = tail;
    }
    Some(names)
}

/// Whether a value names an item of Minecraft, such as minecraft:compass.
pub fn item(id: &str) -> bool {
    id.len() <= 96
        && id
            .strip_prefix("minecraft:")
            .is_some_and(|id| !id.is_empty() && id.split('/').all(name))
}

#[cfg(unix)]
impl List {
    /// Every message with the places where numbers may stand in it.
    pub(crate) fn messages(&self) -> impl Iterator<Item = (&str, bool)> {
        [&self.title, &self.empty, &self.failed]
            .into_iter()
            .map(|id| (id.as_str(), false))
            .chain(
                self.looks
                    .iter()
                    .flat_map(|look| &look.lines)
                    .map(|id| (id.as_str(), true)),
            )
    }

    /// Report what this file alone gets wrong, by its field or ID.
    pub(crate) fn validate(&self, issue: &mut impl FnMut(&str, &str)) {
        if self.version == 0 {
            issue("version", "Give the list a positive version");
        }
        if self.looks.is_empty() || self.looks.len() > 16 {
            issue("looks", "Describe 1 to 16 looks for the rows");
        }
        let mut ids = BTreeSet::new();
        for look in &self.looks {
            if !name(&look.id) || !ids.insert(&look.id) {
                issue(&look.id, "Give each look its own short ID, such as active");
            }
            if !item(&look.picture) {
                issue(
                    &look.picture,
                    "Name an item of Minecraft for the picture, such as minecraft:compass",
                );
            }
            if look.lines.len() > 8 {
                issue(&look.id, "Use at most eight lines below the name");
            }
        }
        for (id, _) in self.messages() {
            if !crate::qualified(id) {
                issue(id, "Name a message from the texts of this part");
            }
        }
    }
}
