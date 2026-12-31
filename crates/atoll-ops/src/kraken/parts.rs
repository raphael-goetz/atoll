//! Prepare once outside the writer. Commit all content contributions
//! together with the generation that authorized them.

use atoll_kraken::{Draft, Kraken, history::Attribution, part_texts::PartTexts, parts::PartTypes};
use atoll_pack::parts::PartAssets;
use atoll_part::ActiveSet;
use atoll_store::{BlobId, BlobStore, ReadTransaction, WriteTx};
use atoll_types::{ApiError, NetworkId};
use std::collections::{BTreeMap, BTreeSet};

/// Short-lived inputs for a single authorized change of the active set.
pub struct PartContent {
    pub(crate) types: PartTypes,
    pub(crate) texts: BTreeMap<String, PartTexts>,
    assets: Option<PartAssets>,
    files: BTreeMap<String, BlobId>,
    network: NetworkId,
}

impl PartContent {
    /// Stage only enabled providers, using the exact bytes selected by
    /// the resolver. The caller retains the file pins through commit.
    pub fn prepare(
        network: NetworkId,
        origin: &str,
        blobs: Option<&BlobStore>,
        active: &ActiveSet,
    ) -> Result<Self, ApiError> {
        Self::prepare_many(network, [origin], blobs, active)
    }

    pub(crate) fn prepare_many<'a>(
        network: NetworkId,
        origins: impl IntoIterator<Item = &'a str>,
        blobs: Option<&BlobStore>,
        active: &ActiveSet,
    ) -> Result<Self, ApiError> {
        let types = PartTypes::prepare(active.parts().map(|p| (&p.manifest, &p.documents)))?;
        let files = || active.parts().map(|p| (&p.manifest, &p.lock));
        let read = |id: &str, path: &str| {
            active
                .part(id)
                .and_then(|part| part.file(path).ok())
                .ok_or_else(crate::parts::damaged)
        };
        let mut texts = BTreeMap::new();
        for origin in origins {
            texts.insert(
                origin.to_owned(),
                PartTexts::prepare(network, origin, files(), read)?,
            );
        }
        let assets = blobs
            .map(|blobs| PartAssets::stage(network, blobs, files(), read))
            .transpose()?;
        let files = match &assets {
            Some(staged) => staged.files().clone(),
            None => PartAssets::planned(files(), read)?,
        };
        Ok(Self {
            types,
            texts,
            assets,
            files,
            network,
        })
    }

    /// Leave what these parts contribute as it is. They are switched on and
    /// come back once their problem is solved, without another switch.
    pub(crate) fn keep(
        &mut self,
        tx: &impl ReadTransaction,
        parts: &BTreeSet<String>,
    ) -> Result<(), ApiError> {
        self.types.keep(tx, self.network, parts)?;
        let mut files = PartAssets::active(tx, self.network)?;
        files.retain(|name, _| binding(name).is_some_and(|(origin, _)| parts.contains(origin)));
        if let Some(assets) = &mut self.assets {
            assets.keep(files.clone());
        }
        self.files.extend(files);
        Ok(())
    }

    pub(crate) fn file_changes(
        &self,
        tx: &impl ReadTransaction,
    ) -> Result<BTreeSet<String>, ApiError> {
        let active = PartAssets::active(tx, self.network)?;
        let published = atoll_kraken::parts::published_files(tx, self.network)?;
        check_publication_order(&published, &self.files)?;
        let mut changed = BTreeSet::new();
        for (origin, texts) in &self.texts {
            // A discarded draft did not change the release. Preserve an
            // existing review if its own selected files have not changed.
            let current = if texts.open_import(tx)?.is_some() {
                &active
            } else {
                &published
            };
            let prefix = format!("part/{origin}/");
            if current
                .iter()
                .filter(|(name, _)| name.starts_with(&prefix))
                .ne(self
                    .files
                    .iter()
                    .filter(|(name, _)| name.starts_with(&prefix)))
            {
                changed.insert(origin.clone());
            }
        }
        Ok(changed)
    }

    /// After rechecking the installer's generation and rights, apply all
    /// contributions in its transaction. Propagate any error to abort the
    /// whole change.
    /// New translations await the usual draft review and publication.
    pub fn install(
        &self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
    ) -> Result<Option<Draft>, ApiError> {
        Ok(self.install_many(tx, cms, who, None)?.into_values().next())
    }

    pub(crate) fn install_many(
        &self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        content_author: Option<atoll_types::AccountId>,
    ) -> Result<BTreeMap<String, Draft>, ApiError> {
        self.types.install(tx, cms, who.clone())?;
        let mut drafts = BTreeMap::new();
        let changed = self.file_changes(tx)?;
        for (origin, texts) in &self.texts {
            let files = changed.contains(origin).then_some(&self.files);
            if let Some(draft) =
                texts.stage_with_files(tx, cms, who.clone(), files, content_author)?
            {
                drafts.insert(origin.clone(), draft);
            }
        }
        self.assets
            .as_ref()
            .ok_or_else(crate::parts::damaged)?
            .install(tx)?;
        Ok(drafts)
    }
}

// The part of a pack file and the path that it takes in the pack.
fn binding(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("part/")?.split_once('/')
}

// Every import replaces one origin. A target can change hands only after
// its previous owner has vacated it. A cycle has no first publication.
fn check_publication_order(
    published: &BTreeMap<String, BlobId>,
    selected: &BTreeMap<String, BlobId>,
) -> Result<(), ApiError> {
    let owners = published
        .keys()
        .filter_map(|name| binding(name))
        .map(|(origin, path)| (path, origin))
        .collect::<BTreeMap<_, _>>();
    let mut waiting = BTreeMap::<&str, BTreeSet<&str>>::new();
    for (origin, path) in selected.keys().filter_map(|name| binding(name)) {
        if let Some(&owner) = owners.get(path)
            && owner != origin
        {
            waiting.entry(origin).or_default().insert(owner);
        }
    }
    while !waiting.is_empty() {
        let ready = waiting.iter().find_map(|(&origin, prerequisites)| {
            prerequisites
                .iter()
                .all(|owner| !waiting.contains_key(*owner))
                .then_some(origin)
        });
        let Some(origin) = ready else {
            let names = waiting.keys().copied().collect::<Vec<_>>().join(", ");
            return Err(ApiError::new(
                atoll_types::ErrorCode::Conflict,
                format!(
                    "The parts {names} cannot exchange pack paths in separate drafts. Publish a move to a free path first."
                ),
            ));
        };
        waiting.remove(origin);
    }
    Ok(())
}
