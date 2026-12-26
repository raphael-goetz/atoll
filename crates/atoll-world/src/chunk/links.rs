//! Typed player references in entity NBT. Remove only modeled fields. The
//! entity's own UUID, custom data, inventories and other owners stay verbatim.

use serde::Serialize;
use std::{ops::Range, str};

use super::{Compound, Result, Tag, invalid, nbt};
use crate::player_files::Selector;

#[derive(Default, Serialize)]
pub(crate) struct Links {
    owned: usize,
    trusted: usize,
    interactions: usize,
    other: usize,
}

impl Links {
    pub(crate) fn any(&self) -> bool {
        self.owned + self.trusted + self.interactions + self.other != 0
    }

    /// The parser bounds tag count and nesting, including passengers.
    /// A successful match either returns the edited bytes or an empty vector
    /// when the caller only needs to count references.
    pub(crate) fn project(
        &mut self,
        data: &[u8],
        position: [i32; 2],
        who: Selector,
        rewrite: bool,
    ) -> Result<Option<Vec<u8>>> {
        let doc = nbt::document(data, data.starts_with(&[10, 0, 0]))?;
        super::check_version(doc.int("DataVersion")?.ok_or_else(malformed)?)?;
        super::entity_position(&doc, position)?;
        let mut edits = Vec::new();
        for entity in doc.list("Entities", 10)? {
            self.entity(entity.compound("Entities")?, who, &mut edits)?;
        }
        if edits.is_empty() {
            return Ok(None);
        }
        if !rewrite {
            return Ok(Some(Vec::new()));
        }
        edits.sort_unstable_by_key(|edit| edit.range.start);
        let mut result = Vec::with_capacity(data.len());
        let mut end = 0;
        for edit in edits {
            result.extend_from_slice(data.get(end..edit.range.start).ok_or_else(malformed)?);
            if let Some(len) = edit.list_len {
                result.extend_from_slice(&len.to_be_bytes());
            }
            end = edit.range.end;
        }
        result.extend_from_slice(data.get(end..).ok_or_else(malformed)?);
        Ok(Some(result))
    }

    fn entity(
        &mut self,
        entity: &Compound<'_>,
        who: Selector,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        for name in [
            "Owner",
            "owner",
            "OwnerUUID",
            "Thrower",
            "Target",
            "last_hurt_by_player",
            "last_hurt_by_mob",
            "LoveCause",
            "ConversionPlayer",
            "angry_at",
            "AngryAt",
        ] {
            if entity.get(name).is_some_and(|tag| matches(who, tag)) {
                remove(entity, name, edits)?;
                if matches!(name, "Owner" | "owner" | "OwnerUUID") {
                    self.owned += 1;
                } else {
                    self.other += 1;
                }
            }
        }
        for (name, key) in [
            ("attack", "player"),
            ("interaction", "player"),
            ("leash", "UUID"),
            ("Leash", "UUID"),
        ] {
            if let Some(Tag::Compound(link)) = entity.get(name)
                && link.get(key).is_some_and(|tag| matches(who, tag))
            {
                remove(entity, name, edits)?;
                self.interactions += 1;
            }
        }
        self.trusted += remove_from_list(entity, "Trusted", who, edits)?;
        self.other += remove_from_list(entity, "Gossips", who, edits)?;
        if let Some(Tag::Compound(anger)) = entity.get("anger") {
            self.other += remove_from_list(anger, "suspects", who, edits)?;
        }
        if let Some(Tag::Compound(brain)) = entity.get("Brain")
            && let Some(Tag::Compound(memories)) = brain.get("memories")
        {
            for name in ["minecraft:liked_player", "minecraft:angry_at"] {
                if let Some(Tag::Compound(entry)) = memories.get(name)
                    && entry.get("value").is_some_and(|tag| matches(who, tag))
                {
                    remove(memories, name, edits)?;
                    self.other += 1;
                }
            }
        }
        if let Some(Tag::Compound(listener)) = entity.get("listener") {
            self.event(listener, who, edits)?;
            if let Some(Tag::Compound(candidate)) = listener.get("selector") {
                self.event(candidate, who, edits)?;
            }
        }
        for passenger in entity.list("Passengers", 10)? {
            self.entity(passenger.compound("Passengers")?, who, edits)?;
        }
        Ok(())
    }

    fn event(
        &mut self,
        listener: &Compound<'_>,
        who: Selector,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        if let Some(Tag::Compound(event)) = listener.get("event") {
            for name in ["source", "projectile_owner"] {
                if event.get(name).is_some_and(|tag| matches(who, tag)) {
                    remove(event, name, edits)?;
                    self.other += 1;
                }
            }
        }
        Ok(())
    }
}

fn matches(who: Selector, tag: &Tag<'_>) -> bool {
    match tag {
        Tag::Ints(bytes) => <[u8; 16]>::try_from(*bytes)
            .is_ok_and(|bytes| who.matches(&format!("{:032x}", u128::from_be_bytes(bytes)))),
        Tag::Text(bytes) => str::from_utf8(bytes).is_ok_and(|text| who.matches(text)),
        _ => false,
    }
}

fn malformed() -> super::ChunkError {
    invalid("Entities", "unexpected entity field boundaries")
}

struct Edit {
    range: Range<usize>,
    list_len: Option<i32>,
}

fn remove(parent: &Compound<'_>, name: &str, edits: &mut Vec<Edit>) -> Result<()> {
    let field = parent.fields.get(name.as_bytes()).ok_or_else(malformed)?;
    // The span starts after the tag type and its length-prefixed key.
    let start = field
        .span
        .start
        .checked_sub(name.len() + 3)
        .ok_or_else(malformed)?;
    edits.push(Edit {
        range: start..field.span.end,
        list_len: None,
    });
    Ok(())
}

fn remove_from_list(
    parent: &Compound<'_>,
    name: &str,
    who: Selector,
    edits: &mut Vec<Edit>,
) -> Result<usize> {
    let Some(field) = parent.fields.get(name.as_bytes()) else {
        return Ok(0);
    };
    let Tag::List(_, entries) = &field.value else {
        return Ok(0);
    };
    let count = field.span.start + 1;
    let mut at = count + 4;
    let mut removed = 0;
    for entry in entries {
        let (end, selected) = match (name, entry) {
            ("Trusted", Tag::Ints(bytes)) => (at + 4 + bytes.len(), matches(who, entry)),
            ("suspects" | "Gossips", Tag::Compound(pair)) => {
                let key = if name == "Gossips" { "Target" } else { "uuid" };
                (
                    pair.span.end,
                    pair.get(key).is_some_and(|tag| matches(who, tag)),
                )
            }
            // An unrecognized element type belongs to a different schema.
            _ => return Ok(0),
        };
        if selected {
            edits.push(Edit {
                range: at..end,
                list_len: None,
            });
            removed += 1;
        }
        at = end;
    }
    if at != field.span.end {
        return Err(malformed());
    }
    if removed > 0 {
        edits.push(Edit {
            range: count..count + 4,
            list_len: Some(i32::try_from(entries.len() - removed).map_err(|_| malformed())?),
        });
    }
    Ok(removed)
}
