//! View-dependent tile scheduling and a shared CPU/GPU geometry budget.
//! Workers are owned by the scheduler, so changing the view immediately drops
//! obsolete requests (including their abort guards) and stale completions.
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use glam::{Mat4, Vec3};
use serde::Deserialize;

use crate::{
    camera::{Camera, Mode},
    tile::TileId,
};

/// Global request ceiling for a viewer, across every level.
pub const REQUESTS: usize = 8;
/// Retained CPU geometry, GPU buffers, texture atlases and pending uploads.
pub const GEOMETRY_BYTES: usize = 128 << 20;
/// Bound the encoded response backlog separately, including pending decodes.
const TRANSFER_BYTES: usize = 48 << 20;

/// One entry in the immutable report, scoped before constructing a stream.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Source {
    /// Grid address.
    #[serde(rename = "tile")]
    pub id: Address,
    /// Dependency key for the authenticated binary endpoint.
    pub key: String,
    /// Expected BLAKE3 of the complete payload.
    pub blob: String,
    /// Exact transfer size, before HTTP compression.
    pub bytes: usize,
}

/// Dimension-qualified grid address.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Address {
    /// Namespaced dimension.
    pub dimension: String,
    /// Signed grid coordinates and level.
    #[serde(flatten)]
    pub grid: TileId,
}

impl Source {
    /// Validate before constructing a URL or reserving network space.
    pub fn valid(&self) -> bool {
        let digest = |s: &str| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        digest(&self.blob)
            && digest(&self.key)
            && match self.id.grid.level {
                0 => (40..=45_971_560).contains(&self.bytes),
                1..=16 => self.bytes == 660_510,
                _ => false,
            }
    }
}

fn parent(id: TileId) -> TileId {
    let n = if id.level == 0 { 8 } else { 2 };
    TileId {
        level: id.level + 1,
        x: id.x.div_euclid(n),
        z: id.z.div_euclid(n),
    }
}

fn child_bit(id: TileId) -> u64 {
    let n = if id.level == 0 { 8 } else { 2 };
    1 << (id.x.rem_euclid(n) + n * id.z.rem_euclid(n))
}

/// Fit all saved detail tiles, retaining block precision even far from origin.
pub fn fit<'a>(tiles: impl Iterator<Item = &'a Source>, aspect: f64) -> Camera {
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for tile in tiles.filter(|t| t.id.grid.level == 0) {
        let [x, _, z] = tile.id.grid.origin();
        bounds = [
            bounds[0].min(x),
            bounds[1].min(z),
            bounds[2].max(x + 32.),
            bounds[3].max(z + 32.),
        ];
    }
    let [x, z, east, south] = bounds;
    if !x.is_finite() {
        return Camera::default();
    }
    Camera {
        target: [(x + east) / 2., 64., (z + south) / 2.],
        distance: ((east - x) / aspect.max(0.1))
            .max(south - z)
            .mul_add(1.25, 16.)
            .max(80.),
        ..Camera::default()
    }
}

// Cull against the five near and side planes of the actual camera. Only
// reject when all corners of the vertical prism lie outside the same plane.
fn visible(matrix: Mat4, eye: [f64; 3], tile: TileId, top: f64) -> bool {
    let [x, _, z] = tile.origin();
    let span = tile.span() as f64;
    let mut outside = 31u8;
    for dx in [0., span] {
        for dz in [0., span] {
            for y in [-2048., top] {
                let v = Vec3::new(
                    (x + dx - eye[0]) as f32,
                    (y - eye[1]) as f32,
                    (z + dz - eye[2]) as f32,
                );
                let p = matrix * v.extend(1.);
                let flags = [p.x < -p.w, p.x > p.w, p.y < -p.w, p.y > p.w, p.z < 0.];
                for (i, flag) in flags.into_iter().enumerate() {
                    if !flag {
                        outside &= !(1 << i);
                    }
                }
                if outside == 0 {
                    return true;
                }
            }
        }
    }
    false
}

