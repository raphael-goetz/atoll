use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use atoll_content::{ContentSet, Definition, Glyph, Key};
use atoll_store::BlobId;

use super::{
    super::{Diagnostic, DiagnosticCode, escape},
    BedrockAllocations, BedrockEntry, BedrockIndex, Picture,
};

// Keep custom items clear of the base game's positive item IDs.
const NUMBERS: std::ops::RangeInclusive<u32> = 10_000..=32_767;
// E0 and E1 contain built-in controller and interface pictures.
const PICTURES: std::ops::RangeInclusive<char> = '\u{e200}'..='\u{f8ff}';

fn conflict() -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::AllocationConflict,
        "/bedrock/allocations",
        "Two Bedrock resources share a number or a number is outside the reserved range.",
    )
}

// Keep simple atoll names readable. Qualify other namespaces, and disambiguate
// lossy normalization with a digest of the whole original key.
fn identifier(key: &Key) -> String {
    let path = key.path();
    if key.namespace() == "atoll"
        && path.len() <= 64
        && !path.starts_with("k_")
        && !path.starts_with("pic_")
        && path
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return key.to_string();
    }
    let stem: String = key
        .as_str()
        .chars()
        .take(36)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let hash = BlobId::digest(key.as_str().as_bytes()).to_string();
    format!("atoll:k_{stem}_{}", &hash[..20])
}

pub(super) fn allocate(
    content: &ContentSet,
    retained: &mut BedrockAllocations,
) -> Result<BedrockIndex, Diagnostic> {
    let mut numbers = BTreeSet::new();
    for &number in retained.numbers.values() {
        if !NUMBERS.contains(&number) || !numbers.insert(number) {
            return Err(conflict());
        }
    }
    let mut characters = BTreeSet::new();
    for &ch in retained.glyphs.values().flat_map(|map| map.values()) {
        if !PICTURES.contains(&ch) || !characters.insert(ch) {
            return Err(conflict());
        }
    }
    let mut free_numbers = NUMBERS.filter(|n| !numbers.contains(n));
    let mut free_pictures = PICTURES.filter(|ch| !characters.contains(ch));
    let mut index = BedrockIndex::default();
    let mut names = BTreeSet::new();
    let entries: BTreeMap<_, _> = content
        .entries
        .iter()
        .enumerate()
        .map(|(i, entry)| (entry.id, (i, entry)))
        .collect();
    for (id, (i, entry)) in entries {
        let number = match retained.numbers.entry(id) {
            Entry::Occupied(slot) => *slot.get(),
            Entry::Vacant(slot) => *slot.insert(free_numbers.next().ok_or_else(|| {
                Diagnostic::error(
                    DiagnosticCode::LimitExceeded,
                    format!("/entries/{i}"),
                    "All 22,768 Bedrock resource numbers are reserved.",
                )
            })?),
        };
        let name = identifier(&entry.key);
        if !names.insert(name.clone()) {
            return Err(conflict());
        }
        index.entries.insert(
            id,
            BedrockEntry {
                key: entry.key.clone(),
                name,
                kind: entry.definition.kind(),
                number,
            },
        );
        let Definition::Font(font) = &entry.definition else {
            continue;
        };
        for (local, glyph) in &font.glyphs {
            if !matches!(glyph, Glyph::Bitmap { .. }) {
                continue;
            }
            let slots = retained.glyphs.entry(id).or_default();
            let character = match slots.entry(local.clone()) {
                Entry::Occupied(slot) => *slot.get(),
                Entry::Vacant(slot) => *slot.insert(free_pictures.next().ok_or_else(|| {
                    Diagnostic::error(DiagnosticCode::GlyphExhausted,
                        format!("/entries/{i}/definition/data/glyphs/{}", escape(local)),
                        "All 5,888 Bedrock picture slots are reserved, including pictures from earlier releases.")
                })?),
            };
            index.pictures.entry(id).or_default().insert(
                local.clone(),
                Picture {
                    name: format!("atoll:pic_{number}_{:x}", u32::from(character)),
                    character,
                },
            );
        }
    }
    Ok(index)
}

impl BedrockAllocations {
    /// Plan a validated snapshot without changing the last good reservations.
    /// The returned index has names and pictures, before lowering definitions.
    pub fn plan(&self, content: &ContentSet) -> Result<(Self, BedrockIndex), Diagnostic> {
        let mut next = self.clone();
        let index = allocate(content, &mut next)?;
        Ok((next, index))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use atoll_content::ContentId;
    use serde_json::json;

    fn id(n: usize) -> ContentId {
        format!("cnt_{n:026}").parse().unwrap()
    }

    fn set(n: usize, key: &str) -> ContentSet {
        serde_json::from_value(json!({"entries":[{
            "id":id(n), "schema_version":1, "key":key, "definition":{"kind":"font","data":{
                "glyphs":{"image":{"kind":"bitmap","source":{"path":"demo:image.png",
                "hash":"0".repeat(64)},"height":8,"advance":8,"ascent":7}}
            }}
        }]}))
        .unwrap()
    }

    #[test]
    fn retirement_rename_and_earlier_new_ids_preserve_global_slots() {
        let (table, first) = BedrockAllocations::default()
            .plan(&set(3, "atoll:bell"))
            .unwrap();
        assert_eq!(first.entries[&id(3)].name, "atoll:bell");
        let (table, retired) = table.plan(&set(1, "demo:bell")).unwrap();
        assert!(!retired.entries.contains_key(&id(3)));
        assert_ne!(retired.entries[&id(1)].number, first.entries[&id(3)].number);
        assert_ne!(
            retired.pictures[&id(1)]["image"].character,
            first.pictures[&id(3)]["image"].character
        );
        let (_, back) = table
            .plan(&set(3, &format!("demo:bell/{}", "a".repeat(200))))
            .unwrap();
        assert_eq!(back.entries[&id(3)].number, first.entries[&id(3)].number);
        assert_eq!(back.pictures, first.pictures);
        assert!(back.entries[&id(3)].name.len() <= 80);
    }

    #[test]
    fn reserved_pages_cannot_wrap_or_alias() {
        let mut table = BedrockAllocations::default();
        table
            .glyphs
            .insert(id(1), PICTURES.map(|ch| (ch.to_string(), ch)).collect());
        let next = set(2, "demo:next");
        let err = table.plan(&next).unwrap_err();
        assert_eq!(err.code, DiagnosticCode::GlyphExhausted);
        assert!(err.message.contains("5,888"));
        assert!(table.numbers.is_empty());
        table
            .glyphs
            .entry(id(2))
            .or_default()
            .insert("image".into(), '\u{e200}');
        assert_eq!(
            table.plan(&next).unwrap_err().code,
            DiagnosticCode::AllocationConflict
        );
    }
}
