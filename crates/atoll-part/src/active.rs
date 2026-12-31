//! An immutable network snapshot. Descriptions are indexed once. A consumer
//! opens a component or asset by its checked name only when needed.
use crate::{
    Checked, Contribution, Documents, Lock, Manifest, Problem, Resolution, authority::Names,
    documents::validate, recipe::Signature,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

type ReadBlob = dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync;

/// One active provider. Grants are ceilings. The host must also check live
/// authority in the transaction that consumes an effect.
pub struct ActivePart {
    /// Checked declarations, including service and game function signatures.
    pub manifest: Manifest,
    /// Checked types, facts, operations, pages and recipes by public name.
    pub documents: Documents,
    /// Exact files and transitive pins.
    pub lock: Lock,
    /// Rights granted to this release at installation.
    pub grants: BTreeSet<String>,
    read: Arc<ReadBlob>,
}

impl ActivePart {
    /// Return the exact checked bytes. Refuse unlisted, missing or corrupt files.
    pub fn file(&self, path: &str) -> Result<Vec<u8>, Problem> {
        let missing = || Problem::new(path, 1, "Restore the checked file for this part");
        let digest = self.lock.files.get(path).ok_or_else(missing)?;
        let bytes = (self.read)(digest).ok_or_else(missing)?;
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            return Err(missing());
        }
        Ok(bytes)
    }
}

/// A whole generation of enabled parts. Clone cheaply for an in-flight call.
#[derive(Clone)]
pub struct ActiveSet(Arc<Index>);

struct Index {
    generation: u64,
    resolution: Resolution,
    parts: BTreeMap<String, ActivePart>,
}

impl ActiveSet {
    /// Load test fixtures in any order, with all requested rights. Capture
    /// bytes during inspection so edits after loading cannot change a call.
    /// Hosts should use their durable index and explicitly approved grants.
    pub fn from_folders(generation: u64, folders: &[PathBuf]) -> Result<Self, Vec<Problem>> {
        let mut files = BTreeMap::new();
        let mut headers = Vec::new();
        for folder in folders {
            let manifest = crate::folder::read_header(folder)?;
            files.insert(manifest.id.clone(), folder);
            headers.push(manifest);
        }
        let mut checked = Vec::new();
        let mut grants = BTreeMap::new();
        let mut blobs = BTreeMap::new();
        for id in crate::resolve(&headers)?.order {
            let part = crate::folder::capture(files[&id], &checked, &mut blobs)?;
            if part.lock.id != id {
                return Err(vec![Problem::manifest(
                    1,
                    format!("The folder for {id} changed"),
                )]);
            }
            grants.insert(id, part.manifest.rights.clone());
            checked.push(part);
        }
        Self::from_checked(generation, checked, &grants, move |digest| {
            blobs.get(digest).cloned()
        })
    }
    /// Assemble successive checks in dependency order. A grant can only
    /// narrow a manifest's request. The reader takes a BLAKE3 digest.
    pub fn from_checked(
        generation: u64,
        checked: Vec<Checked>,
        grants: &BTreeMap<String, BTreeSet<String>>,
        read: impl Fn(&str) -> Option<Vec<u8>> + Send + Sync + 'static,
    ) -> Result<Self, Vec<Problem>> {
        let manifests = checked.iter().map(|p| &p.manifest).collect::<Vec<_>>();
        let resolution = crate::resolve::for_parts(&manifests)?;
        let read: Arc<ReadBlob> = Arc::new(read);
        let mut parts = BTreeMap::new();
        for part in checked {
            let id = part.lock.id.clone();
            for pin in part.lock.dependencies.values() {
                let provider: Option<&ActivePart> = parts.get(&pin.provider);
                if provider
                    .and_then(|p| serde_json::to_vec(&p.lock).ok())
                    .is_none_or(|lock| blake3::hash(&lock).to_hex().as_str() != pin.digest)
                {
                    return Err(vec![Problem::manifest(
                        1,
                        format!("Check {id} with the installed version of {}", pin.provider),
                    )]);
                }
            }
            let mut rights = grants.get(&id).cloned().unwrap_or_default();
            rights.retain(|right| part.manifest.rights.contains(right));
            parts.insert(
                id,
                ActivePart {
                    manifest: part.draft.manifest,
                    documents: part.draft.documents,
                    lock: part.lock,
                    grants: rights,
                    read: read.clone(),
                },
            );
        }
        Ok(Self(Arc::new(Index {
            generation,
            resolution,
            parts,
        })))
    }

    /// Compare this with the network generation before accepting a write.
    pub fn generation(&self) -> u64 {
        self.0.generation
    }

    /// Exact providers, startup order and selected recipe step bindings.
    pub fn resolution(&self) -> &Resolution {
        &self.0.resolution
    }

    /// Enabled providers in dependency order.
    pub fn parts(&self) -> impl Iterator<Item = &ActivePart> {
        self.0
            .resolution
            .order
            .iter()
            .filter_map(|id| self.part(id))
    }

    /// Find a part by permanent ID, including a declared stand-in.
    pub fn part(&self, id: &str) -> Option<&ActivePart> {
        let id = self
            .0
            .resolution
            .providers
            .get(id)
            .map_or(id, String::as_str);
        self.0.parts.get(id)
    }

    /// A part and its direct dependencies, which it takes names from.
    fn known<'a>(&'a self, part: &'a ActivePart) -> impl Iterator<Item = &'a ActivePart> {
        let direct = part.manifest.require.iter();
        std::iter::once(part).chain(direct.filter_map(|(_, dep)| self.part(&dep.id)))
    }

    /// Whether a click with this word on an entry of this type can start the
    /// recipes of the part. The part itself or a direct dependency has to
    /// declare the word for that type. Without the type, a part would also
    /// hear a click for another part that only uses the same word.
    pub fn hears(&self, part: &ActivePart, word: &str, entry: &str) -> bool {
        let mut words = self.known(part).flat_map(|part| &part.manifest.words);
        words.any(|(_, own)| own.name == word && own.entry == entry)
    }

    /// Every step that a recipe of this part can use, with its ports. These
    /// are the functions, facts and inner recipes of the part and its direct
    /// dependencies, and the host's actions, all within its granted rights.
    pub fn steps(&self, part: &ActivePart) -> BTreeMap<String, Signature> {
        let owners = self
            .known(part)
            .map(|part| (&part.manifest, &part.documents));
        let mut steps = validate::steps(owners, &part.grants);
        let names = Names::new(self.parts().map(|p| (&p.manifest, &p.documents)));
        steps.retain(|step, _| {
            let refusal = names.refusal(&part.manifest.id, &part.grants, step);
            refusal.is_none()
        });
        steps
    }

    /// The ports of one step. A consumer can put its own recipe in place of
    /// a step, so the owner is not always among the dependencies.
    pub fn step(&self, id: &str) -> Option<Signature> {
        validate::step(self.parts().map(|p| (&p.manifest, &p.documents)), id)
    }

    /// Find an export together with its owner, file pin and granted rights.
    pub fn contribution(&self, id: &str) -> Option<(&ActivePart, &Contribution)> {
        self.parts().find_map(|part| {
            let (_, item) = part
                .manifest
                .provide
                .iter()
                .find(|(_, item)| item.id == id)?;
            Some((part, item))
        })
    }
}
