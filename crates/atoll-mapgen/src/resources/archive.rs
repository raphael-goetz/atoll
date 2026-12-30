//! Materialize only client resource folders. Never extract paths to disk.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
    sync::Arc,
};

use atoll_store::BlobId;
use image::{ImageFormat, ImageReader, Limits};
use serde::Deserialize;
use zip::ZipArchive;

use super::{Error, Texture};

const MIB: usize = 1024 * 1024;
const MAX_DOCUMENT: usize = 2 * MIB;
const MAX_FILES: u64 = 131_072;
const MAX_TRACKED: usize = 512 << 10;

pub(super) struct File {
    pub bytes: Vec<u8>,
    pub vanilla: bool,
    pub hash: blake3::Hash,
    pub oversized: bool,
}

#[derive(Default)]
pub(super) struct Assets {
    pub files: BTreeMap<String, File>,
    textures: BTreeMap<String, Arc<Texture>>,
    bytes: usize,
    pixels: usize,
    observed: Observed,
}

// Include misses. A newly supplied resource can replace a fallback, even
// when every file successfully opened by the last render is unchanged.
#[derive(Default)]
struct Observed {
    paths: BTreeSet<String>,
    bytes: usize,
}

impl Observed {
    fn record(&mut self, path: &str) {
        if self.bytes > MAX_TRACKED || self.paths.contains(path) {
            return;
        }
        // Charge key storage, tree overhead and a conservative bound for
        // serializing the path, digest and delimiters in a cache record.
        self.bytes += 128
            + path
                .bytes()
                .map(|b| match b {
                    0..=31 => 6,
                    b'"' | b'\\' => 2,
                    _ => 1,
                })
                .sum::<usize>();
        if self.bytes > MAX_TRACKED {
            self.paths.clear();
        } else {
            self.paths.insert(path.to_owned());
        }
    }
}

fn wanted(name: &str) -> bool {
    if name.len() > 512
        || name.contains("..")
        || name.contains('\\')
        || name.split('/').any(|p| matches!(p, "." | ""))
    {
        return false;
    }
    let mut parts = name.split('/');
    if parts.next() != Some("assets") || parts.next().is_none() {
        return false;
    }
    match parts.next() {
        Some("models" | "blockstates" | "items") => name.ends_with(".json"),
        Some("textures") => name.ends_with(".png") || name.ends_with(".png.mcmeta"),
        _ => false,
    }
}

// ZipArchive builds an in-memory index before exposing its entry count.
// Check the size and count first, including large client jars using ZIP64.
fn directory(data: &[u8]) -> Option<(u64, u64)> {
    let tail = data.len().saturating_sub(22 + u16::MAX as usize);
    let index = tail + data[tail..].windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let end = data.get(index..)?.get(..22)?;
    if let Some(locator) = index.checked_sub(20).map(|pos| &data[pos..index])
        && locator.starts_with(b"PK\x06\x07")
    {
        let offset = usize::try_from(u64::from_le_bytes(locator[8..16].try_into().ok()?)).ok()?;
        let record = data.get(offset..)?.get(..56)?;
        if !record.starts_with(b"PK\x06\x06") {
            return None;
        }
        return Some((
            u64::from_le_bytes(record[32..40].try_into().ok()?),
            u64::from_le_bytes(record[40..48].try_into().ok()?),
        ));
    }
    Some((
        u64::from(u16::from_le_bytes(end[10..12].try_into().ok()?)),
        u64::from(u32::from_le_bytes(end[12..16].try_into().ok()?)),
    ))
}

pub(crate) fn open(data: &[u8]) -> Result<ZipArchive<Cursor<&[u8]>>, Error> {
    let invalid = || Error::Resource("invalid resource archive");
    let (count, bytes) = directory(data).ok_or_else(invalid)?;
    if count > MAX_FILES || bytes > 16 * MIB as u64 {
        return Err(Error::Budget);
    }
    let zip = ZipArchive::new(Cursor::new(data)).map_err(|_| invalid())?;
    if zip.len() as u64 != count || zip.has_duplicate_names() {
        return Err(invalid());
    }
    Ok(zip)
}

impl Assets {
    pub(super) fn start_tile(&mut self) {
        self.observed = Observed::default();
        self.textures.clear();
        self.pixels = 0;
    }

    pub(super) fn get(&mut self, path: &str) -> Option<&File> {
        self.observed.record(path);
        self.files.get(path)
    }

    pub(super) fn fingerprint(&self, path: &str) -> Option<BlobId> {
        let file = self.files.get(path)?;
        // Metadata in a lower layer cannot animate a replacement sprite.
        if file.vanilla
            && let Some(base) = path.strip_suffix(".mcmeta")
            && self.files.get(base).is_some_and(|png| !png.vanilla)
        {
            return None;
        }
        let mut bytes = [0; 34];
        bytes[..32].copy_from_slice(file.hash.as_bytes());
        bytes[32] = u8::from(file.vanilla);
        bytes[33] = u8::from(file.oversized);
        Some(BlobId::digest(&bytes))
    }

    pub(super) fn dependencies(&self) -> Option<Vec<(String, Option<BlobId>)>> {
        (self.observed.bytes <= MAX_TRACKED).then(|| {
            self.observed
                .paths
                .iter()
                .map(|path| (path.clone(), self.fingerprint(path)))
                .collect()
        })
    }

