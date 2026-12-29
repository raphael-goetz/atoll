//! A test must equip the proposed stacks before there is a pack to publish.
//! Keep just the transitive kit definitions in the isolated arena job.

use std::collections::{BTreeMap, BTreeSet};

use atoll_content::{ContentSet, Definition, Entry, ItemRegistry};
use atoll_kraken::builtin::{FONT, ITEM, SOUND};
use atoll_store::BlobId;
use atoll_types::{ApiError, ContentId, ErrorCode};
use serde::{Deserialize, Serialize};

use super::{Issue, Rows, decode};

/// Draft stacks for a local bot server. No artwork or files are sent.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrialItems(ContentSet);

impl TrialItems {
    pub(super) fn collect(
        rows: &Rows,
        required: &BTreeMap<ContentId, BlobId>,
    ) -> Result<Option<Self>, Issue> {
        if required.is_empty() {
            return Ok(None);
        }
        let mut set = ContentSet::default();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<_> = required.keys().copied().collect();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            let row = rows
                .get(&id)
                .ok_or_else(|| Issue::new("/entries", format!("missing kit dependency {id}")))?;
            let definition = match row.schema.as_str() {
                ITEM => Definition::Item(decode(row)?),
                FONT => Definition::Font(decode(row)?),
                SOUND => Definition::Sound(decode(row)?),
                _ => return Err(Issue::new("/entries", "unsupported kit dependency")),
            };
            pending.extend(row.dependencies.iter().copied());
            set.entries.push(Entry {
                id,
                key: row
                    .key
                    .parse()
                    .map_err(|_| Issue::new("/key", "invalid kit item key"))?,
                schema_version: row.schema_version,
                definition,
            });
        }
        // The bots have no pack. Test the declared stack data here. Only
        // pack.build verifies the actual model and font bytes for deployment.
        for node in set.analyze().0.nodes.into_values() {
            for asset in node.assets {
                set.assets.insert(asset.path, asset.hash);
            }
        }
        Ok(Some(Self(set)))
    }

    /// Compile model selectors private to this throwaway bot arena. Real
    /// matches always take their selectors from the published pack.
    pub fn registry(&self) -> Result<ItemRegistry, ApiError> {
        let models = self
            .0
            .entries
            .iter()
            .filter_map(|entry| match &entry.definition {
                Definition::Item(item) if item.model.is_some() => {
                    Some((entry.id, entry.key.clone()))
                }
                _ => None,
            })
            .collect();
        ItemRegistry::compile(&self.0, &models)
            .map_err(|error| ApiError::new(ErrorCode::InvalidInput, error.message))
    }
}
