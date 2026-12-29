//! The asset library of a network: validated files registered under a
//! namespaced path, referenced by content as `AssetRef { path, hash }`.
//!
//! Registration consumes a finished upload, validates it with the pack's
//! [`AssetPipeline`] for its declared kind and only then copies the bytes into
//! the shared blob store. A rejected file names what is wrong and stores
//! nothing. Library hashes of a scope are the only blobs, besides a release's
//! own artifacts, that the pack build may read for that scope.

pub(crate) mod bundled;
pub mod privacy;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use atoll_content::Key;
use atoll_pack::assets::{
    AssetKind, AssetMetadata, AssetPipeline, AssetRecord, DeclaredKind, GlyphGrid, Limits,
    TexturePurpose,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_world::chunk::schematic::Schematic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry,
    Risk, WriteServices,
    uploads::{self, FileUploadId},
};

/// Most assets in one network.
pub const MAX_ASSETS: usize = 4096;

/// What a file is meant to be. The bytes must match.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssetUse {
    /// An item texture (PNG, square power-of-two frames).
    ItemTexture,
    /// A block texture (PNG, square power-of-two frames).
    BlockTexture,
    /// Any other PNG, such as a HUD image.
    Texture,
    /// A bitmap font sheet (PNG). Requires `grid`.
    Font,
    /// An Ogg Vorbis sound.
    Sound,
    /// A Java block or item model (JSON).
    Model,
    /// A Blockbench project (`.bbmodel`).
    Blockbench,
    /// A Sponge v3 schematic for the build tools (`.schem`).
    Schematic,
}

impl AssetUse {
    fn extension(self) -> &'static str {
        match self {
            Self::ItemTexture | Self::BlockTexture | Self::Texture | Self::Font => ".png",
            Self::Sound => ".ogg",
            Self::Model => ".json",
            Self::Blockbench => ".bbmodel",
            Self::Schematic => ".schem",
        }
    }

    /// Guess the use from a file name, for clients that only have a file.
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        Some(if lower.ends_with(".bbmodel") {
            Self::Blockbench
        } else if lower.ends_with(".schem") {
            Self::Schematic
        } else if lower.ends_with(".ogg") {
            Self::Sound
        } else if lower.ends_with(".json") {
            Self::Model
        } else if lower.ends_with(".png") {
            Self::ItemTexture
        } else {
            return None;
        })
    }
}

/// One finding of the validator, such as a model importer diagnostic.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Finding {
    /// Stable machine-readable code.
    pub code: String,
    /// JSON Pointer or field inside the file, or a path inside an archive.
    pub path: String,
}

/// A texture that was embedded in a Blockbench project and is stored in the
/// library as an asset of its own.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EmbeddedTexture {
    /// Texture variable inside the project.
    pub variable: String,
    /// Library path of the stored PNG.
    pub path: String,
    /// BLAKE3 digest of the PNG.
    #[schemars(with = "String")]
    pub hash: BlobId,
}

/// A registered asset.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct AssetEntry {
    /// Namespaced path, for example `demo:models/lantern.bbmodel`.
    pub path: String,
    /// BLAKE3 digest of the bytes.
    #[schemars(with = "String")]
    pub hash: BlobId,
    /// Validated format.
    pub kind: AssetKind,
    /// Declared use.
    pub used_as: AssetUse,
    /// Size in bytes.
    pub size: u64,
    /// Facts derived by validation, such as image dimensions.
    pub metadata: AssetMetadata,
    /// Warnings found during validation. They do not block registration.
    pub findings: Vec<Finding>,
    /// Textures embedded in a Blockbench project, registered with it. Content
    /// that uses the model gets them without binding them again.
    #[serde(default)]
    pub textures: Vec<EmbeddedTexture>,
    /// Original file name, if the uploader gave one.
    pub file_name: Option<String>,
    /// When the asset was registered.
    pub registered_at: Timestamp,
    /// Opaque subject who registered it.
    pub registered_by: String,
}

