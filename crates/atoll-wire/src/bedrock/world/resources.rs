//! Negotiated definitions shared by the edge waiting room and managed worlds.
//! Only the authenticated private connection can supply this document.
use atoll_types::ContentId;
use pumpkin_nbt::{Nbt, compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    bedrock::client::{BlockProperty, ItemData},
    codec::var_int::VarInt,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io};
use tokio::io::{AsyncRead, AsyncWrite};

use super::invalid;
use crate::bedrock::link::Link;

mod block;
mod item;

const MAX_INDEX: usize = 8 << 20;
const PIECE: usize = 128 << 10;

/// An index and its matching ZIP. A change to either requires a fresh world.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pin {
    pub(crate) index: [u8; 32],
    pub(crate) archive: [u8; 32],
    size: u32,
}

impl Pin {
    /// Bind the canonical server document to the archive offered to this client.
    pub fn new(data: &[u8], archive: [u8; 32]) -> io::Result<Self> {
        if data.is_empty() || data.len() > MAX_INDEX {
            return Err(invalid());
        }
        Ok(Self {
            index: Sha256::digest(data).into(),
            archive,
            size: data.len() as u32,
        })
    }

    /// Send only if the destination requested the definitions.
    pub async fn supply<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        link: &mut Link<S>,
        data: Option<&[u8]>,
    ) -> io::Result<()> {
        if let Some(data) = data {
            match link.receive().await?.as_slice() {
                [0] => {}
                [1] => {
                    for piece in data.chunks(PIECE) {
                        link.send(piece).await?;
                    }
                }
                _ => return Err(invalid()),
            }
        }
        Ok(())
    }

    /// Read bounded frames after the authenticated header and check the whole
    /// document before allowing it to populate a shared cache.
    pub async fn fetch<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        link: &mut Link<S>,
    ) -> io::Result<Vec<u8>> {
        let size = self.size as usize;
        if size == 0 || size > MAX_INDEX {
            return Err(invalid());
        }
        link.send(&[1]).await?;
        let mut data = Vec::with_capacity(size);
        while data.len() < size {
            let frame = link.receive().await?;
            if frame.len() != (size - data.len()).min(PIECE) {
                return Err(invalid());
            }
            data.extend(frame);
        }
        if Self::new(&data, self.archive)? != *self {
            return Err(invalid());
        }
        Ok(data)
    }
}

// Read the network fields of the compiler's private index. Neither the wire
// library nor the game server needs a compiler, asset store or pack host.
#[derive(Deserialize)]
struct Index {
    entries: BTreeMap<String, Entry>,
    items: BTreeMap<String, Value>,
    blocks: BTreeMap<String, Block>,
    entities: BTreeMap<ContentId, Actor>,
    #[serde(default)]
    models: BTreeMap<String, String>,
    #[serde(default)]
    fonts: BTreeMap<String, BTreeMap<char, char>>,
    #[serde(default)]
    sounds: BTreeMap<String, String>,
    #[serde(default)]
    sound_channels: BTreeMap<String, BTreeMap<String, String>>,
}
#[derive(Deserialize)]
struct Entry {
    name: String,
    number: u32,
}
#[derive(Deserialize)]
struct Block {
    properties: BTreeMap<String, Vec<String>>,
    components: Value,
    permutations: Vec<Value>,
}
/// Client entity and clips registered by this connection's pack.
#[derive(Deserialize)]
pub struct Actor {
    /// Full identifier from the client entity description.
    pub identifier: String,
    runtime_id: u32,
    /// Authored name to animation resource.
    #[serde(default)]
    pub animations: BTreeMap<String, String>,
}

/// Parsed once per network index. No ZIP or player data is retained.
#[derive(Default)]
pub struct Registry {
    items: BTreeMap<String, ItemData>,
    blocks: BTreeMap<String, BlockProperty>,
    properties: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    placement: BTreeMap<String, u32>,
    actors: Option<Vec<u8>>,
    models: BTreeMap<String, String>,
    icons: BTreeMap<String, String>,
    fonts: BTreeMap<String, BTreeMap<char, char>>,
    sounds: BTreeMap<String, String>,
    sound_channels: BTreeMap<String, BTreeMap<String, String>>,
    entities: BTreeMap<ContentId, Actor>,
}

