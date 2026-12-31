use std::collections::BTreeMap;

use atoll_content::{ContentId, GlyphRef, Key, Kind};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Reservations to carry forward even after an entry or icon disappears.
/// Rollback uses the original index. New builds use the latest reservations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BedrockAllocations {
    /// Permanent content ID to reserved number, including retired entries.
    pub numbers: BTreeMap<ContentId, u32>,
    /// Global, never per-font, character assignments by font ID and local name.
    pub glyphs: BTreeMap<ContentId, BTreeMap<String, char>>,
}

/// Active content on one connection. Numbers are independent of Java carriers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BedrockIndex {
    /// Every active resource by permanent content ID, including rigs and fonts.
    pub entries: BTreeMap<ContentId, BedrockEntry>,
    /// Item component objects. Pair each with the matching entry's name and number.
    pub items: BTreeMap<ContentId, Value>,
    /// Block definitions for the initial palette, keyed by logical block.
    pub blocks: BTreeMap<ContentId, BlockDefinition>,
    /// Actor identifiers and clip names for rigs, creatures and furniture.
    pub entities: BTreeMap<ContentId, EntityDefinition>,
    /// Per-slider event identifiers keyed by the base name. A stock client
    /// stops by event, so two channels must never share a playback name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sound_channels: BTreeMap<String, BTreeMap<String, String>>,
    /// Bitmap characters by font ID and glyph name. Spaces have no bitmap.
    pub pictures: BTreeMap<ContentId, BTreeMap<String, Picture>>,
}

impl BedrockIndex {
    /// Look up the character for chat, a menu, or a HUD icon.
    pub fn character(&self, glyph: &GlyphRef) -> Option<char> {
        Some(self.pictures.get(&glyph.font)?.get(&glyph.glyph)?.character)
    }
}

/// A resource's stable number and current names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BedrockEntry {
    /// Authored key, before conversion to a client-safe identifier.
    pub key: Key,
    /// Kind of the source document. Sound events use the name directly.
    pub kind: Kind,
    /// Unique client identifier in the atoll namespace.
    pub name: String,
    /// Retained registration number. Item numbers fit a positive signed short.
    /// A block's palette position also depends on its state and the base game.
    pub number: u32,
}

/// Per-block data for the server to send before the first chunk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockDefinition {
    /// State names and allowed values in default-first order.
    pub properties: BTreeMap<String, Vec<String>>,
    /// Base component object for this block, including physics and rendering.
    pub components: Value,
    /// Ordered condition and component overrides for the authored variants.
    pub permutations: Vec<Value>,
}

/// One client entity type, independent of individual spawned actor IDs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityDefinition {
    /// Identifier shared with the client entity description.
    pub identifier: String,
    /// Type number for the actor identifier list.
    pub runtime_id: u32,
    /// Authored clip name to full animation identifier for playback.
    pub animations: BTreeMap<String, String>,
}

/// A picture on a shared 16 by 16 character page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// Qualified picture name, including the owning font.
    pub name: String,
    /// The stable number is the Unicode scalar value of this character.
    pub character: char,
}