impl AssetEntry {
    /// The binding content uses to refer to this asset.
    pub fn reference(&self) -> Value {
        json!({ "path": self.path, "hash": self.hash.to_string() })
    }
}

/// Compact row of the library index.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct AssetSummary {
    /// Namespaced path.
    pub path: String,
    /// BLAKE3 digest.
    #[schemars(with = "String")]
    pub hash: BlobId,
    /// Validated format.
    pub kind: AssetKind,
    /// Declared use.
    pub used_as: AssetUse,
    /// Size in bytes.
    pub size: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Index {
    paths: BTreeMap<String, AssetSummary>,
    bytes: u64,
}

const ENTRIES: Table<(String, String), AssetEntry> = Table::new("assets.entries", 1);
const INDEX: Table<str, Index> = Table::new("assets.index", 1);

/// Bytes registered in a scope's library.
pub(crate) fn library_bytes(tx: &impl ReadTransaction, scope: &str) -> atoll_store::Result<u64> {
    Ok(tx.get(INDEX, scope)?.map_or(0, |row| row.value.bytes))
}

/// Every digest registered in a scope. The pack build may read exactly these.
pub fn library_hashes(
    tx: &impl ReadTransaction,
    scope: &str,
) -> atoll_store::Result<HashSet<BlobId>> {
    Ok(tx
        .get(INDEX, scope)?
        .map(|row| row.value.paths.values().map(|a| a.hash).collect())
        .unwrap_or_default())
}

/// Path and digest of every asset in a scope that a pack can contain, for pack
/// compilation. Schematics are for the build tools only.
pub fn bindings(
    tx: &impl ReadTransaction,
    scope: &str,
) -> atoll_store::Result<Vec<(String, BlobId)>> {
    Ok(tx
        .get(INDEX, scope)?
        .map(|row| {
            row.value
                .paths
                .into_values()
                .filter(|a| a.kind != AssetKind::Schematic)
                .map(|a| (a.path, a.hash))
                .collect()
        })
        .unwrap_or_default())
}

/// Bind a path without the upload pipeline.
#[cfg(test)]
pub(crate) fn bind(store: &atoll_store::Store, scope: &str, path: &str, bytes: &[u8]) -> BlobId {
    use atoll_store::{Storage, WriteTransaction};

    let hash = store.blobs().put(bytes).unwrap();
    let summary = AssetSummary {
        path: path.into(),
        hash,
        kind: AssetKind::Texture,
        used_as: AssetUse::Texture,
        size: bytes.len() as u64,
    };
    store
        .write(|tx| {
            let mut index = tx.get(INDEX, scope)?.map(|r| r.value).unwrap_or_default();
            index.paths.insert(path.into(), summary.clone());
            tx.put(INDEX, scope, &index, None)
        })
        .unwrap();
    hash
}