struct Entry<T> {
    mesh: T,
    cost: usize,
    touched: u64,
}

// Report progress in constant time even when a sparse map has thousands of
// visible roots. Recount on a new view and update as workers complete.
#[derive(Default)]
struct Counts {
    loaded: usize,
    failed: usize,
    deferred: usize,
}

/// A single dimension's prioritized stream. `R` is a cancellable download or
/// incremental decoder. `T` owns the resulting geometry and GPU allocations.
pub struct Stream<R, T> {
    index: BTreeMap<TileId, Source>,
    wanted: Vec<TileId>,
    ranks: BTreeMap<TileId, usize>,
    next: usize,
    requests: BTreeMap<TileId, R>,
    cache: BTreeMap<TileId, Entry<T>>,
    failed: BTreeSet<TileId>,
    // Keep the observed cost across small camera changes. A previously
    // deferred request only becomes eligible when it can outrank enough data.
    limited: BTreeMap<TileId, usize>,
    counts: Counts,
    tick: u64,
    used: usize,
    budget: usize,
}

impl<R, T> Stream<R, T> {
    /// Index the selected dimension once per report.
    pub fn new(tiles: &[Source], dimension: &str) -> Self {
        Self {
            index: tiles
                .iter()
                .filter(|s| s.id.dimension == dimension && s.valid())
                .map(|s| (s.id.grid, s.clone()))
                .collect(),
            wanted: Vec::new(),
            ranks: BTreeMap::new(),
            next: 0,
            requests: BTreeMap::new(),
            cache: BTreeMap::new(),
            failed: BTreeSet::new(),
            limited: BTreeMap::new(),
            counts: Counts::default(),
            tick: 0,
            used: 0,
            // Reserve room for the largest concurrent packing/sort scratch buffer.
            budget: GEOMETRY_BYTES - crate::gpu::UPLOAD_BYTES,
        }
    }

    /// Charge the report-wide texture and pick data once, before requesting
    /// any tiles. Switching light settings keeps the same resident resources.
    pub fn with_atlas(mut self, atlas: Option<&crate::atlas::Atlas>) -> Self {
        self.budget = (GEOMETRY_BYTES - crate::gpu::UPLOAD_BYTES)
            .saturating_sub(atlas.map_or(0, crate::atlas::Atlas::bytes));
        // Even a late attachment must not leave the cache over budget or
        // let a mesh retain references to an earlier report's image.
        if !self.cache.is_empty() || !self.requests.is_empty() {
            self.hide();
            self.cache.clear();
            self.limited.clear();
            self.used = 0;
        }
        self
    }

