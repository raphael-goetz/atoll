//! Shared samples use the same source footprint and reduction order on both
//! sides of every tile boundary. A missing child contributes only a flag.
use atoll_store::{BlobId, BlobStore};

use crate::{
    Coverage, Error, Result, TileId, TileRef,
    render::{Built, digest},
    wire::{OCCUPIED, SIDE, Sample, Surface},
};

fn reduce(group: [Sample; 4]) -> Sample {
    let mut sample = Sample {
        flags: 0,
        ..Sample::MISSING
    };
    let mut sum = [0u32; 6];
    let mut count = 0;
    for child in group {
        sample.flags |= child.flags;
        if child.flags & OCCUPIED == 0 {
            continue;
        }
        count += 1;
        sample.height += child.height;
        let alpha = u32::from(child.rgba[3]);
        for (total, c) in sum[..3].iter_mut().zip(child.rgba) {
            *total += alpha * u32::from(c);
        }
        sum[3] += alpha;
        sum[4] += u32::from(child.light >> 4);
        sum[5] += u32::from(child.light & 15);
    }
    if count > 0 {
        sample.height /= count as f32;
        for (i, c) in sample.rgba[..3].iter_mut().enumerate() {
            *c = (sum[i] / sum[3].max(1)) as u8;
        }
        sample.rgba[3] = (sum[3] / count) as u8;
        sample.light = (((sum[4] / count) << 4) | (sum[5] / count)) as u8;
    }
    sample
}

pub(crate) fn children(tile: &TileId) -> impl Iterator<Item = (usize, usize, TileId)> + '_ {
    let side = if tile.level == 1 { 8 } else { 2 };
    (0..=side).flat_map(move |dz| {
        (0..=side).map(move |dx| {
            let child = TileId {
                dimension: tile.dimension.clone(),
                level: tile.level - 1,
                x: tile.x * side + dx,
                z: tile.z * side + dz,
            };
            (dx as usize, dz as usize, child)
        })
    })
}

pub(crate) fn build(
    blobs: &BlobStore,
    tile: &TileId,
    inputs: &[(usize, usize, Built)],
) -> Result<Built> {
    let mut out = Surface {
        grid: [tile.x, tile.z],
        level: tile.level,
        samples: vec![Sample::MISSING; SIDE * SIDE],
    };
    let mut dependencies = Vec::new();
    for (dx, dz, built) in inputs {
        let data = blobs.get(built.samples)?;
        let side = if tile.level == 1 { 32 } else { 128 };
        let (x0, z0) = (dx * side, dz * side);
        if x0 < 256 && z0 < 256 {
            dependencies.push((dx, dz, built.core));
        }
        let target = |x: usize, z: usize| (z0 + z) * SIDE + x0 + x;
        if tile.level == 1 {
            let mut source = data.as_slice();
            for z in 0..32 {
                for x in 0..32 {
                    let sample = Sample::decode(&mut source)?;
                    if z0 + z < SIDE && x0 + x < SIDE {
                        out.samples[target(x, z)] = sample;
                    }
                }
            }
        } else {
            let source = Surface::decode(&data)?;
            for z in 0..side.min(SIDE - z0) {
                for x in 0..side.min(SIDE - x0) {
                    let i = (z * SIDE + x) * 2;
                    out.samples[target(x, z)] = reduce(
                        [i, i + 1, i + SIDE, i + SIDE + 1].map(|index| source.samples[index]),
                    );
                }
            }
        }
    }
    let mut coverage = Coverage::default();
    for row in out.samples.as_chunks::<SIDE>().0.iter().take(256) {
        for &sample in &row[..256] {
            coverage.count(sample);
        }
    }
    let data = out.encode();
    let blob = blobs.put(&data)?;
    // Ancestors use core keys, never a child's duplicated east/south border.
    // The full tile key additionally covers exactly the overlap it consumes.
    let core = digest(&(tile, dependencies))?;
    let key = digest(&(core, blob))?;
    Ok(Built {
        reference: TileRef {
            tile: tile.clone(),
            key,
            blob,
            coverage,
            bytes: data.len() as u64,
        },
        core,
        samples: blob,
        messages: Vec::new(),
        extent: None,
    })
}