/// Assets of a scope that fit one use, newest path order, bounded.
pub fn library(
    tx: &impl ReadTransaction,
    scope: &str,
    kinds: &[AssetKind],
    limit: usize,
) -> atoll_store::Result<Vec<AssetSummary>> {
    Ok(tx
        .get(INDEX, scope)?
        .map(|row| {
            row.value
                .paths
                .into_values()
                .filter(|a| kinds.is_empty() || kinds.contains(&a.kind))
                .take(limit)
                .collect()
        })
        .unwrap_or_default())
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

// The library lists files of every entry, published or not.
fn store(ctx: &Context) -> Result<Store, ApiError> {
    crate::kraken::unrestricted(ctx)?;
    Ok(ctx.service::<WriteServices>()?.store.clone())
}

fn check_path(path: &str, used_as: AssetUse) -> Result<(), ApiError> {
    let key: Key = path.parse().map_err(|_| {
        invalid("Use a path like mynetwork:models/lantern.bbmodel: lowercase letters, digits, dots, dashes and underscores, with a namespace before the colon")
    })?;
    let text = key.to_string();
    if text.len() > 256 {
        return Err(invalid("Use a path of at most 256 characters"));
    }
    if text.starts_with("minecraft:") {
        return Err(invalid(
            "Choose your own namespace; the minecraft namespace belongs to the game",
        ));
    }
    if !text.ends_with(used_as.extension()) {
        return Err(invalid(format!(
            "A file used this way needs a path ending in {}",
            used_as.extension()
        )));
    }
    Ok(())
}

fn declared(used_as: AssetUse, grid: Option<GlyphGrid>) -> Result<DeclaredKind<'static>, ApiError> {
    Ok(match used_as {
        AssetUse::ItemTexture => DeclaredKind::Texture {
            purpose: TexturePurpose::Item,
            mcmeta: None,
        },
        AssetUse::BlockTexture => DeclaredKind::Texture {
            purpose: TexturePurpose::Block,
            mcmeta: None,
        },
        AssetUse::Texture => DeclaredKind::Texture {
            purpose: TexturePurpose::General,
            mcmeta: None,
        },
        AssetUse::Font => DeclaredKind::FontBitmap(
            grid.ok_or_else(|| invalid("A font sheet needs its grid of columns and rows"))?,
        ),
        AssetUse::Sound => DeclaredKind::Sound,
        AssetUse::Model => DeclaredKind::Model,
        AssetUse::Blockbench => DeclaredKind::Blockbench,
        AssetUse::Schematic => {
            return Err(invalid("A schematic is not part of a resource pack"));
        }
    })
}

/// One texture found inside a project, validated like an uploaded PNG.
#[derive(Clone)]
struct Embedded {
    variable: String,
    path: String,
    record: AssetRecord,
    bytes: Arc<Vec<u8>>,
}

/// Everything one registration stores, validated but not yet in the library.
#[derive(Clone)]
struct Checked {
    record: AssetRecord,
    findings: Vec<Finding>,
    textures: Vec<Embedded>,
}

impl Checked {
    fn bindings(&self) -> Vec<EmbeddedTexture> {
        self.textures
            .iter()
            .map(|t| EmbeddedTexture {
                variable: t.variable.clone(),
                path: t.path.clone(),
                hash: t.record.hash,
            })
            .collect()
    }

    /// Distinct textures; two variables may share one image.
    fn files(&self) -> BTreeMap<&str, &Embedded> {
        self.textures.iter().map(|t| (t.path.as_str(), t)).collect()
    }
}

/// Validate bytes with the existing pipeline and the model importer. The
/// pipeline publishes into `blobs`; pass the upload namespace, which the
/// sweep collects, so that a rejected file stores nothing.
fn validate(
    blobs: &atoll_store::BlobStore,
    bytes: &[u8],
    path: &str,
    used_as: AssetUse,
    grid: Option<GlyphGrid>,
) -> Result<Checked, ApiError> {
    if used_as == AssetUse::Schematic {
        let record = schematic_record(bytes)?;
        blobs.put(bytes).map_err(|_| unavailable())?;
        return Ok(Checked {
            record,
            findings: Vec::new(),
            textures: Vec::new(),
        });
    }
    let pipeline = AssetPipeline::new(blobs);
    let record = pipeline
        .ingest(bytes, declared(used_as, grid)?, &Limits::default())
        .map_err(|mut error| {
            error.message = format!("The file was rejected: {}", error.message);
            error
        })?;
    let mut checked = Checked {
        record,
        findings: Vec::new(),
        textures: Vec::new(),
    };
    if used_as != AssetUse::Blockbench {
        return Ok(checked);
    }
    let mut images = HashMap::new();
    let imported = atoll_model::import_bbmodel(bytes, |source| {
        let atoll_model::TextureSource::Embedded(png) = source else {
            return None;
        };
        let hash: atoll_content::AssetHash = BlobId::digest(png).to_string().parse().ok()?;
        images
            .entry(hash.clone())
            .or_insert_with(|| Arc::new(png.to_vec()));
        Some(hash)
    })
    .map_err(|error| {
        let mut rejected = invalid(format!("The Blockbench project was rejected: {error}"));
        rejected.details = json!({ "importer": error.to_string() });
        rejected
    })?;
    checked
        .findings
        .extend(imported.report.diagnostics.into_iter().take(64).map(|d| {
            Finding {
                code: serde_json::to_value(d.code)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "finding".into()),
                path: d.path,
            }
        }));
    let mut paths: HashMap<String, BlobId> = HashMap::new();
    for (index, texture) in imported.model.textures.into_iter().enumerate() {
        let Some(png) = texture.hash.as_ref().and_then(|hash| images.get(hash)) else {
            continue;
        };
        let rejected = |error: ApiError| {
            let mut error = error;
            error.message = format!(
                "The texture embedded at /textures/{index} was rejected: {}",
                error.message
            );
            error
        };
        let record = pipeline
            .ingest(png, declared(AssetUse::Texture, None)?, &Limits::default())
            .map_err(rejected)?;
        let mut target = texture_path(path, &texture.name, index, false);
        if paths.get(&target).is_some_and(|hash| *hash != record.hash) {
            target = texture_path(path, &texture.name, index, true);
        }
        check_path(&target, AssetUse::Texture).map_err(rejected)?;
        paths.insert(target.clone(), record.hash);
        checked.textures.push(Embedded {
            variable: texture.id,
            path: target,
            record,
            bytes: png.clone(),
        });
    }
    Ok(checked)
}

