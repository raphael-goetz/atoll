//! Orthographic pictures of published geometry. The first pass collects the
//! occupied extent while meshing. The second pass uses the same detail blobs
//! as the viewer, with a resumable depth and color buffer for each camera.
use super::*;
use crate::{picture::Cards, wire::Detail};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Extent {
    low: [f64; 3],
    high: [f64; 3],
}

impl Extent {
    pub(super) fn of(detail: &Detail) -> Option<Self> {
        let [x, z] = detail.grid.map(|v| f64::from(v) * 32.);
        let offset = [x, 0., z];
        let mut extent = Self {
            low: [f64::INFINITY; 3],
            high: [f64::NEG_INFINITY; 3],
        };
        for face in detail.passes.iter().flatten() {
            for vertex in &face.vertices {
                for (i, base) in offset.iter().enumerate() {
                    let value = base + f64::from(vertex.position[i]);
                    extent.low[i] = extent.low[i].min(value);
                    extent.high[i] = extent.high[i].max(value);
                }
            }
        }
        extent.low[0].is_finite().then_some(extent)
    }

    fn extend(&mut self, other: Self) {
        for i in 0..3 {
            self.low[i] = self.low[i].min(other.low[i]);
            self.high[i] = self.high[i].max(other.high[i]);
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Photographs {
    extent: Option<Extent>,
    next: usize,
    frame: Option<BlobId>,
    images: Option<[BlobId; 2]>,
    // Collect only vanilla materials used by a visible face. Never walk the
    // client archive to populate the atlas or copy project sprites into it.
    sprites: BTreeMap<String, String>,
    atlas: Option<BlobId>,
    #[serde(default)]
    pub(super) omitted: bool,
}

impl Photographs {
    pub(super) fn include(&mut self, tile: &Built, dimension: &str) {
        if tile.reference.tile.dimension == dimension
            && let Some(bounds) = tile.extent
        {
            self.extent.get_or_insert(bounds).extend(bounds);
        }
    }

    pub(super) fn images(&self) -> Option<[BlobId; 2]> {
        self.images
    }

    pub(super) fn atlas(&self) -> Option<BlobId> {
        self.atlas
    }

    fn collect(&mut self, detail: &Detail) {
        let mut used = vec![false; detail.materials.len()];
        for face in detail.passes.iter().flatten() {
            used[usize::from(face.material)] = true;
        }
        for (used, material) in used.into_iter().zip(&detail.materials) {
            if used && let Some(path) = &material.vanilla_path {
                let digest = material.id.to_string();
                if self.sprites.len() >= 4096 {
                    self.omitted |= !self.sprites.contains_key(&digest);
                    continue;
                }
                self.sprites.entry(digest).or_insert_with(|| path.clone());
            }
        }
    }

    // ATMA v1. A viewer can bind each ID to its own GPU rectangle. Resource
    // paths remain in the detail references, never in this payload.
    fn encode_atlas(&mut self, resources: &mut Resources) -> Result<Vec<u8>> {
        resources.start_tile();
        let mut out = b"ATMA".to_vec();
        out.extend(1u16.to_le_bytes());
        let mut count = 0u16;
        out.extend(count.to_le_bytes());
        let mut remaining = 1024 * 1024_usize;
        for (digest, path) in &self.sprites {
            let Some(sprite) = resources.vanilla_sprite(path, digest.parse()?) else {
                self.omitted = true;
                continue;
            };
            let pixels = sprite.rgba.len() / 4;
            if sprite.width > 128 || sprite.height > 128 || pixels > remaining {
                self.omitted = true;
                continue;
            }
            remaining -= pixels;
            count += 1;
            out.extend(digest.as_bytes());
            out.extend(sprite.width.to_le_bytes());
            out.extend(sprite.height.to_le_bytes());
            out.extend(&sprite.rgba);
        }
        out[6..8].copy_from_slice(&count.to_le_bytes());
        Ok(out)
    }
}

impl Plan {
    pub(super) fn picture_dimension(&self) -> Option<&str> {
        self.tasks
            .iter()
            .filter(|t| t.level == 0)
            .min_by_key(|t| t.dimension != "minecraft:overworld")
            .map(|t| t.dimension.as_str())
    }
}

impl Batch<'_> {
    pub(super) fn photograph(
        &self,
        cursor: &mut Cursor,
        pool: &mut Option<(BlobId, Resources)>,
    ) -> Result<bool> {
        if self.plan.client.is_none() || cursor.pictures.images.is_some() {
            return Ok(false);
        }
        let start = Instant::now();
        let blobs = self.store.blobs();
        let binding = digest(&(
            self.plan.client,
            self.manifest.dependencies.pack,
            self.manifest.dependencies.registry,
        ))?;
        let resources = self.resources(pool, binding)?;
        let keys = cursor.keys(blobs)?;
        let dimension = self.plan.picture_dimension();
        let progress = &mut cursor.pictures;
        // An empty world gets transparent cards, with no synthetic floor.
        let Extent { low, mut high } = progress.extent.unwrap_or(Extent {
            low: [0.; 3],
            high: [1.; 3],
        });
        for i in 0..3 {
            high[i] = high[i].max(low[i] + 0.001);
        }
        let mut cards = match progress.frame {
            Some(id) => Cards::decode(low, high, &blobs.clone().with_max_bytes(8 << 20).get(id)?)?,
            None => Cards::new(low, high),
        };
        let mut drawn = 0;
        while let Some(tile) = self.plan.tasks.get(progress.next) {
            let at = progress.next;
            progress.next += 1;
            if tile.level != 0 {
                continue;
            }
            let key = keys.get(at).ok_or(Error::Format)?;
            let built = self
                .store
                .read(|tx| tx.get(CACHE, key))?
                .ok_or(Error::Format)?
                .value;
            if &built.reference.tile != tile {
                return Err(Error::Format);
            }
            let bytes = blobs
                .clone()
                .with_max_bytes(48 << 20)
                .get(built.reference.blob)?;
            let detail = Detail::decode(&bytes)?;
            drop(bytes);
            progress.collect(&detail);
            resources.start_tile();
            if Some(tile.dimension.as_str()) == dimension {
                cards.draw(&detail, resources)?;
            }
            drawn += 1;
            if drawn >= BATCH || start.elapsed() >= Duration::from_secs(1) {
                break;
            }
        }
        if progress.next == self.plan.tasks.len() {
            let [overhead, isometric] = cards.png()?;
            progress.images = Some([blobs.put(&overhead)?, blobs.put(&isometric)?]);
            progress.atlas = Some(blobs.put(&progress.encode_atlas(resources)?)?);
            progress.sprites.clear();
            progress.frame = None;
        } else {
            progress.frame = Some(blobs.put(&cards.encode())?);
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Face, Material, TERRAIN, Vertex};

    #[test]
    fn picture_atlas_keeps_the_first_sprites_when_a_later_tile_overflows() {
        let mut pictures = Photographs::default();
        let mut tile = Detail::default();
        let vertex = Vertex {
            position: [0.; 3],
            uv: [0.; 2],
            tint: [255; 3],
            light: 240,
        };
        tile.passes[0].push(Face {
            material: 0,
            placement: TERRAIN,
            vertices: [vertex; 4],
        });
        for id in 0..4097_u32 {
            tile.materials = vec![Material {
                id: BlobId::digest(&id.to_le_bytes()),
                rect: [0; 4],
                vanilla_path: Some(format!("assets/minecraft/textures/block/test{id}.png")),
                average: [128; 4],
            }];
            pictures.collect(&tile);
        }
        assert!(pictures.omitted);
        assert_eq!(pictures.sprites.len(), 4096);
        assert!(
            pictures
                .sprites
                .contains_key(&BlobId::digest(&0u32.to_le_bytes()).to_string())
        );
    }
}
