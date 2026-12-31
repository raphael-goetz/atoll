//! Stage the pack files of one authorized set of parts. Installation selects
//! the files. Review pins them with the other inputs of the release. A build
//! reads only these pins, even if a part has changed or gone away since.

use std::collections::BTreeMap;

use atoll_content::Key;
use atoll_store::{BlobId, BlobStore, ReadTransaction, Table, WriteTransaction};
use atoll_types::{ApiError, ErrorCode, NetworkId};

use crate::compiler::{Overlay, Target};

type Files = BTreeMap<String, BlobId>;
pub(crate) const PART_FILES: Table<NetworkId, Files> = Table::new("packs.part_files", 1);

// Library assets use namespace:path. A slash here keeps contributions out of
// the set of blobs a model or another user-authored entry can select by key.
const PREFIX: &str = "part/";

/// Whether a release file binding names an overlay contributed by a part.
pub fn is_part_file(binding: &str) -> bool {
    binding.starts_with(PREFIX)
}

/// Only the origin, target and digest stay in memory between builds.
pub struct PartAssets {
    network: NetworkId,
    files: Files,
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn check_target(origin: &str, target: &str) -> Result<(), ApiError> {
    if !target.contains('/') || target.replacen('/', ":", 1).parse::<Key>().is_err() {
        return Err(invalid(format!(
            "{origin} needs a lowercase pack path starting with its namespace"
        )));
    }
    Ok(())
}

impl PartAssets {
    /// Validate the prospective pack without writing any files.
    #[cfg(unix)]
    pub fn planned<'a>(
        checked: impl IntoIterator<Item = (&'a atoll_part::Manifest, &'a atoll_part::Lock)>,
        read: impl FnMut(&str, &str) -> Result<Vec<u8>, ApiError>,
    ) -> Result<BTreeMap<String, BlobId>, ApiError> {
        Self::checked_files(None, checked, read)
    }

    /// All file pins verified while staging this generation.
    pub fn files(&self) -> &BTreeMap<String, BlobId> {
        &self.files
    }

    /// Carry over the files of parts that this set had to do without.
    pub fn keep(&mut self, files: BTreeMap<String, BlobId>) {
        self.files.extend(files);
    }

    /// Stage only declared pack files from the complete, authorized set.
    /// The reader receives a part ID and its relative file name. Use the
    /// installer's checked bytes. A file that no longer matches fails the set.
    /// The caller retains all staged digests until publication or abandonment.
    #[cfg(unix)]
    pub fn stage<'a>(
        network: NetworkId,
        blobs: &BlobStore,
        checked: impl IntoIterator<Item = (&'a atoll_part::Manifest, &'a atoll_part::Lock)>,
        read: impl FnMut(&str, &str) -> Result<Vec<u8>, ApiError>,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            network,
            files: Self::checked_files(Some(blobs), checked, read)?,
        })
    }

    #[cfg(unix)]
    fn checked_files<'a>(
        blobs: Option<&BlobStore>,
        checked: impl IntoIterator<Item = (&'a atoll_part::Manifest, &'a atoll_part::Lock)>,
        mut read: impl FnMut(&str, &str) -> Result<Vec<u8>, ApiError>,
    ) -> Result<Files, ApiError> {
        use crate::assets::{AssetPipeline, DeclaredKind, Limits, TexturePurpose, json};

        let mut files = Files::new();
        let mut owners = BTreeMap::new();
        let limits = Limits::default();
        let profile = Target::Java26_4_1.profile();
        let mut remaining = profile.max_bytes;
        for (manifest, lock) in checked {
            let origin = &manifest.id;
            for (_, item) in &manifest.provide {
                let atoll_part::Kind::Pack { target } = &item.kind else {
                    continue;
                };
                check_target(origin, target)?;
                if let Some(other) = owners.insert(target, origin) {
                    return Err(invalid(format!(
                        "{other} and {origin} both supply {target}. Choose a different pack path"
                    )));
                }
                let bytes = read(origin, &item.file)?;
                if files.len() >= profile.max_files || bytes.len() as u64 > remaining {
                    return Err(invalid(format!(
                        "The files from parts exceed the pack limit at {origin} / {target}"
                    )));
                }
                remaining -= bytes.len() as u64;
                let digest = BlobId::digest(&bytes);
                if lock.files.get(&item.file) != Some(&digest.to_string()) {
                    return Err(invalid(format!(
                        "{origin} changed {}. Check the part again",
                        item.file
                    )));
                }
                let kind = if target.ends_with(".png") {
                    Some(DeclaredKind::Texture {
                        purpose: TexturePurpose::General,
                        mcmeta: None,
                    })
                } else if target.ends_with(".ogg") {
                    Some(DeclaredKind::Sound)
                } else {
                    None
                };
                let source = |error: ApiError| {
                    ApiError::new(
                        error.code,
                        format!("{origin} / {target} — {}", error.message),
                    )
                };
                if let Some(kind) = kind {
                    AssetPipeline::validate(&bytes, kind, &limits).map_err(source)?;
                } else if target.ends_with(".json") || target.ends_with(".mcmeta") {
                    json::parse(&bytes, &limits, limits.max_json_nodes).map_err(source)?;
                }
                if let Some(blobs) = blobs {
                    blobs.put(&bytes).map_err(atoll_store::Error::from)?;
                }
                files.insert(format!("{PREFIX}{origin}/{target}"), digest);
            }
        }
        Ok(files)
    }

    /// Replace the index under the installer's generation check and audit in
    /// the same transaction as the rest of the active set. Installing an empty
    /// set removes prior contributions on the next reviewed release.
    pub fn install(&self, tx: &mut impl WriteTransaction) -> atoll_store::Result<()> {
        tx.put(PART_FILES, &self.network, &self.files, None)?;
        Ok(())
    }

    /// Pack bindings for a draft in one authorized network. For candidates
    /// and releases always use the bindings already frozen in the manifest.
    pub fn active(
        tx: &impl ReadTransaction,
        network: NetworkId,
    ) -> atoll_store::Result<BTreeMap<String, BlobId>> {
        Ok(tx
            .get(PART_FILES, &network)?
            .map(|row| row.value)
            .unwrap_or_default())
    }
}