/// Check a schematic file. Whether its blocks exist is known only to the
/// server that pastes it.
pub(crate) fn schematic_record(bytes: &[u8]) -> Result<AssetRecord, ApiError> {
    if bytes.len() > Limits::default().max_bytes {
        return Err(invalid("The schematic exceeds the asset size limit"));
    }
    let schematic = Schematic::import(bytes, |_| true)
        .map_err(|error| invalid(format!("The schematic was rejected: {error}")))?;
    Ok(AssetRecord {
        hash: BlobId::digest(bytes),
        kind: AssetKind::Schematic,
        size: bytes.len() as u64,
        metadata: AssetMetadata::Schematic {
            size: schematic.size(),
            data_version: schematic.data_version(),
        },
    })
}

/// Library path of a texture embedded in the project at `model`, for example
/// `demo:textures/lantern/wood.png` for `demo:models/lantern.bbmodel`.
fn texture_path(model: &str, name: &str, index: usize, numbered: bool) -> String {
    let (namespace, file) = model.split_once(':').unwrap_or(("", model));
    let file = file.strip_suffix(".bbmodel").unwrap_or(file);
    let folder = file.strip_prefix("models/").unwrap_or(file);
    let lower = name.to_ascii_lowercase();
    let stem: String = lower
        .strip_suffix(".png")
        .unwrap_or(&lower)
        .chars()
        .take(64)
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '_' | '-' => c,
            _ => '_',
        })
        .collect();
    let stem = match (stem.is_empty(), numbered) {
        (true, _) => format!("texture_{index}"),
        // A dot cannot occur in a cleaned name, so numbered names are unique.
        (false, true) => format!("{stem}.{index}"),
        (false, false) => stem,
    };
    format!("{namespace}:textures/{folder}/{stem}.png")
}

/// Register a finished upload in the asset library.
#[derive(Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RegisterInput {
    /// Handle from the upload route or `upload.finish`.
    upload: FileUploadId,
    /// Namespaced path, for example `mynetwork:models/lantern.bbmodel`.
    path: String,
    /// What the file is meant to be.
    used_as: AssetUse,
    /// Columns and rows of a font sheet.
    #[serde(default)]
    grid: Option<GlyphGrid>,
    /// Replace an existing asset at this path, and the textures embedded in it.
    #[serde(default)]
    replace: bool,
}

struct Register;