    /// Recompute coverage only when the camera or viewport changes. The first
    /// request wave covers the scene. Children refine the nearest areas next.
    pub fn update(&mut self, camera: Camera, width: u32, height: u32) {
        let aspect = f64::from(width) / f64::from(height.max(1));
        let matrix = Mat4::from_cols_array_2d(&camera.matrix(aspect));
        let eye = camera.eye();
        let focus = if camera.mode == Mode::Fly {
            eye
        } else {
            camera.target
        };
        let mut candidates = Vec::new();
        for &id in self.index.keys() {
            let span = id.span() as f64;
            let [x, _, z] = id.origin();
            let d = (x + span / 2. - focus[0]).hypot(z + span / 2. - focus[2]);
            let depth = match camera.mode {
                Mode::TopDown => camera.distance,
                Mode::Fly => d.max(1.),
                Mode::Orbit => camera.distance.max(d),
            };
            let pixels = span * f64::from(height) / depth;
            let threshold = if id.level == 0 { 72. } else { 160. };
            let radius = (camera.distance * (aspect + 1.)).max(384.);
            if d > radius + span || (pixels < threshold && self.index.contains_key(&parent(id))) {
                continue;
            }
            if visible(matrix, eye, id, camera.clip.unwrap_or(2048.)) {
                candidates.push((id, d));
            }
        }
        candidates.sort_unstable_by(|(a, da), (b, db)| {
            b.level
                .cmp(&a.level)
                .then_with(|| da.total_cmp(db))
                .then_with(|| a.cmp(b))
        });
        let mut ranks = BTreeMap::new();
        let mut counts = [0; 17];
        let mut wanted = Vec::new();
        for (id, _) in candidates {
            let p = parent(id);
            // Only refinements can fall back to another level. Omitting a
            // root leaves a permanent hole, even on a very sparse map.
            if self.index.contains_key(&p) {
                let count = &mut counts[usize::from(id.level)];
                let limit = if id.level == 0 { 128 } else { 12 };
                if *count >= limit || !ranks.contains_key(&p) {
                    continue;
                }
                *count += 1;
            }
            ranks.insert(id, wanted.len());
            wanted.push(id);
        }
        if self.wanted == wanted {
            return;
        }
        self.wanted = wanted;
        self.ranks = ranks;
        self.next = 0;
        self.tick += 1;
        self.counts = Counts::default();
        let mut available = self.budget;
        for id in &self.wanted {
            if let Some(entry) = self.cache.get_mut(id) {
                entry.touched = self.tick;
                available = available.saturating_sub(entry.cost);
                self.counts.loaded += 1;
            } else if let Some(&cost) = self.limited.get(id) {
                if cost <= available {
                    self.limited.remove(id);
                } else {
                    self.counts.deferred += 1;
                }
            } else if self.failed.contains(id) {
                self.counts.failed += 1;
            }
        }
        self.requests.retain(|id, _| self.ranks.contains_key(id));
    }

    /// Cancel invisible work but keep the bounded cache for a quick return.
    pub fn hide(&mut self) {
        self.requests.clear();
        self.wanted.clear();
        self.ranks.clear();
        self.next = 0;
        self.counts = Counts::default();
    }

    /// Start bounded work. Completed responses still occupy a slot until
    /// transferred to the cache, so decoding backpressure also limits fetching.
    pub fn fill(&mut self, mut start: impl FnMut(&Source) -> R) {
        let mut bytes: usize = self.requests.keys().map(|id| self.index[id].bytes).sum();
        // Never rescan an arbitrarily large prefix of completed roots each
        // frame. Rewind only on a new selection, priority change or retry.
        while self.next < self.wanted.len() && self.requests.len() < REQUESTS {
            let id = self.wanted[self.next];
            if self.requests.contains_key(&id)
                || self.cache.contains_key(&id)
                || self.failed.contains(&id)
                || self.limited.contains_key(&id)
            {
                self.next += 1;
                continue;
            }
            let source = &self.index[&id];
            if bytes + source.bytes > TRANSFER_BYTES {
                break;
            }
            bytes += source.bytes;
            self.requests.insert(id, start(source));
            self.next += 1;
        }
    }