/// Expand the part bindings of a trusted candidate or retained release into
/// a strict overlay. Always recheck the bytes, including on an offline build.
/// Ordinary asset bindings are ignored.
pub fn overlay(
    blobs: &BlobStore,
    target: Target,
    bindings: &BTreeMap<String, BlobId>,
) -> Result<Overlay, ApiError> {
    let mut layer = Overlay::default();
    let profile = target.profile();
    let mut remaining = profile.max_bytes;
    for (name, &id) in bindings {
        let Some(file) = name.strip_prefix(PREFIX) else {
            continue;
        };
        let (origin, path) = file
            .split_once('/')
            .ok_or_else(|| invalid("Missing part pack path"))?;
        check_target(origin, path)?;
        let unavailable = || {
            ApiError::new(
                ErrorCode::Unavailable,
                format!(
                    "The file {path} from {origin} is missing or changed. Restore the checked file"
                ),
            )
        };
        let bytes = blobs.get(id).map_err(|_| unavailable())?;
        if BlobId::digest(&bytes) != id {
            return Err(unavailable());
        }
        if layer.files.len() >= profile.max_files || bytes.len() as u64 > remaining {
            return Err(invalid(format!(
                "The files from parts exceed the pack limit at {name}"
            )));
        }
        remaining -= bytes.len() as u64;
        if layer
            .files
            .insert(format!("assets/{path}"), bytes)
            .is_some()
        {
            return Err(invalid(format!(
                "Two parts supply {path}. Choose a different pack path"
            )));
        }
    }
    Ok(layer)
}

#[cfg(all(test, unix))]
mod tests {
    use std::{fs, path::Path};

    use crate::compiler::{CompileOptions, compile};
    use atoll_content::ContentSet;
    use atoll_store::{Storage, Store};

    use super::*;

    #[test]
    fn only_checked_pack_files_are_pinned_scoped_and_compiled()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let part = atoll_part::check(&root).unwrap();
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let blobs = store.blobs();
        let network = NetworkId::generate();
        let read = |owner: &str, path: &str| {
            assert_eq!(owner, part.manifest.id);
            assert_eq!(path, "pack/en_us.json");
            Ok(fs::read(root.join(path)).unwrap())
        };
        let staged = PartAssets::stage(network, blobs, [(&part.manifest, &part.lock)], read)?;
        let aborted: atoll_store::Result<()> = store.write(|tx| {
            staged.install(tx)?;
            Err(invalid("Cancel installation").into())
        });
        assert!(aborted.is_err());
        assert!(store.read(|tx| PartAssets::active(tx, network))?.is_empty());
        store.write(|tx| staged.install(tx))?;
        assert!(
            store
                .read(|tx| PartAssets::active(tx, NetworkId::generate()))?
                .is_empty()
        );
        let bindings = store.read(|tx| PartAssets::active(tx, network))?;
        assert_eq!(bindings.len(), 1);
        let name = "part/trail.beacon_quests/trail/lang/en_us.json";
        assert_eq!(
            bindings[name],
            BlobId::digest(&fs::read(root.join("pack/en_us.json"))?)
        );
        let target = Target::Java26_4_1;
        assert!(
            store
                .read(crate::host::retained_blobs)?
                .contains(&bindings[name])
        );
        let layer = overlay(blobs, target, &bindings)?;
        let mut options = CompileOptions::new(target);
        options.overlays = std::slice::from_ref(&layer);
        let pack = compile(&ContentSet::default(), blobs, options)?;
        pack.verify()?;
        let path = "assets/trail/lang/en_us.json";
        assert!(pack.manifest.files.contains_key(path));
        assert_eq!(layer.files.len(), 1);
        assert!(
            PartAssets::stage(network, blobs, [(&part.manifest, &part.lock); 2], read).is_err()
        );
        assert!(
            PartAssets::stage(network, blobs, [(&part.manifest, &part.lock)], |_, _| Ok(
                b"{}".to_vec()
            ))
            .is_err()
        );
        let missing = BTreeMap::from([(name.to_owned(), BlobId::digest(b"absent"))]);
        assert_eq!(
            overlay(blobs, target, &missing).unwrap_err().code,
            ErrorCode::Unavailable
        );
        Ok(())
    }

    #[test]
    fn an_overlay_cannot_escape_assets_or_claim_another_parts_target()
    -> Result<(), Box<dyn std::error::Error>> {
        let data = tempfile::tempdir()?;
        let blobs = BlobStore::open(data.path())?;
        let id = blobs.put(b"{}")?;
        for malicious in [
            "part/a/../escape",
            "part/a/demo/../escape",
            "part/a/demo/shadows.json",
        ] {
            let bindings = BTreeMap::from([
                ("part/b/demo/shadows.json".to_owned(), id),
                (malicious.to_owned(), id),
            ]);
            assert_eq!(
                overlay(&blobs, Target::Java26_4_1, &bindings)
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidInput
            );
        }
        Ok(())
    }
}