impl Operation for Register {
    type Input = RegisterInput;
    type Output = AssetEntry;
    const NAME: &'static str = "asset.register";
    const SUMMARY: &'static str =
        "Validate an uploaded file and add it to the network's asset library";
    const DESCRIPTION: &'static str = "Checks the file for its declared use (texture, font, sound, model JSON, Blockbench project or schematic) and returns its path and hash for content to reference, with any findings. Textures embedded in a Blockbench project are stored next to it and bound to it. Set replace to overwrite the asset at that path. A rejected file stores nothing.";
    const CAPABILITY: &'static str = "content.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

struct Validated(Result<(Checked, Option<String>), ApiError>);

fn occupied(path: &str) -> ApiError {
    let mut error = ApiError::new(
        ErrorCode::Conflict,
        format!(
            "An asset already uses the path {path}. Choose another path, or set replace to overwrite it."
        ),
    );
    error.details = json!({ "path": path, "replace": true });
    error
}

fn existing(
    tx: &impl ReadTransaction,
    scope: &str,
    path: &str,
) -> atoll_store::Result<Option<atoll_store::Record<AssetEntry>>> {
    tx.get(ENTRIES, &(scope.to_owned(), path.to_owned()))
}

fn unavailable() -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Upload storage failed")
}

/// Write one entry and its index row in the registering transaction.
fn insert(
    tx: &mut WriteTx,
    scope: &str,
    index: &mut Index,
    entry: &AssetEntry,
    replace: bool,
) -> Result<(), ApiError> {
    let key = (scope.to_owned(), entry.path.clone());
    let previous = tx.get(ENTRIES, &key)?;
    if previous.is_some() && !replace {
        return Err(occupied(&entry.path));
    }
    tx.put(
        ENTRIES,
        &key,
        entry,
        previous.as_ref().map(|r| r.version).or(Some(0)),
    )?;
    if let Some(old) = index.paths.remove(&entry.path) {
        index.bytes = index.bytes.saturating_sub(old.size);
    }
    index.bytes = index.bytes.saturating_add(entry.size);
    index.paths.insert(
        entry.path.clone(),
        AssetSummary {
            path: entry.path.clone(),
            hash: entry.hash,
            kind: entry.kind,
            used_as: entry.used_as,
            size: entry.size,
        },
    );
    Ok(())
}

/// Refuse assets beyond the count or the byte quota of a library.
fn check_room(
    ctx: &Context,
    index: &Index,
    added: usize,
    replaced: u64,
    incoming: u64,
) -> Result<(), ApiError> {
    if index.paths.len().saturating_add(added) > MAX_ASSETS {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!("A network can hold at most {MAX_ASSETS} assets"),
        ));
    }
    let quota = uploads::Uploads::from_context(ctx).limits().asset_quota;
    if index
        .bytes
        .saturating_sub(replaced)
        .saturating_add(incoming)
        > quota
    {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "The asset library of this network would exceed its {} quota",
                uploads::human(quota)
            ),
        ));
    }
    Ok(())
}

/// Check that the library can take a schematic at this path. Returns the
/// version of the asset it would replace.
pub(crate) fn check_schematic(
    ctx: &Context,
    tx: &impl ReadTransaction,
    path: &str,
    record: &AssetRecord,
    replace: bool,
) -> Result<Option<u64>, ApiError> {
    check_path(path, AssetUse::Schematic)?;
    let scope = &ctx.principal.scope;
    let current = existing(tx, scope, path)?;
    if current.is_some() && !replace {
        return Err(occupied(path));
    }
    let index = tx
        .get(INDEX, scope.as_str())?
        .map(|r| r.value)
        .unwrap_or_default();
    let replaced = current.as_ref().map_or(0, |row| row.value.size);
    let added = usize::from(current.is_none());
    check_room(ctx, &index, added, replaced, record.size)?;
    Ok(current.map(|row| row.version))
}

