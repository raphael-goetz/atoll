//! Prepare once outside the writer. Commit all content contributions
//! together with the generation that authorized them.

use atoll_kraken::{Draft, Kraken, history::Attribution, part_texts::PartTexts, parts::PartTypes};
use atoll_pack::parts::PartAssets;
use atoll_part::ActiveSet;
use atoll_store::{BlobId, BlobStore, ReadTransaction, WriteTx};
use atoll_types::{ApiError, NetworkId};
use std::collections::BTreeMap;

/// Short-lived inputs for a single authorized change of the active set.
pub struct PartContent {
    pub(crate) types: PartTypes,
    pub(crate) texts: PartTexts,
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
        let types = PartTypes::prepare(active.parts().map(|p| (&p.manifest, &p.documents)))?;
        let files = || active.parts().map(|p| (&p.manifest, &p.lock));
        let read = |id: &str, path: &str| {
            active
                .part(id)
                .and_then(|part| part.file(path).ok())
                .ok_or_else(crate::parts::damaged)
        };
        let texts = PartTexts::prepare(network, origin, files(), read)?;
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

    pub(crate) fn files_changed(&self, tx: &impl ReadTransaction) -> Result<bool, ApiError> {
        Ok(PartAssets::active(tx, self.network)? != self.files)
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
        self.types.install(tx, cms, who.clone())?;
        let files = self.files_changed(tx)?.then_some(&self.files);
        let draft = self.texts.stage_with_files(tx, cms, who, files)?;
        self.assets
            .as_ref()
            .ok_or_else(crate::parts::damaged)?
            .install(tx)?;
        Ok(draft)
    }
}
