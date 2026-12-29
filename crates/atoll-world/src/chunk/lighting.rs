//! Prepare the light of a private lobby copy. Preserve the exact bytes of
//! every authored field, including block entities and unrecognized tags.

use super::{BTreeMap, ChunkData, Compound, Result, Tag, height, invalid, nbt};
use crate::{
    blocks::{self, Light},
    platform::{
        daylight::{BOTTOM, ChunkLight, TOP},
        int, light_arrays, named,
    },
};

/// Copy complete named tags in their original order, without the end marker.
fn keep(out: &mut Vec<u8>, bytes: &[u8], compound: &Compound<'_>, omit: &[&[u8]]) {
    let mut fields = compound.fields.iter().collect::<Vec<_>>();
    fields.sort_unstable_by_key(|(_, field)| field.span.start);
    for (name, field) in fields {
        if !omit.contains(name) {
            out.extend(&bytes[field.span.start - name.len() - 3..field.span.end]);
        }
    }
}

impl ChunkData {
    /// Resolve properties once per palette entry. A transparent, non-emitting
    /// section can be absent from the lighting grid even if it contains glass.
    pub(crate) fn light_sections(
        &self,
        kinds: &mut Vec<Light>,
    ) -> Result<BTreeMap<i32, Box<[u16; 4096]>>> {
        let mut sections = BTreeMap::new();
        for (&y, section) in &self.sections {
            let Some(palette) = &section.blocks else {
                continue;
            };
            if !(BOTTOM..=TOP).contains(&y) {
                return Err(invalid("sections", "terrain extends outside the overworld"));
            }
            let mut ids = Vec::with_capacity(palette.entries.len());
            for state in &palette.entries {
                let block = blocks::block(&state.name)
                    .ok_or_else(|| invalid("block_states", "unknown lobby block"))?;
                let light = block.light(|key| state.properties.get(key).map(String::as_str));
                let id = kinds.iter().position(|l| *l == light).unwrap_or_else(|| {
                    kinds.push(light);
                    kinds.len() - 1
                });
                ids.push(
                    u16::try_from(id).map_err(|_| invalid("block_states", "too many states"))?,
                );
            }
            if ids.iter().any(|id| *id != 0) {
                let mut cells = Box::new([ids[0]; 4096]);
                for (cell, &sample) in cells.iter_mut().zip(&palette.indices) {
                    *cell = ids[usize::from(sample)];
                }
                sections.insert(y, cells);
            }
        }
        Ok(sections)
    }

    fn same_light(&self, light: &ChunkLight) -> bool {
        // The reader discards padding below the overworld before it fills
        // the open sky above the last stored array.
        let saved_top = self
            .sections
            .range(BOTTOM..=TOP)
            .rev()
            .find_map(|(&y, section)| section.sky_light.is_some().then_some(y));
        let baked_top = light.sky.keys().next_back().copied();
        fn layer(bytes: Option<&[u8]>, open: bool) -> &[u8] {
            bytes.unwrap_or(if open { &[0xff; 2048] } else { &[0; 2048] })
        }
        (BOTTOM..=TOP).all(|y| {
            let saved = self.sections.get(&y);
            layer(saved.and_then(|s| s.block_light.as_deref()), false)
                == layer(light.block.get(&y).map(|a| a.as_slice()), false)
                && layer(
                    saved.and_then(|s| s.sky_light.as_deref()),
                    saved_top.is_some_and(|top| y > top),
                ) == layer(
                    light.sky.get(&y).map(|a| a.as_slice()),
                    baked_top.is_some_and(|top| y > top),
                )
        })
    }

    /// Return no replacement for a complete column with the same effective
    /// light, even when its writer chose a different sparse encoding.
    pub(crate) fn relit(&self, light: &ChunkLight) -> Result<Option<Vec<u8>>> {
        let root = nbt::chunk(&self.nbt, true)?;
        if root.int("DataVersion")? != Some(crate::DATA_VERSION)
            || root.int("xPos")? != Some(self.position[0])
            || root.int("zPos")? != Some(self.position[1])
        {
            return Err(invalid(
                "chunk",
                "lobby terrain needs a current version and coordinates",
            ));
        }
        let lit = root
            .fields
            .get(b"isLightOn".as_slice())
            .is_some_and(|f| f.span.len() == 1 && matches!(f.value, Tag::Integral(1)));
        if lit
            && root.int("yPos")? == Some(BOTTOM)
            && self.sections.keys().next_back() == Some(&TOP)
            && self.same_light(light)
        {
            return Ok(None);
        }

        let mut sections = BTreeMap::new();
        for (i, section) in root.list("sections", 10)?.iter().enumerate() {
            let section = section.compound("sections")?;
            let y = height(section, i)?;
            if (BOTTOM..=TOP).contains(&y) {
                sections.insert(y, Some(section));
            } else if section
                .fields
                .keys()
                .any(|name| !matches!(*name, b"Y" | b"SkyLight" | b"BlockLight"))
            {
                return Err(invalid("sections", "lobby has data outside the overworld"));
            }
        }
        sections.entry(TOP).or_insert(None);
        for &y in light.block.keys().chain(light.sky.keys()) {
            sections.entry(y).or_insert(None);
        }
        let mut out = self.nbt[..root.span.start].to_vec();
        keep(
            &mut out,
            &self.nbt,
            &root,
            &[b"sections", b"isLightOn", b"yPos"],
        );
        int(&mut out, "yPos", BOTTOM);
        named(&mut out, 1, "isLightOn");
        out.push(1);
        named(&mut out, 9, "sections");
        out.push(10);
        out.extend((sections.len() as i32).to_be_bytes());
        for (y, section) in sections {
            if let Some(section) = section {
                keep(&mut out, &self.nbt, section, &[b"BlockLight", b"SkyLight"]);
            } else {
                named(&mut out, 1, "Y");
                out.push(y as u8);
            }
            light_arrays(&mut out, y, light);
            out.push(0);
        }
        out.push(0);
        Ok(Some(out))
    }
}