/// Enter a schematic whose bytes are already in the shared blob store.
pub(crate) fn insert_schematic(
    ctx: &Context,
    tx: &mut WriteTx,
    path: String,
    record: &AssetRecord,
    replace: bool,
) -> Result<AssetEntry, ApiError> {
    let scope = ctx.principal.scope.as_str();
    let mut index = tx.get(INDEX, scope)?.map(|r| r.value).unwrap_or_default();
    let entry = AssetEntry {
        path,
        hash: record.hash,
        kind: record.kind,
        used_as: AssetUse::Schematic,
        size: record.size,
        metadata: record.metadata.clone(),
        findings: Vec::new(),
        textures: Vec::new(),
        file_name: None,
        registered_at: Timestamp::now(),
        registered_by: ctx.principal.id.clone(),
    };
    insert(tx, scope, &mut index, &entry, replace)?;
    tx.put(INDEX, scope, &index, None)?;
    Ok(entry)
}

/// Digest and bytes of a schematic in a scope's library.
pub fn schematic(store: &Store, scope: &str, path: &str) -> Result<(BlobId, Vec<u8>), ApiError> {
    let asset = store.read(|tx| Ok(find(tx, scope, Some(path), None)?))?;
    if asset.kind != AssetKind::Schematic {
        return Err(invalid("This asset is not a schematic"));
    }
    let bytes = store.blobs().get(asset.hash).map_err(|_| unavailable())?;
    Ok((asset.hash, bytes))
}