const THUMB: usize = 256;

// Choose a level close to one sample per output pixel. Project all populated
// samples so a lone island cannot disappear between nearest-neighbor probes.
pub(crate) fn project_batch(
    blobs: &BlobStore,
    tasks: &[TileId],
    batch: &[(BlobId, Built)],
) -> Result<Option<BlobId>> {
    let dimension = tasks
        .iter()
        .filter(|r| r.level == 0)
        .min_by_key(|r| r.dimension != "minecraft:overworld")
        .map(|r| &r.dimension);
    if let Some(dim) = dimension {
        let mut min = [i64::MAX; 2];
        let mut max = [i64::MIN; 2];
        let mut highest = 1;
        for r in tasks.iter().filter(|r| r.dimension == *dim) {
            highest = highest.max(r.level);
            if r.level == 0 {
                for (i, coord) in [r.x, r.z].into_iter().enumerate() {
                    let block = i64::from(coord) * 32;
                    min[i] = min[i].min(block);
                    max[i] = max[i].max(block + 32);
                }
            }
        }
        let span = (max[0] - min[0]).max(max[1] - min[1]);
        let mut level = 1;
        while level < highest && (256_i64 << (level - 1)) < span {
            level += 1;
        }
        if batch
            .first()
            .is_none_or(|(_, built)| built.reference.tile.level != level)
        {
            return Ok(None);
        }
        let scale = 1_i64 << (level - 1);
        let mut sums = vec![[0u64; 6]; THUMB * THUMB];
        for r in batch.iter().map(|(_, b)| &b.reference).filter(|r| {
            r.tile.level == level && r.tile.dimension == *dim && r.coverage.occupied > 0
        }) {
            let surface = Surface::decode(&blobs.get(r.blob)?)?;
            let project = |axis: usize, local: usize| {
                let origin = (i64::from(surface.grid[axis]) * 256 + local as i64) * scale;
                let start = (span - (max[axis] - min[axis])) / 2 + origin - min[axis];
                let pixel = |v: i64| (v * THUMB as i64).div_euclid(span);
                let a = pixel(start);
                let b = pixel(start + scale).max(a + 1);
                a.clamp(0, THUMB as i64) as usize..b.clamp(0, THUMB as i64) as usize
            };
            for z in 0..256 {
                for x in 0..256 {
                    let s = surface.samples[z * SIDE + x];
                    if s.flags & OCCUPIED == 0 {
                        continue;
                    }
                    let brightness = u64::from((s.light >> 4).max(s.light & 15));
                    for row in project(1, z) {
                        for column in project(0, x) {
                            let acc = &mut sums[row * THUMB + column];
                            for (v, c) in acc[..3].iter_mut().zip(s.rgba) {
                                *v += u64::from(c) * (45 + brightness * 14);
                            }
                            acc[3] += u64::from(s.rgba[3]) * 255;
                            acc[4] += 255;
                            // Height in 1/256 output pixels, biased so negative
                            // sections and all batch sizes use integer sums.
                            let height = (s.height * 256.).round() as i64;
                            let scaled = (height * THUMB as i64 / span)
                                .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
                            acc[5] += (scaled - i64::from(i32::MIN)) as u64;
                        }
                    }
                }
            }
        }
        // The last job lease must not rescan an arbitrarily large pyramid.
        // Keep only populated pixels and use integer sums so batch boundaries
        // and worker restarts cannot change the image.
        let sparse: Vec<_> = sums
            .into_iter()
            .enumerate()
            .filter(|(_, v)| v[4] != 0)
            .collect();
        if !sparse.is_empty() {
            return Ok(Some(blobs.put(&serde_json::to_vec(&sparse)?)?));
        }
    }
    Ok(None)
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Contribution {
    Height([u64; 6]),
    // In-flight checkpoints from the original overhead renderer.
    Flat([u64; 5]),
}

pub(crate) fn thumbnails(blobs: &BlobStore, parts: &[BlobId]) -> Result<[BlobId; 2]> {
    let mut sums = vec![[0u64; 6]; THUMB * THUMB];
    for &part in parts {
        let sparse: Vec<(usize, Contribution)> = serde_json::from_slice(&blobs.get(part)?)?;
        for (i, value) in sparse {
            let value = match value {
                Contribution::Height(value) => value,
                Contribution::Flat([r, g, b, a, w]) => [r, g, b, a, w, (w / 255) << 31],
            };
            let pixel = sums.get_mut(i).ok_or(Error::Format)?;
            for (total, channel) in pixel.iter_mut().zip(value) {
                *total = total.checked_add(channel).ok_or(Error::Format)?;
            }
        }
    }
    let mut pixels = vec![0u8; THUMB * THUMB * 4];
    let mut heights = Vec::with_capacity(sums.len());
    for (dest, acc) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(sums) {
        heights.push((acc[5] / (acc[4] / 255).max(1)) as i64);
        for (p, c) in dest.iter_mut().zip(acc) {
            *p = (c / acc[4].max(1)) as u8;
        }
    }
    let overhead = png(blobs, &pixels)?;
    let angled = isometric(&pixels, &heights);
    Ok([overhead, png(blobs, &angled)?])
}

// Rasterize terrain columns back to front. Exposed faces use different
// lighting on the X and Z sides. Limit relief to leave a margin around the
// diamond, preserving the same framing on low and very tall worlds.
fn isometric(pixels: &[u8], heights: &[i64]) -> Vec<u8> {
    let source = pixels.as_chunks::<4>().0;
    let mut out = vec![0; THUMB * THUMB * 4];
    let canvas = out.as_chunks_mut::<4>().0;
    let mut occupied = source
        .iter()
        .zip(heights)
        .filter(|(p, _)| p[3] != 0)
        .map(|(_, h)| *h);
    let Some(first) = occupied.next() else {
        return out;
    };
    let (low, high) = occupied.fold((first, first), |(lo, hi), h| (lo.min(h), hi.max(h)));
    let project = |h: i64| (h - low) * 96 / (high - low).max(256 * 96);
    let relief = |i: usize| project(heights[i]);
    let baseline = 128 - THUMB as i64 / 4 + project(high) / 2;
    for z in 0..THUMB {
        for x in 0..THUMB {
            let i = z * THUMB + x;
            if source[i][3] == 0 {
                continue;
            }
            let top = baseline + ((x + z) / 4) as i64 - relief(i);
            let center = (THUMB + x - z) / 2;
            for (column, neighbor, light) in [
                (
                    center.saturating_sub(1),
                    (z + 1 < THUMB).then_some(i + THUMB),
                    145u16,
                ),
                (center, (x + 1 < THUMB).then_some(i + 1), 190u16),
            ] {
                let drop = neighbor
                    .filter(|&j| source[j][3] != 0)
                    .map_or(5, |j| (relief(i) - relief(j)).max(0));
                let mut color = source[i];
                canvas[top as usize * THUMB + column] = color;
                for c in &mut color[..3] {
                    *c = (u16::from(*c) * light / 255) as u8;
                }
                for row in top + 1..=(top + drop).min(THUMB as i64 - 1) {
                    canvas[row as usize * THUMB + column] = color;
                }
            }
        }
    }
    out
}

fn png(blobs: &BlobStore, pixels: &[u8]) -> Result<BlobId> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, THUMB as u32, THUMB as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|_| Error::Format)?;
        writer.write_image_data(pixels).map_err(|_| Error::Format)?;
        writer.finish().map_err(|_| Error::Format)?;
    }
    Ok(blobs.put(&bytes)?)
}
