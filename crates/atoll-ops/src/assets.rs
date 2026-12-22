//! The asset library of a network: validated files registered under a
//! namespaced path, referenced by content as `AssetRef { path, hash }`.
//!
//! Registration consumes a finished upload, validates it with the pack's
//! [`AssetPipeline`] for its declared kind and only then copies the bytes into
//! the shared blob store. A rejected file names what is wrong and stores
//! nothing. Library hashes of a scope are the only blobs, besides a release's
//! own artifacts, that the pack build may read for that scope.

use std::collections::{BTreeMap, HashSet};

use atoll_content::Key;
use atoll_pack::assets::{
    AssetKind, AssetMetadata, AssetPipeline, AssetRecord, DeclaredKind, GlyphGrid, Limits,
    TexturePurpose,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, Timestamp};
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
}

impl AssetUse {
    fn extension(self) -> &'static str {
        match self {
            Self::ItemTexture | Self::BlockTexture | Self::Texture | Self::Font => ".png",
            Self::Sound => ".ogg",
            Self::Model => ".json",
            Self::Blockbench => ".bbmodel",
        }
    }

    /// Guess the use from a file name, for clients that only have a file.
    pub fn from_name(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        Some(if lower.ends_with(".bbmodel") {
            Self::Blockbench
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
    /// JSON Pointer or field inside the file, if any.
    pub path: String,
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

/// Path and digest of every asset in a scope, for pack compilation.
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
                .map(|a| (a.path, a.hash))
                .collect()
        })
        .unwrap_or_default())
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

fn store(ctx: &Context) -> Result<Store, ApiError> {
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
    })
}

/// Validate bytes with the existing pipeline and the model importer. The
/// pipeline publishes into `blobs`; pass the upload namespace to validate
/// without storing anything new.
fn validate(
    blobs: &atoll_store::BlobStore,
    bytes: &[u8],
    used_as: AssetUse,
    grid: Option<GlyphGrid>,
) -> Result<(AssetRecord, Vec<Finding>), ApiError> {
    let record = AssetPipeline::new(blobs)
        .ingest(bytes, declared(used_as, grid)?, &Limits::default())
        .map_err(|mut error| {
            error.message = format!("The file was rejected: {}", error.message);
            error
        })?;
    let mut findings = Vec::new();
    if used_as == AssetUse::Blockbench {
        let imported = atoll_model::import_bbmodel(bytes, |_| None).map_err(|error| {
            let mut rejected = invalid(format!("The Blockbench project was rejected: {error}"));
            rejected.details = json!({ "importer": error.to_string() });
            rejected
        })?;
        findings.extend(imported.report.diagnostics.into_iter().take(64).map(|d| {
            Finding {
                code: serde_json::to_value(d.code)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "finding".into()),
                path: d.path,
            }
        }));
    }
    Ok((record, findings))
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
    /// Replace an existing asset at this path.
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
    const DESCRIPTION: &'static str = "Checks the file for its declared use (texture, font, sound, model JSON or Blockbench project) and returns its path and hash for content to reference, with any findings. A rejected file stores nothing.";
    const CAPABILITY: &'static str = "content.write";
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

struct Validated(Result<(AssetRecord, Vec<Finding>, Option<String>), ApiError>);

fn existing(
    tx: &impl ReadTransaction,
    scope: &str,
    path: &str,
) -> atoll_store::Result<Option<atoll_store::Record<AssetEntry>>> {
    tx.get(ENTRIES, &(scope.to_owned(), path.to_owned()))
}