impl Mutation for Register {
    fn prepare(&self, ctx: &Context, input: &RegisterInput) -> Result<Context, ApiError> {
        let store = store(ctx)?;
        let validated = (|| {
            check_path(&input.path, input.used_as)?;
            let (bytes, name) = uploads::asset_bytes(&store, &ctx.principal, input.upload)?;
            let staging = store.blobs().uploads().map_err(|_| unavailable())?;
            let checked = validate(&staging, &bytes, &input.path, input.used_as, input.grid)?;
            // Only now, after validation, copy the bytes into shared storage.
            let shared = store.blobs();
            shared.put(&bytes).map_err(|_| unavailable())?;
            for texture in checked.files().values() {
                shared.put(&texture.bytes).map_err(|_| unavailable())?;
            }
            Ok((checked, name))
        })();
        Ok(ctx.clone().with_service(Validated(validated)))
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &RegisterInput,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        check_path(&input.path, input.used_as)?;
        let scope = &ctx.principal.scope;
        if !scope.starts_with("network:") {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Select a network before registering assets",
            )
            .with_guidance(crate::context::NETWORK_ADVICE));
        }
        let upload = uploads::observe(tx, &ctx.principal, input.upload)?;
        let current = existing(tx, scope, &input.path)?;
        if current.is_some() && !input.replace {
            return Err(occupied(&input.path));
        }
        let index = tx
            .get(INDEX, scope.as_str())?
            .map(|r| r.value)
            .unwrap_or_default();
        // Plans show findings before anything is stored. Never validate under
        // the write lock: an apply validated in `prepare`, before its write
        // transaction, and reuses that result here. A plan or dry run reads a
        // snapshot, which never blocks writers, and validates the bytes in the
        // upload namespace where they already are.
        let checked = match ctx.service::<Validated>() {
            Ok(Validated(result)) => result.clone()?.0,
            Err(_) => {
                let store = store(ctx)?;
                let (bytes, _) = uploads::asset_bytes(&store, &ctx.principal, input.upload)?;
                let blobs = store.blobs().uploads().map_err(|_| unavailable())?;
                validate(&blobs, &bytes, &input.path, input.used_as, input.grid)?
            }
        };
        let mut paths = vec![input.path.clone()];
        let mut added = usize::from(current.is_none());
        let mut replaced = current.as_ref().map_or(0, |row| row.value.size);
        let mut incoming = checked.record.size;
        for (path, texture) in checked.files() {
            match index.paths.get(path) {
                Some(old) if old.hash == texture.record.hash => continue,
                Some(_) if !input.replace => return Err(occupied(path)),
                Some(old) => replaced = replaced.saturating_add(old.size),
                None => added += 1,
            }
            incoming = incoming.saturating_add(texture.record.size);
            paths.push(path.to_owned());
        }
        check_room(ctx, &index, added, replaced, incoming)?;
        Ok(Preview {
            observed: json!({
                "upload": upload,
                "current": current.map(|row| row.version),
                "hash": checked.record.hash.to_string(),
                "textures": paths[1..]
                    .iter()
                    .map(|path| (path, index.paths.get(path).map(|old| old.hash.to_string())))
                    .collect::<Vec<_>>(),
            }),
            impact: Impact {
                changes: json!({
                    "path": input.path,
                    "hash": checked.record.hash.to_string(),
                    "kind": checked.record.kind,
                    "size": checked.record.size,
                    "findings": checked.findings,
                    "textures": checked.bindings(),
                }),
                resources: paths,
                warnings: checked
                    .findings
                    .iter()
                    .map(|f| format!("{} at {}", f.code, f.path))
                    .collect(),
                ..Impact::default()
            },
        })
    }

    fn apply(
        &self,
        ctx: &Context,
        input: RegisterInput,
        tx: &mut WriteTx,
    ) -> Result<AssetEntry, ApiError> {
        let (checked, name) = ctx.service::<Validated>()?.0.clone()?;
        let scope = ctx.principal.scope.clone();
        uploads::consume(tx, &ctx.principal, input.upload)?;
        let mut index = tx
            .get(INDEX, scope.as_str())?
            .map(|r| r.value)
            .unwrap_or_default();
        let entry = AssetEntry {
            path: input.path,
            hash: checked.record.hash,
            kind: checked.record.kind,
            used_as: input.used_as,
            size: checked.record.size,
            metadata: checked.record.metadata.clone(),
            findings: checked.findings.clone(),
            textures: checked.bindings(),
            file_name: name,
            registered_at: Timestamp::now(),
            registered_by: ctx.principal.id.clone(),
        };
        for (path, texture) in checked.files() {
            // The same image at the same path needs no second entry.
            if index
                .paths
                .get(path)
                .is_some_and(|old| old.hash == texture.record.hash)
            {
                continue;
            }
            let texture = AssetEntry {
                path: path.to_owned(),
                hash: texture.record.hash,
                kind: texture.record.kind,
                used_as: AssetUse::Texture,
                size: texture.record.size,
                metadata: texture.record.metadata.clone(),
                findings: Vec::new(),
                textures: Vec::new(),
                file_name: None,
                registered_at: entry.registered_at,
                registered_by: entry.registered_by.clone(),
            };
            insert(tx, &scope, &mut index, &texture, input.replace)?;
        }
        insert(tx, &scope, &mut index, &entry, input.replace)?;
        tx.put(INDEX, scope.as_str(), &index, None)?;
        Ok(entry)
    }

    fn audit_target(output: &AssetEntry, _: &Impact) -> String {
        output.hash.to_string()
    }
}

/// List or search the library.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListInput {
    /// Case-insensitive substring of the path.
    #[serde(default)]
    query: Option<String>,
    /// Only assets of this format.
    #[serde(default)]
    kind: Option<AssetKind>,
    /// At most this many rows (1 to 200, default 100).
    #[serde(default)]
    limit: Option<usize>,
}

/// One page of the library.
#[derive(Serialize, JsonSchema)]
struct AssetList {
    items: Vec<AssetSummary>,
    /// Matching assets in total.
    total: usize,
    /// Bytes registered in this network.
    bytes: u64,
    /// Asset quota of this network in bytes.
    quota: u64,
}

struct List;