    pub(super) fn layer(&mut self, data: &[u8], vanilla: bool) -> Result<(), Error> {
        let invalid = || Error::Resource("invalid resource archive");
        let mut zip = open(data)?;
        for index in 0..zip.len() {
            let name = zip
                .name_for_index(index)
                .ok_or_else(invalid)?
                .map_err(|_| invalid())?;
            let climate = vanilla
                && name.starts_with("data/minecraft/worldgen/biome/")
                && name.ends_with(".json")
                && name.len() <= 256;
            if !climate && !wanted(&name) {
                continue;
            }
            let name = name.into_owned();
            let entry = zip.by_index(index).map_err(|_| invalid())?;
            let size = usize::try_from(entry.size()).map_err(|_| Error::Budget)?;
            let limit = if name.ends_with(".png") {
                16 * MIB
            } else {
                MAX_DOCUMENT
            };
            // A single oversized model must not abort unrelated tiles. Keep
            // its winning place in the layer without inflating the payload.
            let oversized = size > limit;
            let size = if oversized { 0 } else { size };
            if self
                .bytes
                .saturating_add(size)
                .saturating_add(name.len() + 192)
                > 96 * MIB
            {
                return Err(Error::Budget);
            }
            self.bytes += size + name.len() + 192;
            let mut bytes = Vec::with_capacity(size);
            let hash = if oversized {
                // Fingerprint a rejected entry without expanding it.
                let offset = usize::try_from(entry.data_start().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
                let length = usize::try_from(entry.compressed_size()).map_err(|_| invalid())?;
                let compressed = data
                    .get(offset..)
                    .and_then(|tail| tail.get(..length))
                    .ok_or_else(invalid)?;
                blake3::hash(compressed)
            } else {
                entry
                    .take(size as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| invalid())?;
                blake3::hash(&bytes)
            };
            if bytes.len() != size {
                return Err(invalid());
            }
            self.files.insert(
                name,
                File {
                    bytes,
                    vanilla,
                    hash,
                    oversized,
                },
            );
        }
        Ok(())
    }

    pub(super) fn sprite(&mut self, path: &str) -> Option<Arc<Texture>> {
        if let Some(texture) = self.textures.get(path) {
            return Some(texture.clone());
        }
        self.observed.record(path);
        let source = self.files.get(path)?;
        let mut image = decode_sprite(&source.bytes)?;
        let mut id = blake3::Hasher::new();
        id.update(source.hash.as_bytes());
        id.update(&[u8::from(source.vanilla)]);
        if source.vanilla {
            id.update(path.as_bytes());
        }
        let sidecar = format!("{path}.mcmeta");
        self.observed.record(&sidecar);
        if let Some(meta) = self.files.get(&sidecar)
            && (source.vanilla || !meta.vanilla)
        {
            id.update(meta.hash.as_bytes());
            let sidecar = serde_json::from_slice::<Sidecar>(&meta.bytes).ok()?;
            if let Some(anim) = sidecar.animation {
                let (w, h) = image.dimensions();
                let (fw, fh) = match (anim.width, anim.height) {
                    (None, None) => (w.min(h), w.min(h)),
                    (x, y) => (x.unwrap_or(w), y.unwrap_or(h)),
                };
                if fw == 0 || fh == 0 || !w.is_multiple_of(fw) || !h.is_multiple_of(fh) {
                    return None;
                }
                let first = anim.frames.first().map_or(0, |f| match *f {
                    Frame::Simple(i) | Frame::Timed { index: i } => i,
                });
                let columns = w / fw;
                if first / columns >= h / fh {
                    return None;
                }
                image = image::imageops::crop_imm(
                    &image,
                    first % columns * fw,
                    first / columns * fh,
                    fw,
                    fh,
                )
                .to_image();
            }
        }
        let (w, h) = image.dimensions();
        let charge = image.len() + path.len() + 256;
        if self.pixels + charge > 32 * MIB {
            // Eviction can only release sprites the model cache no longer uses.
            self.textures.retain(|key, tex| {
                if Arc::strong_count(tex) > 1 {
                    return true;
                }
                self.pixels -= tex.rgba.len() + key.len() + 256;
                false
            });
            if self.pixels + charge > 32 * MIB {
                return None;
            }
        }
        let mut sum = [0u64; 4];
        for p in image.pixels() {
            let alpha = u64::from(p[3]);
            for i in 0..3 {
                sum[i] += alpha * u64::from(p[i]);
            }
            sum[3] += alpha;
        }
        let mut average = sum.map(|v| (v / sum[3].max(1)) as u8);
        average[3] = (sum[3] / u64::from(w * h)) as u8;
        let texture = Arc::new(Texture {
            id: atoll_store::BlobId::digest(id.finalize().as_bytes()),
            width: w as u16,
            height: h as u16,
            average,
            pass: Texture::classify(image.as_raw()),
            rgba: image.into_raw(),
            vanilla_path: source.vanilla.then(|| path.to_owned()),
        });
        self.pixels += charge;
        self.textures.insert(path.to_owned(), texture.clone());
        Some(texture)
    }
}

pub(crate) fn decode_sprite(bytes: &[u8]) -> Option<image::RgbaImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * MIB as u64);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

#[derive(Deserialize)]
struct Sidecar {
    animation: Option<Animation>,
}

#[derive(Deserialize)]
struct Animation {
    width: Option<u32>,
    height: Option<u32>,
    #[serde(default)]
    frames: Vec<Frame>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Frame {
    Simple(u32),
    Timed { index: u32 },
}