    /// Poll in priority order, independent of network completion order.
    pub fn pending(&self) -> impl Iterator<Item = TileId> + '_ {
        let mut ids = self.requests.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable_by_key(|id| self.ranks[id]);
        ids.into_iter()
    }

    /// Current worker. Changing the view can already have cancelled it.
    pub fn worker(&mut self, id: TileId) -> Option<&mut R> {
        self.requests.get_mut(&id)
    }

    /// Reserve geometry before allocating GPU buffers. Only a single staged
    /// decoder/upload advances at once. Evict cold entries first, then the
    /// lowest-priority visible children. Never displace a required ancestor.
    pub fn reserve(&mut self, id: TileId, cost: usize) -> bool {
        if !self.requests.contains_key(&id) {
            return false;
        }
        let free = self.budget.saturating_sub(self.used);
        if cost <= free {
            return true;
        }
        // Preflight before dropping anything. If the protected prefix and
        // this tile cannot coexist, keep all current coverage intact.
        let rank = self.ranks[&id];
        let mut reclaimable = free;
        let mut victims = Vec::new();
        if cost <= self.budget {
            for (&key, entry) in &self.cache {
                let priority = self.ranks.get(&key).copied().unwrap_or(usize::MAX);
                if priority > rank {
                    reclaimable += entry.cost;
                    victims.push((Reverse(priority), entry.touched, key));
                }
            }
        }
        if cost > reclaimable {
            self.requests.remove(&id);
            self.limited.insert(id, cost);
            self.counts.deferred += 1;
            return false;
        }
        victims.sort_unstable();
        for (_, _, victim) in victims {
            if self.budget - self.used >= cost {
                break;
            }
            if let Some(entry) = self.cache.remove(&victim) {
                self.used -= entry.cost;
                if self.ranks.contains_key(&victim) {
                    self.limited.insert(victim, entry.cost);
                    self.counts.loaded -= 1;
                    self.counts.deferred += 1;
                }
            }
        }
        true
    }

    /// Publish only a current, fully uploaded mesh and release its request.
    pub fn finish(&mut self, id: TileId, mesh: T, cost: usize) {
        if self.reserve(id, cost) {
            self.requests.remove(&id);
            self.used += cost;
            self.counts.loaded += 1;
            self.cache.insert(
                id,
                Entry {
                    mesh,
                    cost,
                    touched: self.tick,
                },
            );
        }
    }

    /// Suppress automatic retries until the operator explicitly retries.
    pub fn fail(&mut self, id: TileId) {
        if self.requests.remove(&id).is_some() {
            self.failed.insert(id);
            self.counts.failed += 1;
        }
    }

    /// Retry failed loads without clearing successful coverage.
    pub fn retry(&mut self) {
        self.failed.clear();
        self.limited.clear();
        self.next = 0;
        self.counts.failed = 0;
        self.counts.deferred = 0;
    }

    /// Loaded, requested, failed and budget-limited tiles in the current view.
    pub fn progress(&self) -> [usize; 4] {
        [
            self.counts.loaded,
            self.wanted.len(),
            self.counts.failed,
            self.counts.deferred,
        ]
    }

    // Only direct children can be masked out in a parent shader. A gap in
    // the resident chain must leave a coarser ancestor undisturbed. If no
    // such ancestor has arrived, show available geometry in the empty area.
    fn drawable(&self, id: TileId) -> Option<&T> {
        let tile = self.cache.get(&id)?;
        if !self.ranks.contains_key(&id) {
            return None;
        }
        let highest = self.wanted.first()?.level;
        let mut ancestor = id;
        let mut gap = false;
        while ancestor.level < highest {
            ancestor = parent(ancestor);
            if self.ranks.contains_key(&ancestor) && self.cache.contains_key(&ancestor) {
                if gap {
                    return None;
                }
            } else {
                gap = true;
            }
        }
        Some(&tile.mesh)
    }

    /// Meshes and direct-child coverage masks. A pending upload cannot punch
    /// a hole in a parent. Avoid drawing across gaps in a visible hierarchy.
    pub fn draw(&self) -> Vec<(&T, u64)> {
        let mut result = Vec::new();
        let mut positions = BTreeMap::<TileId, usize>::new();
        for id in &self.wanted {
            let Some(mesh) = self.drawable(*id) else {
                continue;
            };
            let p = parent(*id);
            if let Some(&offset) = positions.get(&p) {
                let (_, mask): &mut (&T, u64) = &mut result[offset];
                *mask |= child_bit(*id);
            }
            positions.insert(*id, result.len());
            result.push((mesh, 0));
        }
        result
    }

    /// Report detail that is not available for a conservative final pick.
    pub fn missing(&self) -> impl Iterator<Item = TileId> + '_ {
        self.index
            .keys()
            .take_while(|k| k.level == 0)
            .filter(|id| self.drawable(**id).is_none())
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    fn tile(level: u8, x: i32) -> Source {
        Source {
            id: Address {
                dimension: "test".into(),
                grid: TileId { level, x, z: 0 },
            },
            bytes: if level == 0 { 128 } else { 660_510 },
            key: "a".repeat(64),
            blob: "b".repeat(64),
        }
    }

    fn view(x: f64) -> Camera {
        Camera {
            mode: Mode::TopDown,
            target: [x, 64., 16.],
            distance: 180.,
            ..Camera::default()
        }
    }

    #[test]
    fn the_shared_atlas_is_charged_once_across_tiles() -> Result<(), crate::atlas::AtlasError> {
        let (atlas, _) = crate::atlas::tests::fixture([1, 1], &[55, 66, 77, 255])?;
        let sources = [tile(0, -1), tile(1, -1), tile(2, -1)];
        let stream = Stream::<(), ()>::new(&sources, "test");
        let full = stream.budget;
        let stream = stream.with_atlas(Some(&atlas));
        assert_eq!(stream.budget, full - atlas.bytes());
        assert_eq!(stream.with_atlas(None).budget, full);
        Ok(())
    }

    #[test]
    fn coverage_first_then_detail_and_negative_child_masks() {
        let sources = [tile(0, -1), tile(1, -1), tile(2, -1)];
        let mut stream = Stream::new(&sources, "test");
        stream.update(view(-16.), 800, 600);
        stream.fill(|_| ());
        let pending: Vec<_> = stream.pending().collect();
        assert_eq!(
            pending,
            sources.iter().rev().map(|s| s.id.grid).collect::<Vec<_>>()
        );
        stream.finish(pending[2], 0, 100);
        // A faster child may display while neither ancestor has arrived.
        assert_eq!(stream.draw(), [(&0, 0)]);
        assert_eq!(stream.missing().next(), None);
        stream.finish(pending[0], 2, 100);
        assert_eq!(stream.draw(), [(&2, 0)]);
        assert_eq!(stream.missing().collect::<Vec<_>>(), [pending[2]]);
        stream.finish(pending[1], 1, 100);
        assert_eq!(stream.missing().next(), None);
        assert_eq!(stream.draw(), [(&2, 2), (&1, 128), (&0, 0)]);
    }

    #[test]
    fn sparse_maps_keep_every_visible_root_and_bound_the_request_wave() {
        let sources = (0..65).map(|x| tile(3, x)).collect::<Vec<_>>();
        let mut stream = Stream::new(&sources, "test");
        let camera = Camera {
            distance: 50_000.,
            ..view(33_280.)
        };
        stream.update(camera, 1200, 600);
        assert_eq!(stream.progress(), [0, 65, 0, 0]);
        for _ in 0..sources.len().div_ceil(REQUESTS) {
            stream.fill(|_| ());
            let pending = stream.pending().collect::<Vec<_>>();
            assert!(pending.len() <= REQUESTS);
            for id in pending {
                stream.finish(id, id, 100);
            }
        }
        assert_eq!(stream.progress(), [65, 65, 0, 0]);
        assert_eq!(stream.draw().len(), 65);
        stream.hide();
        assert_eq!(stream.progress(), [0; 4]);
        stream.update(camera, 1200, 600);
        assert_eq!(stream.progress(), [65, 65, 0, 0]);
    }

    #[test]
    fn missing_report_level_does_not_double_draw_or_authorize_hidden_detail() {
        let sources = [tile(0, 0), tile(2, 0)];
        let mut stream = Stream::new(&sources, "test");
        stream.update(view(16.), 800, 600);
        stream.fill(|_| ());
        stream.finish(sources[0].id.grid, 0, 1);
        assert_eq!(stream.draw(), [(&0, 0)]);
        stream.finish(sources[1].id.grid, 2, 1);
        assert_eq!(stream.draw(), [(&2, 0)]);
        assert_eq!(stream.missing().collect::<Vec<_>>(), [sources[0].id.grid]);
    }

    #[test]
    fn rapid_motion_cancels_every_obsolete_load_and_rejects_late_replies() {
        struct Abort(Rc<Cell<usize>>);
        impl Drop for Abort {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let dropped = Rc::new(Cell::new(0));
        let sources: Vec<_> = (0..20).map(|x| tile(0, x)).collect();
        let mut stream = Stream::new(&sources, "test");
        stream.update(view(256.), 1600, 600);
        stream.fill(|_| Abort(dropped.clone()));
        assert_eq!(stream.pending().count(), REQUESTS);
        stream.update(view(90_000.), 1600, 600);
        assert_eq!(dropped.get(), REQUESTS);
        stream.finish(sources[8].id.grid, (), 100);
        assert_eq!(stream.used, 0);
        assert_eq!(stream.pending().count(), 0);
    }

    #[test]
    fn eviction_protects_parent_and_refuses_oversized_geometry() {
        let sources = [tile(1, 0), tile(0, 0), tile(0, 1)];
        let mut stream = Stream::new(&sources, "test");
        stream.budget = 100;
        stream.update(view(16.), 800, 600);
        stream.fill(|_| ());
        for (i, n) in [(0, 40), (2, 60), (1, 60)] {
            stream.finish(sources[i].id.grid, i, n);
        }
        assert_eq!(stream.draw(), [(&0, 1), (&1, 0)]);
        assert_eq!(stream.used, 100);
        assert_eq!(stream.progress(), [2, 3, 0, 1]);
        // A small pan must not repeatedly download the same deferred child.
        stream.update(view(17.), 800, 600);
        stream.fill(|_| panic!("priority did not change"));
        assert_eq!(stream.progress(), [2, 3, 0, 1]);
        // Now the other child can reclaim the lower-priority mesh.
        stream.update(view(48.), 800, 600);
        stream.fill(|_| ());
        assert_eq!(stream.pending().collect::<Vec<_>>(), [sources[2].id.grid]);
        assert_eq!(stream.progress(), [2, 3, 0, 0]);
        // The parent costs 40, so even evicting the other child would not
        // admit a 61-byte tile. Preserve coverage on a failed reservation.
        assert!(!stream.reserve(sources[2].id.grid, 61));
        assert_eq!(stream.draw(), [(&0, 1), (&1, 0)]);
        assert_eq!(stream.progress(), [2, 3, 0, 1]);
        assert_eq!(stream.used, 100);
        stream.retry();
        stream.fill(|_| ());
        assert!(!stream.reserve(sources[2].id.grid, GEOMETRY_BYTES + 1));
        assert_eq!(stream.used, 100);
    }

    #[test]
    fn one_reservation_can_evict_multiple_lower_priority_tiles() {
        let sources = [tile(1, 0), tile(0, 1), tile(0, 0), tile(0, 2)];
        let mut stream = Stream::new(&sources, "test");
        stream.budget = 100;
        stream.update(view(48.), 800, 600);
        stream.fill(|_| ());
        for (i, cost) in [(0, 20), (2, 40), (3, 40), (1, 80)] {
            stream.finish(sources[i].id.grid, i, cost);
        }
        assert_eq!(stream.draw(), [(&0, 2), (&1, 0)]);
        assert_eq!(stream.progress(), [2, 4, 0, 2]);
        // Reorder only the two deferred entries. Neither can fit yet.
        stream.update(view(49.), 800, 600);
        stream.fill(|_| panic!("the protected geometry still fills the budget"));
        assert_eq!(stream.used, 100);
    }

    #[test]
    fn response_backpressure_limits_encoded_bytes_and_retries_are_explicit() {
        let mut a = tile(0, 0);
        a.bytes = 41 << 20;
        let mut b = a.clone();
        b.id.grid.x = 1;
        let mut stream = Stream::<_, ()>::new(&[a.clone(), b], "test");
        stream.update(view(16.), 800, 600);
        stream.fill(|_| ());
        assert_eq!(stream.pending().count(), 1);
        stream.fail(a.id.grid);
        stream.fill(|_| ());
        assert_eq!(stream.progress(), [0, 2, 1, 0]);
        assert!(stream.worker(a.id.grid).is_none());
    }
}