impl Operation for List {
    type Input = ListInput;
    type Output = AssetList;
    const NAME: &'static str = "asset.list";
    const SUMMARY: &'static str = "List and search the network's asset library";
    const DESCRIPTION: &'static str = "Filter by a path substring and by format. Each row carries the path and hash to reference.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: ListInput) -> Result<AssetList, ApiError> {
        let store = store(ctx)?;
        let scope = ctx.principal.scope.clone();
        let quota = uploads::Uploads::from_context(ctx).limits().asset_quota;
        let limit = input.limit.unwrap_or(100).clamp(1, 200);
        let query = input.query.map(|q| q.to_lowercase());
        let index = store.read(|tx| tx.get(INDEX, scope.as_str()))?;
        let index = index.map(|r| r.value).unwrap_or_default();
        let matching: Vec<_> = index
            .paths
            .into_values()
            .filter(|a| input.kind.is_none_or(|k| a.kind == k))
            .filter(|a| query.as_ref().is_none_or(|q| a.path.contains(q.as_str())))
            .collect();
        Ok(AssetList {
            total: matching.len(),
            items: matching.into_iter().take(limit).collect(),
            bytes: index.bytes,
            quota,
        })
    }
}

/// Read one asset by path or by hash.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetInput {
    /// Namespaced path.
    #[serde(default)]
    path: Option<String>,
    /// BLAKE3 digest, 64 lowercase hex digits.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    hash: Option<BlobId>,
}

/// One asset with the content that uses it.
#[derive(Serialize, JsonSchema)]
pub struct AssetDetail {
    /// The registered asset.
    pub asset: AssetEntry,
    /// Published entries whose payload names this hash (at most 20).
    pub used_by: Vec<Value>,
}

struct Get;

impl Operation for Get {
    type Input = GetInput;
    type Output = AssetDetail;
    const NAME: &'static str = "asset.get";
    const SUMMARY: &'static str = "Read an asset's metadata and where it is used";
    const DESCRIPTION: &'static str = "Look up by path or hash. The bytes are served by GET /v1/assets/{hash} under the same scope check.";
    const CAPABILITY: &'static str = "content.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

/// Resolve one asset of the caller's scope by path or hash.
pub fn find(
    tx: &impl ReadTransaction,
    scope: &str,
    path: Option<&str>,
    hash: Option<BlobId>,
) -> Result<AssetEntry, ApiError> {
    let missing = || ApiError::new(ErrorCode::NotFound, "Asset not found in this network");
    let path = match (path, hash) {
        (Some(path), _) => path.to_owned(),
        (None, Some(hash)) => {
            tx.get(INDEX, scope)?
                .and_then(|r| r.value.paths.into_values().find(|a| a.hash == hash))
                .ok_or_else(missing)?
                .path
        }
        (None, None) => return Err(invalid("Give a path or a hash")),
    };
    let entry = existing(tx, scope, &path)?.ok_or_else(missing)?.value;
    if hash.is_some_and(|h| h != entry.hash) {
        return Err(missing());
    }
    Ok(entry)
}

impl ReadOperation for Get {
    async fn execute(&self, ctx: &Context, input: GetInput) -> Result<AssetDetail, ApiError> {
        let store = store(ctx)?;
        let scope = ctx.principal.scope.clone();
        let reader = ctx.principal.id.clone();
        let cms = crate::kraken::service(ctx).ok();
        tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let asset = privacy::for_reader(
                    find(tx, &scope, input.path.as_deref(), input.hash)?,
                    &reader,
                );
                let mut used_by = Vec::new();
                if let Some(cms) = &cms
                    && let Ok(search) = serde_json::from_value::<atoll_kraken::operations::Search>(
                        json!({ "text": asset.hash.to_string(), "limit": 20 }),
                    )
                    && let Ok(page) =
                        atoll_kraken::operations::Query::query(&search, tx, cms, None)
                    && let Ok(Value::Object(page)) = serde_json::to_value(page)
                    && let Some(Value::Array(items)) = page.get("items")
                {
                    used_by.clone_from(items);
                }
                Ok(AssetDetail { asset, used_by })
            })
            .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Asset reader stopped"))?
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Register)?;
    // A project with many embedded textures takes longer than one request.
    registry.set_budget(Register::NAME, std::time::Duration::from_secs(120));
    registry.register_read(List)?;
    registry.register_read(Get)
}
