use std::collections::BTreeMap;

use atoll_content::{ContentId, ContentSet};
use atoll_store::BlobId;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{
    super::{Artifact, Target, archive, canonical_json},
    BedrockAllocations, BedrockIndex, Builder, Diagnostic, DiagnosticCode, Files, validate,
};

/// Pinned resources for a connection. Changes to gameplay alone keep the UUID.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BedrockManifest {
    /// Frozen inputs shared with the Java registry, including gameplay data.
    pub source_revision: BlobId,
    /// Identifier inside the resource pack's manifest and in the offer.
    pub uuid: Uuid,
    /// SHA-256 of the entire ZIP for game-port delivery.
    pub sha256: [u8; 32],
    /// Verified ZIP and member addresses.
    pub pack: Artifact,
    /// Uncompressed files, ordered by archive path.
    pub files: BTreeMap<String, Artifact>,
    /// Canonical, private JSON artifact for the server.
    pub index: Artifact,
    /// Retained assignments for subsequent builds, including tombstones.
    pub allocations: BedrockAllocations,
    /// Differences to show on both draft and published content checks.
    pub warnings: BTreeMap<ContentId, Vec<String>>,
}

/// Bedrock's version string paired with the content-derived UUID.
pub const VERSION: &str = "1.0.0";

/// The public download and its private companion. Never send the index as a ZIP member.
#[derive(Debug, PartialEq, Eq)]
pub struct BedrockPack {
    /// Resource ZIP, also suitable for a local mcpack import.
    pub zip: Vec<u8>,
    /// Names, numbers and server registrations.
    pub index: BedrockIndex,
}

fn invalid() -> Diagnostic {
    Diagnostic::error(
        DiagnosticCode::Integrity,
        "/bedrock",
        "The Bedrock pack and its index do not match.",
    )
}

pub(super) fn safe(path: &str) -> bool {
    path.len() <= 80
        && path.split('/').all(|segment| {
            let base = segment.split('.').next().unwrap_or_default();
            !base.is_empty()
                && !segment.ends_with('.')
                && !matches!(base, "con" | "prn" | "aux" | "nul")
                && !(base.len() == 4
                    && (base.starts_with("com") || base.starts_with("lpt"))
                    && base.as_bytes()[3].is_ascii_digit())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
        })
}

// Exclude both the private index and the manifest's own identity. Hash the
// manifest template too, so changing the version or pack type changes the ID.
fn identity(files: &Files) -> Result<(Uuid, Vec<u8>), Diagnostic> {
    let mut manifest = serde_json::json!({
        "format_version":2,
        "header":{"name":"Atoll","description":"Atoll resources",
            "version":[1,0,0],"min_engine_version":[1,26,70]},
        "modules":[{"type":"resources","version":[1,0,0]}]
    });
    let mut hash = Sha256::new();
    hash.update(canonical_json(&manifest)?);
    for (path, bytes) in files {
        if path != "manifest.json" {
            hash.update([path.len() as u8]);
            hash.update(path.as_bytes());
            hash.update(Sha256::digest(bytes));
        }
    }
    let digest: [u8; 32] = hash.finalize().into();
    let uuid = |start: usize| {
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&digest[start..start + 16]);
        uuid::Builder::from_custom_bytes(bytes).into_uuid()
    };
    let id = uuid(0);
    manifest["header"]["uuid"] = id.to_string().into();
    manifest["modules"][0]["uuid"] = uuid(16).to_string().into();
    Ok((id, canonical_json(&manifest)?))
}

impl Builder<'_> {
    pub(in crate::compiler) fn finish(
        mut self,
        allocations: BedrockAllocations,
        source_revision: BlobId,
    ) -> Result<(BedrockPack, BedrockManifest), Diagnostic> {
        let (uuid, bytes) = identity(&self.files)?;
        self.put("manifest.json".into(), bytes)?;
        let (zip, files) = archive::write_zip(self.files)?;
        let meta = BedrockManifest {
            source_revision,
            uuid,
            files,
            allocations,
            warnings: self.warnings,
            pack: Artifact::new(&zip),
            sha256: Sha256::digest(&zip).into(),
            index: Artifact::new(&archive::encode(&self.index)?),
        };
        Ok((
            BedrockPack {
                zip,
                index: self.index,
            },
            meta,
        ))
    }
}

impl BedrockPack {
    /// The exact bytes to store privately under the manifest's index address.
    pub fn index_bytes(&self) -> Result<Vec<u8>, Diagnostic> {
        archive::encode(&self.index)
    }

    /// Reopen bounded members, resolve references, and bind the server table
    /// to the same source IDs and retained assignments as the build record.
    pub fn verify(&self, meta: &BedrockManifest, content: &ContentSet) -> Result<(), Diagnostic> {
        let limits = Target::Java26_4_1.profile();
        let size = meta
            .files
            .values()
            .try_fold(0u64, |sum, file| sum.checked_add(file.size));
        if meta.files.len() > limits.max_files
            || size.is_none_or(|n| n > limits.max_bytes)
            || meta.files.keys().any(|name| !safe(name))
            || Artifact::new(&self.zip) != meta.pack
            || <[u8; 32]>::from(Sha256::digest(&self.zip)) != meta.sha256
            || Artifact::new(&self.index_bytes()?) != meta.index
        {
            return Err(invalid());
        }
        let (reserved, expected) = meta.allocations.plan(content)?;
        if reserved != meta.allocations
            || expected.entries != self.index.entries
            || expected.pictures != self.index.pictures
        {
            return Err(invalid());
        }
        let mut files = Files::new();
        archive::verify_members(&self.zip, &meta.files, |name, data| {
            files.insert(name.to_owned(), std::mem::take(data));
        })?;
        let (id, manifest) = identity(&files)?;
        if id != meta.uuid || files.get("manifest.json") != Some(&manifest) {
            return Err(invalid());
        }
        validate::references(&files, &self.index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_paths_reject_unsafe_segments_and_long_names() {
        for name in [
            "", "/a", "a/", "a//b", "../a", "a/..", "A", "con.txt", "a/nul", "com1.png", "a.",
            "a:b", "a\\b", "é",
        ] {
            assert!(!safe(name), "{name}");
        }
        assert!(!safe(&"a".repeat(81)));
        assert!(safe(&"a".repeat(80)));
        assert!(safe("textures/entity/rig_1.png"));
    }
}