impl Registry {
    /// Build the same initial tables for limbo and a real world.
    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let index: Index = serde_json::from_slice(data).map_err(|_| invalid())?;
        let mut result = Self {
            models: index.models,
            fonts: index.fonts,
            sounds: index.sounds,
            sound_channels: index.sound_channels,
            ..Self::default()
        };
        let mut placed = BTreeMap::new();
        for (id, components) in index.items {
            if let Some(name) = components["minecraft:block_placer"]["block"].as_str() {
                placed.insert(id.clone(), name.to_owned());
            }
            let entry = index.entries.get(&id).ok_or_else(invalid)?;
            let number = i16::try_from(entry.number).map_err(|_| invalid())?;
            let component_data = item::definition(entry, &components)?;
            if let Some(icon) = components["minecraft:icon"]["textures"]["default"].as_str()
                && icon == format!("atoll_i{number}")
            {
                result
                    .icons
                    .insert(id.clone(), format!("textures/items/i{number}"));
            }
            result.items.insert(
                id,
                ItemData {
                    item_name: entry.name.clone(),
                    item_id: number,
                    is_component_based: true,
                    item_version: VarInt(1),
                    component_data,
                },
            );
        }
        let mut defaults = BTreeMap::new();
        for (id, block) in index.blocks {
            let entry = index.entries.get(&id).ok_or_else(invalid)?;
            let mut initial = BTreeMap::new();
            for (name, values) in &block.properties {
                initial.insert(name.clone(), values.first().ok_or_else(invalid)?.clone());
            }
            defaults.insert(entry.name.clone(), state_id(&entry.name, &initial));
            let definition = block::definition(entry.number, &block)?;
            result.properties.insert(id.clone(), block.properties);
            result
                .blocks
                .insert(id, BlockProperty::new(entry.name.clone(), definition));
        }
        for (item, block) in placed {
            result
                .placement
                .insert(item, *defaults.get(&block).ok_or_else(invalid)?);
        }
        if !index.entities.is_empty() {
            let actors: Vec<_> = index
                .entities
                .values()
                .map(|actor| {
                    json!({
                        "id": actor.identifier, "rid": actor.runtime_id,
                        "bid": "", "hasspawnegg": false, "summonable": false
                    })
                })
                .collect();
            let mut packet = vec![119];
            packet.extend(nbt(&json!({"idlist":actors}))?);
            result.actors = Some(packet);
            result.entities = index.entities;
        }
        Ok(result)
    }

    /// Add negotiated item types after the engine's own entries.
    pub fn items(&self, items: &mut Vec<ItemData>) {
        items.extend(self.items.values().map(|i| ItemData {
            item_name: i.item_name.clone(),
            item_id: i.item_id,
            is_component_based: true,
            item_version: VarInt(1),
            component_data: i.component_data.clone(),
        }));
    }
    /// Add block states in the same order on every destination.
    pub fn blocks(&self, blocks: &mut Vec<BlockProperty>) {
        blocks.extend(self.blocks.values().cloned());
        blocks.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    }
    /// Complete AvailableActorIdentifiers packet, if the release adds actors.
    pub fn actors(&self) -> Option<&[u8]> {
        self.actors.as_deref()
    }

    /// Resolve a released rig, furniture kind or creature by permanent ID.
    pub fn actor(&self, id: ContentId) -> Option<&Actor> {
        self.entities.get(&id)
    }
    /// Resolve an authoritative content identity, never an item supplied by a client.
    pub fn item(&self, id: &str) -> Option<i16> {
        self.items.get(id).map(|i| i.item_id)
    }
    /// Resolve a server-rendered menu selector to a registered item.
    pub fn model(&self, selector: &str) -> Option<i16> {
        self.item(self.models.get(selector)?)
    }

    /// Path of the same pack image for a form button.
    pub fn icon(&self, selector: &str) -> Option<&str> {
        self.icons
            .get(self.models.get(selector)?)
            .map(String::as_str)
    }

    /// Translate a named sound to the identifier in sound_definitions.
    pub fn sound(&self, key: &str, channel: &str) -> Option<&str> {
        let base = self.sounds.get(key)?;
        // Published packs from before channel-specific names use one event.
        Some(
            self.sound_channels
                .get(base)
                .and_then(|names| names.get(channel))
                .unwrap_or(base)
                .as_str(),
        )
    }

    /// A shifted font has the same pictures as its base. Cursor shifts and
    /// advances have no image on a stock phone client.
    pub fn pictures(&self, font: &str) -> Option<&BTreeMap<char, char>> {
        let name = font
            .strip_prefix("atoll:shift/")
            .and_then(|value| value.split_once('/'))
            .map_or(font, |(id, _)| id);
        self.fonts.get(name)
    }

    /// Default block state advertised on the stack of a placing item.
    pub fn placement(&self, id: &str) -> Option<u32> {
        self.placement.get(id).copied()
    }

    /// Reject unregistered states instead of telling a client to look up an
    /// unknown palette entry. A compiler fallback may expose only the base.
    pub fn state(&self, id: &str, values: &BTreeMap<String, String>) -> Option<u32> {
        let name = self.block(id)?;
        let properties = self.properties.get(id)?;
        if properties.is_empty() {
            return Some(state_id(name, &BTreeMap::new()));
        }
        (values.len() == properties.len()
            && values.iter().all(|(key, value)| {
                properties
                    .get(key)
                    .is_some_and(|domain| domain.contains(value))
            }))
        .then(|| state_id(name, values))
    }

    /// Resolve a logical block to its registered identifier.
    pub fn block(&self, id: &str) -> Option<&str> {
        self.blocks.get(id).map(|b| b.name.as_str())
    }
}

