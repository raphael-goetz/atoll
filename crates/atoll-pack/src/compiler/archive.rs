use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};

use atoll_content::{ContentId, ContentSet, Definition, SCHEMA_VERSION};
use atoll_model::RuntimeRig;
use atoll_store::BlobId;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use zip::{CompressionMethod, DateTime, System, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{Allocations, Diagnostic, DiagnosticCode, Files, TargetProfile, canonical_json};

/// Content address and exact byte length of an artifact or archive member.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Artifact {
    /// Lowercase BLAKE3 storage address.
    pub blake3: BlobId,
    /// Number of bytes before any further compression.
    pub size: u64,
}

impl Artifact {
    fn new(bytes: &[u8]) -> Self {
        Self {
            blake3: BlobId::digest(bytes),
            size: bytes.len() as u64,
        }
    }
}

/// Server-side build record. Hashes of the ZIP live outside the ZIP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PackManifest {
    /// Selected profile, capabilities and budgets.
    pub target: TargetProfile,
    /// Version of the pack generator.
    pub compiler_version: String,
    /// Version of the authored definitions.
    pub schema_version: u32,
    /// Canonical snapshot digest, including all asset bindings and tombstones.
    pub source_revision: BlobId,
    /// Per-document revision IDs derived from the canonical frozen entries.
    pub content_revisions: BTreeMap<ContentId, BlobId>,
    /// Retain this table for the next release.
    pub allocations: Allocations,
    /// Baked Blockbench display graphs, keyed by rig or furniture content ID.
    /// Each value uses the shared `atoll_model::RuntimeRig` JSON Schema.
    pub rigs: BTreeMap<ContentId, RuntimeRig>,
    /// Digest of the canonical allocation table.
    pub allocation_revision: BlobId,
    /// Sorted archive paths, with hashes of their uncompressed bytes.
    pub files: BTreeMap<String, Artifact>,
    /// Finished client ZIP.
    pub pack: Artifact,
    /// Canonical server-side definitions and mappings.
    pub registry: Artifact,
    /// Protocol delivery hash of the finished ZIP, as forty lowercase hex digits.
    pub sha1: String,
}

/// Complete, unpublished artifacts for a single target.
#[derive(Debug, PartialEq)]
pub struct CompiledPack {
    /// Resource pack ready for storage.
    pub zip: Vec<u8>,
    /// Canonical JSON of the content set, profile and mappings.
    pub registry: Vec<u8>,
    /// Verification data and retained allocations.
    pub manifest: PackManifest,
    /// Non-blocking diagnostics.
    pub warnings: Vec<Diagnostic>,
}

#[derive(Serialize, Deserialize)]
struct Registry {
    content: ContentSet,
    target: TargetProfile,
    allocations: Allocations,
    rigs: BTreeMap<ContentId, RuntimeRig>,
    compiler_version: String,
    schema_version: u32,
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>, Diagnostic> {
    canonical_json(&serde_json::to_value(value).map_err(packaging)?)
}

fn delivery_hash(bytes: &[u8]) -> String {
    hex::encode(Sha1::digest(bytes))
}

pub(super) fn packaging<E>(_: E) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::Packaging,
        "/pack",
        "Cannot encode pack data",
    )
}

fn integrity(path: &str) -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::Integrity,
        path,
        "Artifact does not match the manifest",
    )
}

fn revisions(set: &ContentSet) -> Result<BTreeMap<ContentId, BlobId>, Diagnostic> {
    set.entries
        .iter()
        .map(|entry| Ok((entry.id, BlobId::digest(&encode(entry)?))))
        .collect()
}

pub(super) fn package(
    content: &ContentSet,
    files: Files,
    target: TargetProfile,
    allocations: Allocations,
    rigs: BTreeMap<ContentId, RuntimeRig>,
    warnings: Vec<Diagnostic>,
) -> Result<CompiledPack, Diagnostic> {
    let mut snapshot = content.clone();
    snapshot.entries.sort_by_key(|entry| entry.id);
    // Selectors are sets. Preserve order in model layers, sound variants, HUDs, etc.
    for entry in &mut snapshot.entries {
        if let Definition::Block(block) = &mut entry.definition {
            block.variants.sort_by(|a, b| a.when.cmp(&b.when));
        }
    }
    let source_revision = BlobId::digest(&encode(&snapshot)?);
    let content_revisions = revisions(&snapshot)?;
    let allocation_revision = BlobId::digest(&encode(&allocations)?);
    let data = Registry {
        content: snapshot,
        target,
        allocations,
        rigs,
        compiler_version: env!("CARGO_PKG_VERSION").into(),
        schema_version: SCHEMA_VERSION,
    };
    let registry = encode(&data)?;
    let options = SimpleFileOptions::DEFAULT
        .system(System::Unix)
        .unix_permissions(0o644)
        .last_modified_time(DateTime::DEFAULT)
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6));
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let mut members = BTreeMap::new();
    for (name, bytes) in files {
        archive.start_file(&name, options).map_err(packaging)?;
        archive.write_all(&bytes).map_err(packaging)?;
        members.insert(name, Artifact::new(&bytes));
    }
    let zip = archive.finish().map_err(packaging)?.into_inner();
    let manifest = PackManifest {
        target: data.target,
        compiler_version: data.compiler_version,
        schema_version: data.schema_version,
        source_revision,
        content_revisions,
        allocations: data.allocations,
        rigs: data.rigs,
        allocation_revision,
        files: members,
        pack: Artifact::new(&zip),
        registry: Artifact::new(&registry),
        sha1: delivery_hash(&zip),
    };
    Ok(CompiledPack {
        zip,
        registry,
        manifest,
        warnings,
    })
}

impl PackManifest {
    /// Check retained artifacts against this trusted build record before promotion.
    /// The delivery hash is for the Java protocol. Storage integrity uses BLAKE3.
    pub fn verify(&self, zip: &[u8], registry: &[u8]) -> Result<(), Diagnostic> {
        if Artifact::new(zip) != self.pack || delivery_hash(zip) != self.sha1 {
            return Err(integrity("/pack"));
        }
        if Artifact::new(registry) != self.registry {
            return Err(integrity("/registry"));
        }
        let data: Registry =
            serde_json::from_slice(registry).map_err(|_| integrity("/registry"))?;
        if data.allocations != self.allocations
            || self.allocation_revision != BlobId::digest(&encode(&data.allocations)?)
        {
            return Err(integrity("/allocations"));
        }
        if data.rigs != self.rigs
            || data.target != self.target
            || data.compiler_version != self.compiler_version
            || data.schema_version != self.schema_version
            || data.target.target != data.allocations.target
            || self.source_revision != BlobId::digest(&encode(&data.content)?)
            || self.content_revisions != revisions(&data.content)?
        {
            return Err(integrity("/registry"));
        }
        let invalid = |_| integrity("/files");
        let mut archive = ZipArchive::new(Cursor::new(zip)).map_err(invalid)?;
        if archive.len() != self.files.len() {
            return Err(integrity("/files"));
        }
        let mut bytes = Vec::new();
        for (index, (name, expected)) in self.files.iter().enumerate() {
            let file = archive.by_index(index).map_err(invalid)?;
            if file.name_raw() != name.as_bytes() || file.size() != expected.size {
                return Err(integrity("/files"));
            }
            bytes.clear();
            file.take(expected.size.saturating_add(1))
                .read_to_end(&mut bytes)
                .map_err(|_| integrity("/files"))?;
            if Artifact::new(&bytes) != *expected {
                return Err(integrity("/files"));
            }
        }
        Ok(())
    }
}
