//! Provider metadata travels with editorial history. The installed files and
//! the right to activate them belong to the destination network alone.
use super::{VERSIONS, Versions, versions};
use crate::{ContentKey, DraftId, Result, RevisionRef, Schema, storage};
use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// Only a published, unedited import is owned by a part. Keys alone and
// matching payloads are insufficient evidence of ownership.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Imports {
    // The enabled set can become empty. Keep the last published source
    // alongside the exact identity, even after a local edit or a switch.
    pub(crate) requested: BTreeMap<ContentKey, BlobId>,
    pub(crate) provided: BTreeMap<ContentKey, (ContentId, BlobId)>,
    // Only the import's own proposals can establish ownership. Somebody
    // may add other, even byte-identical, entries before publication.
    pub(crate) proposed: BTreeMap<ContentKey, ContentId>,
    pub(crate) owned: BTreeMap<ContentKey, RevisionRef>,
    pub(crate) draft: Option<(DraftId, u64)>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct ByPart(pub(crate) BTreeMap<String, Imports>);

pub(crate) const IMPORTS: Table<NetworkId, ByPart> = Table::new("kraken.part_texts", 1);

// A scheduled import reserves the next generation. Neither a part switch
// nor a direct discard may leave the gate pointing at a closed draft.
pub(crate) fn check_discard(
    tx: &impl ReadTransaction,
    network: NetworkId,
    item: &crate::Draft,
) -> Result<()> {
    let scope = (network, item.environment.clone());
    let policy = crate::distribution::rollout::Policy::load(tx, &scope)?;
    if let Some(recovery) = policy.open().and_then(|gate| gate.recovery.as_ref())
        && (recovery.draft == Some(item.id) || item.candidate == Some(recovery.candidate))
        && let Some(imports) = tx.get(IMPORTS, &network)?
        && let Some((origin, _)) = imports
            .value
            .0
            .iter()
            .find(|(_, import)| import.draft.is_some_and(|(id, _)| id == item.id))
    {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!(
                "Cancel the scheduled rollout in {} before closing the content import for {origin}",
                item.environment
            ),
        ));
    }
    Ok(())
}

#[derive(Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Providers {
    pub(crate) owners: BTreeMap<String, String>,
    // Original version selections are retained for re-export only.
    pub(crate) absent: Versions,
    pub(crate) messages: BTreeMap<ContentId, String>,
}

pub(crate) const PROVIDERS: Table<NetworkId, Providers> = Table::new("kraken.part_providers", 1);

pub(super) fn providers(
    tx: &impl ReadTransaction,
    network: NetworkId,
    managed: &Versions,
) -> Result<Providers> {
    let providers = tx
        .get(PROVIDERS, &network)?
        .map(|row| row.value)
        .unwrap_or_default();
    if !managed.keys().eq(providers.owners.keys()) {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "Missing content type ownership",
        ));
    }
    Ok(providers)
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Contributions {
    versions: Versions,
    owners: BTreeMap<String, String>,
    texts: ByPart,
}

impl Contributions {
    pub(crate) fn export(tx: &impl ReadTransaction, network: NetworkId) -> Result<Option<Self>> {
        let mut versions = versions(tx, network)?;
        let providers = providers(tx, network, &versions)?;
        versions.extend(providers.absent);
        let texts = tx
            .get(IMPORTS, &network)?
            .map(|r| r.value)
            .unwrap_or_default();
        Ok(
            (!versions.is_empty() || !texts.0.is_empty()).then_some(Self {
                versions,
                owners: providers.owners,
                texts,
            }),
        )
    }

    pub(crate) fn valid(&self, schemas: &[Schema]) -> bool {
        self.versions.iter().all(|(family, version)| {
            !family.starts_with("atoll.")
                && schemas.iter().any(|schema| {
                    schema.id == *family && version.is_none_or(|v| schema.version == v)
                })
        }) && self.versions.keys().eq(self.owners.keys())
            && self.owners.values().all(|owner| !owner.is_empty())
            && self.texts.0.iter().all(|(origin, imports)| {
                imports
                    .requested
                    .keys()
                    .chain(imports.owned.keys())
                    .chain(imports.proposed.keys())
                    .chain(imports.provided.keys())
                    .all(|key| key.namespace() == origin)
            })
    }

    pub(crate) fn restore(&self, tx: &mut impl WriteTransaction, network: NetworkId) -> Result<()> {
        let mut providers = Providers {
            owners: self.owners.clone(),
            absent: self.versions.clone(),
            ..Default::default()
        };
        let inactive: Versions = self
            .versions
            .keys()
            .map(|name| (name.clone(), None))
            .collect();
        for (origin, imports) in &self.texts.0 {
            for pin in imports.owned.values() {
                // A later authored override belongs to the network.
                if storage::lookup(tx, network, pin.id, None)?
                    .is_some_and(|row| row.reference() == *pin)
                {
                    providers.messages.insert(pin.id, origin.clone());
                }
            }
            for &id in imports.proposed.values() {
                providers.messages.insert(id, origin.clone());
            }
        }
        tx.put(VERSIONS, &network, &inactive, Some(0))?;
        tx.put(PROVIDERS, &network, &providers, Some(0))?;
        tx.put(IMPORTS, &network, &self.texts, Some(0))?;
        Ok(())
    }
}

pub(crate) fn missing_provider(
    tx: &impl ReadTransaction,
    network: NetworkId,
    family: &str,
    id: ContentId,
) -> Result<Option<String>> {
    let Some(row) = tx.get(PROVIDERS, &network)? else {
        return Ok(None);
    };
    let providers = row.value;
    if providers.absent.contains_key(family) {
        return Ok(Some(
            providers
                .owners
                .get(family)
                .cloned()
                .unwrap_or_else(|| family.to_owned()),
        ));
    }
    Ok(providers.messages.get(&id).cloned())
}

pub(crate) fn writable(
    tx: &impl ReadTransaction,
    network: NetworkId,
    family: &str,
    id: ContentId,
) -> Result<()> {
    if let Some(part) = missing_provider(tx, network, family, id)? {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            format!("This entry is read-only until you install and turn on {part}."),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn managed_families_require_an_owner_even_while_disabled() {
        let schema = Schema::new("demo.rule", 1, json!({"type":"object"}));
        let contributions = Contributions {
            versions: BTreeMap::from([("demo.rule".into(), None)]),
            owners: BTreeMap::new(),
            texts: ByPart::default(),
        };
        assert!(!contributions.valid(&[schema]));
    }

    #[test]
    fn imports_require_a_separate_origin_and_explicit_source_and_proposal_maps() {
        let import = serde_json::to_value(Imports::default()).unwrap();
        assert!(serde_json::from_value::<ByPart>(import.clone()).is_err());
        for field in ["provided", "proposed"] {
            let mut partial = json!({"test.words": import});
            partial["test.words"].as_object_mut().unwrap().remove(field);
            assert!(serde_json::from_value::<ByPart>(partial).is_err());
        }
    }
}