// Bedrock hashes little-endian *disk* NBT, not network NBT. The empty
// root name, sorted state keys and both compound terminators are significant.
fn state_id(name: &str, states: &BTreeMap<String, String>) -> u32 {
    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u16).to_le_bytes());
        out.extend(value.as_bytes());
    }
    let mut bytes = vec![10, 0, 0, 8];
    string(&mut bytes, "name");
    string(&mut bytes, name);
    bytes.push(10);
    string(&mut bytes, "states");
    for (key, value) in states {
        bytes.push(8);
        string(&mut bytes, key);
        string(&mut bytes, value);
    }
    bytes.extend([0, 0]);
    bytes.into_iter().fold(2_166_136_261_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(16_777_619)
    })
}

fn nbt(value: &Value) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    Nbt::new(String::new(), compound(value)?).write_to_writer_bedrock(&mut out)?;
    Ok(out)
}

fn compound(value: &Value) -> io::Result<NbtCompound> {
    let mut root = NbtCompound::new();
    for (name, value) in value.as_object().ok_or_else(invalid)? {
        root.put(name, tag(value)?);
    }
    Ok(root)
}

fn tag(value: &Value) -> io::Result<NbtTag> {
    Ok(match value {
        Value::Bool(v) => NbtTag::Byte(i8::from(*v)),
        Value::Number(v) => match v.as_i64() {
            Some(i) => NbtTag::Int(i.try_into().map_err(|_| invalid())?),
            None => NbtTag::Float(v.as_f64().ok_or_else(invalid)? as f32),
        },
        Value::String(v) => NbtTag::from(v.as_str()),
        Value::Array(values) => NbtTag::List(values.iter().map(tag).collect::<io::Result<_>>()?),
        Value::Object(_) => NbtTag::Compound(compound(value)?),
        Value::Null => return Err(invalid()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::link::TABLES;

    #[test]
    fn hashes_match_the_engine_and_distinguish_turns() {
        use pumpkin_data::{Block, BlockState};
        for (name, block) in [
            ("minecraft:air", &Block::AIR),
            ("minecraft:stone", &Block::STONE),
        ] {
            assert_eq!(
                state_id(name, &BTreeMap::new()),
                BlockState::to_be_network_id(block.default_state.id)
            );
        }
        let facing = |direction: &str| {
            state_id(
                "atoll:light",
                &BTreeMap::from([("atoll:facing".into(), direction.into())]),
            )
        };
        assert_eq!(facing("east"), 1_332_411_056);
        assert_eq!(facing("north"), 3_332_230_907);
    }

    #[test]
    fn both_index_and_archive_affect_compatibility() -> io::Result<()> {
        let a = TABLES.with_resources(Some(Pin::new(b"first", [1; 32])?));
        assert!(a != TABLES);
        assert!(a != TABLES.with_resources(Some(Pin::new(b"second", [1; 32])?)));
        assert!(a != TABLES.with_resources(Some(Pin::new(b"first", [2; 32])?)));
        assert!(TABLES == TABLES.with_resources(None));
        Ok(())
    }
}
