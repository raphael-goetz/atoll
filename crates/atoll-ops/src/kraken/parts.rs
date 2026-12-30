//! Prepare once outside the writer. Commit all content contributions
//! together with the generation that authorized them.

use atoll_kraken::{Draft, Kraken, history::Attribution, part_texts::PartTexts, parts::PartTypes};
use atoll_pack::parts::PartAssets;
use atoll_part::{Documents, Lock, Manifest};
use atoll_store::{BlobStore, WriteTx};
use atoll_types::{ApiError, NetworkId};

/// Short-lived inputs for a single authorized change of the active set.
pub struct PartContent {
    types: PartTypes,
    texts: PartTexts,
    assets: PartAssets,
}

impl PartContent {
    /// Supply the complete resolved set and its checked file reader. Each
    /// file is requested by part ID and path relative to that part.
    pub fn prepare<'a>(
        network: NetworkId,
        blobs: &BlobStore,
        providers: impl IntoIterator<Item = (&'a Manifest, &'a Documents, &'a Lock)>,
        mut read: impl FnMut(&str, &str) -> Result<Vec<u8>, ApiError>,
    ) -> Result<Self, ApiError> {
        let parts: Vec<_> = providers.into_iter().collect();
        let types = PartTypes::prepare(parts.iter().map(|&(manifest, docs, _)| (manifest, docs)))?;
        let files = parts.iter().map(|&(manifest, _, lock)| (manifest, lock));
        let texts = PartTexts::prepare(network, files.clone(), &mut read)?;
        let assets = PartAssets::stage(network, blobs, files, read)?;
        Ok(Self {
            types,
            texts,
            assets,
        })
    }

    /// After rechecking the installer's generation and rights, apply all
    /// contributions in its transaction. Propagate any error to abort the
    /// whole change. Pass the previous set's checked texts on upgrades.
    /// New translations await the usual draft review and publication.
    pub fn install(
        &self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        previous: Option<&PartTexts>,
    ) -> Result<Option<Draft>, ApiError> {
        self.types.install(tx, cms, who.clone())?;
        let draft = self.texts.stage(tx, cms, who, previous)?;
        self.assets.install(tx)?;
        Ok(draft)
    }
}
