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
    #[serde(default)]
    pub(crate) provided: BTreeMap<ContentKey, (ContentId, BlobId)>,
    // Only the import's own proposals can establish ownership. Somebody
    // may add other, even byte-identical, entries before publication.
    #[serde(default)]
    pub(crate) proposed: BTreeMap<ContentKey, ContentId>,
    pub(crate) owned: BTreeMap<ContentKey, RevisionRef>,
    pub(crate) draft: Option<(DraftId, u64)>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(from = "SavedImports")]
pub(crate) struct ByPart(pub(crate) BTreeMap<String, Imports>);

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum SavedImports {
    Separate(BTreeMap<String, Imports>),
    Shared(Imports),
}

impl From<SavedImports> for ByPart {
    fn from(saved: SavedImports) -> Self {
        let shared = match saved {
            SavedImports::Separate(parts) => return Self(parts),
            SavedImports::Shared(shared) => shared,
        };
        let mut parts = BTreeMap::<String, Imports>::new();
        for (key, digest) in shared.requested {
            parts
                .entry(key.namespace().into())
                .or_default()
                .requested
                .insert(key, digest);
        }
        for (key, pin) in shared.owned {
            parts
                .entry(key.namespace().into())
                .or_default()
                .owned
                .insert(key, pin);
        }
        for part in parts.values_mut() {
            for (key, pin) in &part.owned {
                if let Some(digest) = part.requested.get(key) {
                    part.provided.insert(key.clone(), (pin.id, *digest));
                }
            }
        }
        // Never allow one part to supersede a historical joint review.
        if parts.len() == 1
            && let Some(import) = parts.values_mut().next()
        {
            import.draft = shared.draft;
        }
        Self(parts)
    }
}
pub(crate) const IMPORTS: Table<NetworkId, ByPart> = Table::new("kraken.part_texts", 1);

#[derive(Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Providers {
    pub(crate) owners: BTreeMap<String, String>,
    // Original version selections are retained for re-export only.
    pub(crate) absent: Versions,
    pub(crate) messages: BTreeMap<ContentId, String>,
}

pub(crate) const PROVIDERS: Table<NetworkId, Providers> = Table::new("kraken.part_providers", 1);

// Before ownership was exported, the installer alone kept the provider
// name. Use only confirmed managed families, never an arbitrary catalogue
// match. This also covers a first export while a part is switched off.
pub(super) fn providers(
    tx: &impl ReadTransaction,
    network: NetworkId,
    managed: &Versions,
) -> Result<Providers> {
    let mut providers = tx
        .get(PROVIDERS, &network)?
        .map(|row| row.value)
        .unwrap_or_default();
    if managed
        .keys()
        .any(|name| !providers.owners.contains_key(name))
        && let Some(set) = tx.get(atoll_store::parts::SETS, &network)?
    {
        for (origin, part) in set.value.parts {
            for (name, (kind, _)) in part.exports {
                if kind == "type" && managed.contains_key(&name) {
                    providers
                        .owners
                        .entry(name)
                        .or_insert_with(|| origin.clone());
                }
            }
        }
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
        }) && self
            .owners
            .keys()
            .all(|family| self.versions.contains_key(family))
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
