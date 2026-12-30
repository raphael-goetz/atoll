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
            progress.frame = None;
        } else {
            progress.frame = Some(blobs.put(&cards.encode())?);
        }
        Ok(true)
    }
}
