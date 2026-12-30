//! Light for private previews and lobby copies. Preserve the exact bytes of
//! every authored field, including block entities and unrecognized tags.

use super::{BTreeMap, ChunkData, Compound, Result, Tag, height, invalid, nbt};
use crate::{
    blocks::{self, Light},
    platform::{
        daylight::{self, BOTTOM, ChunkLight, TOP},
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
    /// Reconstruct missing light in the decoded view only. Include a one-chunk
    /// border around the preview area so lamps and skylight cross its edges.
    /// Each saved channel is authoritative, including its omitted dark sections.
    /// This accepts at most four by four contiguous overworld chunk positions.
    pub fn fill_missing_overworld_light(chunks: &mut [&mut Self]) -> Result<()> {
        if chunks.len() > 16 {
            return Err(invalid("chunks", "too many chunks for preview lighting"));
        }
        let Some(west) = chunks.iter().map(|c| c.position[0]).min() else {
            return Ok(());
        };
        let Some(north) = chunks.iter().map(|c| c.position[1]).min() else {
            return Ok(());
        };
        let local = |c: &ChunkData| {
            [
                c.position[0].abs_diff(west) as i32,
                c.position[1].abs_diff(north) as i32,
            ]
        };
        let sky_missing = |c: &Self| c.sections.values().all(|s| s.sky_light.is_none());
        let block_missing = |c: &Self| c.sections.values().all(|s| s.block_light.is_none());
        let needs_bake = chunks.iter().any(|c| {
            if sky_missing(c) && c.has_blocks() {
                return true;
            }
            // Sparse saves normally omit block light wherever it is zero.
            // Only a missing light source warrants rebuilding that channel.
            block_missing(c)
                && c.sections
                    .values()
                    .filter_map(|s| s.blocks.as_ref())
                    .any(|p| {
                        p.entries.iter().any(|state| {
                            blocks::block(&state.name).is_some_and(|block| {
                                block
                                    .light(|key| state.properties.get(key).map(String::as_str))
                                    .luminance
                                    != 0
                            })
                        })
                    })
        });
        if !needs_bake {
            return Ok(());
        }
        let mut kinds = vec![Light::default()];
        let mut grid = BTreeMap::new();
        for data in chunks.iter() {
            let pos = local(data);
            if pos.iter().any(|v| !(0..4).contains(v)) {
                return Err(invalid(
                    "chunks",
                    "preview lighting spans more than four chunks",
                ));
            }
            grid.insert(pos, data.project_light(&mut kinds, true)?);
        }
        let mut lights = daylight::bake(&grid, |&id| kinds[usize::from(id)]);
        for chunk in chunks {
            let Some(light) = lights.remove(&local(chunk)) else {
                continue;
            };
            let blank = || super::Section {
                blocks: None,
                biomes: None,
                noise_biomes: None,
                sky_light: None,
                block_light: None,
            };
            if sky_missing(chunk) {
                for (y, bytes) in light.sky {
                    chunk.sections.entry(y).or_insert_with(blank).sky_light = Some(bytes.to_vec());
                }
            }
            if block_missing(chunk) {
                for (y, bytes) in light.block {
                    chunk.sections.entry(y).or_insert_with(blank).block_light =
                        Some(bytes.to_vec());
                }
            }
        }
        Ok(())
    }

    /// Resolve properties once per palette entry. A transparent, non-emitting
    /// section can be absent from the lighting grid even if it contains glass.
    pub(crate) fn light_sections(
        &self,
        kinds: &mut Vec<Light>,
    ) -> Result<BTreeMap<i32, Box<[u16; 4096]>>> {
        self.project_light(kinds, false)
    }

    fn project_light(
        &self,
        kinds: &mut Vec<Light>,
        preview: bool,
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
                let light = match blocks::block(&state.name) {
                    Some(block) => block.light(|key| state.properties.get(key).map(String::as_str)),
                    // Modded blocks can appear next to ordinary terrain in a
                    // preview. Do not let light leak through unknown solids.
                    None if preview => Light {
                        opacity: 15,
                        ..Light::default()
                    },
                    None => return Err(invalid("block_states", "unknown lobby block")),
                };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{BlockState, ChunkError, ChunkKind, Palette, Section};

    fn column(x: i32, lamp: bool) -> ChunkData {
        let mut indices = vec![0; 4096];
        if lamp {
            indices[15] = 1;
        }
        let blocks = Palette {
            entries: ["minecraft:air", "minecraft:torch"]
                .map(|name| BlockState {
                    name: name.into(),
                    properties: BTreeMap::new(),
                })
                .to_vec(),
            side: 16,
            indices,
        };
        let section = Section {
            blocks: Some(blocks),
            biomes: None,
            noise_biomes: None,
            sky_light: Some(vec![0x44; 2048]),
            block_light: None,
        };
        ChunkData {
            nbt: Vec::new(),
            data_version: crate::DATA_VERSION,
            kind: ChunkKind::Terrain,
            position: [x, 0],
            status: None,
            sections: BTreeMap::from([(BOTTOM, section)]),
            records: Vec::new(),
        }
    }

    #[test]
    fn preview_recovers_a_torch_across_a_seam_and_preserves_saved_sky() -> Result<()> {
        let mut west = column(-1, true);
        let mut east = column(0, false);
        ChunkData::fill_missing_overworld_light(&mut [&mut west, &mut east])?;
        assert_eq!(
            west.sections[&BOTTOM].sky_light.as_deref(),
            Some([0x44; 2048].as_slice())
        );
        let light = east.sections[&BOTTOM]
            .block_light
            .as_deref()
            .ok_or(ChunkError::Absent)?;
        assert_eq!(light[0], 0xcd);
        assert!(west.nbt.is_empty() && east.nbt.is_empty());
        Ok(())
    }

    #[test]
    fn preview_rebuilds_an_unlit_roof_without_touching_saved_block_light() -> Result<()> {
        let mut roof = column(0, true);
        let mut layer = roof.sections.remove(&BOTTOM).ok_or(ChunkError::Absent)?;
        layer.sky_light = None;
        layer.block_light = Some(vec![0x88; 2048]);
        let blocks = layer.blocks.as_mut().ok_or(ChunkError::Absent)?;
        blocks.entries[1].name = "minecraft:stone".into();
        blocks.indices.fill(1);
        roof.sections.insert(BOTTOM + 1, layer);
        ChunkData::fill_missing_overworld_light(&mut [&mut roof])?;
        let sky = roof.sections[&BOTTOM]
            .sky_light
            .as_deref()
            .ok_or(ChunkError::Absent)?;
        // The middle of the space below the roof receives less indirect daylight.
        assert!((sky[8 * 8 + 4] & 15) < (sky[8 * 8] & 15));
        assert_eq!(
            roof.sections[&(BOTTOM + 1)].block_light.as_deref(),
            Some([0x88; 2048].as_slice())
        );
        Ok(())
    }

    #[test]
    fn preview_declines_a_sparse_grid_before_allocating_the_light_volume() {
        let mut west = column(i32::MIN, true);
        let mut east = column(i32::MAX, false);
        assert!(ChunkData::fill_missing_overworld_light(&mut [&mut west, &mut east]).is_err());
    }
}
