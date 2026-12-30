//! Negotiated definitions shared by the edge waiting room and managed worlds.
//! Only the authenticated private connection can supply this document.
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
    entities: BTreeMap<String, Actor>,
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
#[derive(Deserialize)]
struct Actor {
    identifier: String,
    runtime_id: u32,
}

/// Parsed once per network index. No ZIP or player data is retained.
#[derive(Default)]
pub struct Registry {
    items: BTreeMap<String, ItemData>,
    blocks: BTreeMap<String, BlockProperty>,
    actors: Option<Vec<u8>>,
}

impl Registry {
    /// Build the same initial tables for limbo and a real world.
    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let index: Index = serde_json::from_slice(data).map_err(|_| invalid())?;
        let mut result = Self::default();
        for (id, components) in index.items {
            let entry = index.entries.get(&id).ok_or_else(invalid)?;
            let number = i16::try_from(entry.number).map_err(|_| invalid())?;
            let component_data =
                nbt(&json!({"name":entry.name,"id":entry.number,"components":components}))?;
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
        for (id, block) in index.blocks {
            let entry = index.entries.get(&id).ok_or_else(invalid)?;
            let properties: Vec<_> = block
                .properties
                .into_iter()
                .map(|(name, values)| json!({"name":name,"enum":values}))
                .collect();
            let definition = json!({
                "components":block.components,"permutations":block.permutations,"properties":properties,
                "menu_category":{"category":"none","group":""},
                "molangVersion": 10, "vanilla_block_data":{"block_id":entry.number}
            });
            result.blocks.insert(
                id,
                BlockProperty::new(entry.name.clone(), compound(&definition)?),
            );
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
    /// Resolve an authoritative content identity, never an item supplied by a client.
    pub fn item(&self, id: &str) -> Option<i16> {
        self.items.get(id).map(|i| i.item_id)
    }
    /// Resolve a logical block to its registered identifier.
    pub fn block(&self, id: &str) -> Option<&str> {
        self.blocks.get(id).map(|b| b.name.as_str())
    }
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
    fn both_index_and_archive_affect_compatibility() -> io::Result<()> {
        let a = TABLES.with_resources(Some(Pin::new(b"first", [1; 32])?));
        assert!(a != TABLES);
        assert!(a != TABLES.with_resources(Some(Pin::new(b"second", [1; 32])?)));
        assert!(a != TABLES.with_resources(Some(Pin::new(b"first", [2; 32])?)));
        assert!(TABLES == TABLES.with_resources(None));
        Ok(())
    }
}