impl Mutation for Register {
    fn prepare(&self, ctx: &Context, input: &RegisterInput) -> Result<Context, ApiError> {
        let store = store(ctx)?;
        let validated = (|| {
            check_path(&input.path, input.used_as)?;
            let (bytes, name) = uploads::asset_bytes(&store, &ctx.principal, input.upload)?;
            // Only now, after validation, copy the bytes into shared storage.
            let (record, findings) = validate(store.blobs(), &bytes, input.used_as, input.grid)?;
            Ok((record, findings, name))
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
            ));
        }
        let upload = uploads::observe(tx, &ctx.principal, input.upload)?;
        let current = existing(tx, scope, &input.path)?;
        if current.is_some() && !input.replace {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "An asset already uses this path. Choose another path or replace it.",
            ));
        }
        let index = tx
            .get(INDEX, scope.as_str())?
            .map(|r| r.value)
            .unwrap_or_default();
        if current.is_none() && index.paths.len() >= MAX_ASSETS {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                format!("A network can hold at most {MAX_ASSETS} assets"),
            ));
        }
        // Plans show findings before anything is stored. Never validate under
        // the write lock: an apply validated in `prepare`, before its write
        // transaction, and reuses that result here. A plan or dry run reads a
        // snapshot, which never blocks writers, and validates the bytes in the
        // upload namespace where they already are.
        let (record, findings) = match ctx.service::<Validated>() {
            Ok(Validated(result)) => {
                let (record, findings, _) = result.clone()?;
                (record, findings)
            }
            Err(_) => {
                let store = store(ctx)?;
                let (bytes, _) = uploads::asset_bytes(&store, &ctx.principal, input.upload)?;
                let blobs = store
                    .blobs()
                    .uploads()
                    .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Upload storage failed"))?;
                validate(&blobs, &bytes, input.used_as, input.grid)?
            }
        };
        let replaced = current.as_ref().map_or(0, |row| row.value.size);
        let quota = uploads::Uploads::from_context(ctx).limits().asset_quota;
        if index
            .bytes
            .saturating_sub(replaced)
            .saturating_add(record.size)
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
        Ok(Preview {
            observed: json!({
                "upload": upload,
                "current": current.map(|row| row.version),
                "hash": record.hash.to_string(),
            }),
            impact: Impact {
                changes: json!({
                    "path": input.path,
                    "hash": record.hash.to_string(),
                    "kind": record.kind,
                    "size": record.size,
                    "findings": findings,
                }),
                resources: vec![input.path.clone()],
                warnings: findings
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
        let (record, findings, name) = ctx.service::<Validated>()?.0.clone()?;
        let scope = ctx.principal.scope.clone();
        uploads::consume(tx, &ctx.principal, input.upload)?;
        let entry = AssetEntry {
            path: input.path.clone(),
            hash: record.hash,
            kind: record.kind,
            used_as: input.used_as,
            size: record.size,
            metadata: record.metadata,
            findings,
            file_name: name,
            registered_at: Timestamp::now(),
            registered_by: ctx.principal.id.clone(),
        };
        let key = (scope.clone(), input.path.clone());
        let previous = tx.get(ENTRIES, &key)?;
        if previous.is_some() && !input.replace {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "An asset already uses this path",
            ));
        }
        tx.put(
            ENTRIES,
            &key,
            &entry,
            previous.as_ref().map(|r| r.version).or(Some(0)),
        )?;
        let mut index = tx
            .get(INDEX, scope.as_str())?
            .map(|r| r.value)
            .unwrap_or_default();
        if let Some(old) = index.paths.remove(&input.path) {
            index.bytes = index.bytes.saturating_sub(old.size);
        }
        index.bytes = index.bytes.saturating_add(entry.size);
        index.paths.insert(
            input.path,
            AssetSummary {
                path: entry.path.clone(),
                hash: entry.hash,
                kind: entry.kind,
                used_as: entry.used_as,
                size: entry.size,
            },
        );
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
        let cms = crate::kraken::service(ctx).ok();
        tokio::task::spawn_blocking(move || {
            store.read(|tx| {
                let asset = find(tx, &scope, input.path.as_deref(), input.hash)?;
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
    registry.register_read(List)?;
    registry.register_read(Get)
}
