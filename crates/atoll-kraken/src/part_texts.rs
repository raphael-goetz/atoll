//! Import the texts of authorized parts through Kraken's ordinary message
//! schema and development draft. The part ID is the namespace of each key.

use std::collections::BTreeMap;

use atoll_content::rich_text::{Template, normalize_locale};
use atoll_store::{BlobId, ReadTransaction, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use serde_json::Value;

use crate::{
    ContentKey, Draft, DraftId, DraftStatus, Kraken, Result, RevisionMetadata, RevisionRef,
    builtin::{BindingCatalog, LocalePolicy, Localized, MESSAGE, Message, VERSION},
    canonical_json, draft, history,
    history::Attribution,
    operations::DraftBatch,
};

// Only a published, unedited import is owned by a part. Keys alone and
// matching payloads are insufficient evidence of ownership.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Imports {
    requested: BTreeMap<ContentKey, BlobId>,
    owned: BTreeMap<ContentKey, RevisionRef>,
    draft: Option<(DraftId, u64)>,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(from = "SavedImports")]
struct ByPart(BTreeMap<String, Imports>);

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
        // Never allow one part to supersede a historical joint review.
        if parts.len() == 1
            && let Some(import) = parts.values_mut().next()
        {
            import.draft = shared.draft;
        }
        Self(parts)
    }
}
const IMPORTS: Table<NetworkId, ByPart> = Table::new("kraken.part_texts", 1);

pub(crate) fn published(
    tx: &mut impl WriteTransaction,
    network: NetworkId,
    item: &Draft,
    rows: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<()> {
    let Some(mut all) = tx.get(IMPORTS, &network)?.map(|row| row.value) else {
        return Ok(());
    };
    let Some(imports) = all
        .0
        .values_mut()
        .find(|i| i.draft == Some((item.id, item.edit_version)))
    else {
        return Ok(());
    };
    imports.owned.retain(|_, pin| !rows.contains_key(&pin.id));
    for row in rows.values() {
        if !row.tombstone && imports.requested.get(&row.key) == Some(&row.digest) {
            imports.owned.insert(row.key.clone(), row.reference());
        }
    }
    imports.draft = None;
    tx.put(IMPORTS, &network, &all, None)?;
    Ok(())
}

// Bound the provisional revision table and the translations the installer
// holds at once. Large installations can stage independent parts separately.
const MAX_MESSAGES: usize = 4096;
const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// A short-lived installation input. Prepare this before taking the writer.
/// Keep only the resulting Kraken revisions after the installation.
pub struct PartTexts {
    network: NetworkId,
    origin: String,
    messages: BTreeMap<ContentKey, (BlobId, Value)>,
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

impl PartTexts {
    /// Read the checked bytes by part ID and relative name. A file such as
    /// texts/de_at.json contributes the de-AT variants of its message IDs.
    /// English, or the first available locale in sorted order, supplies the
    /// packaged fallback and placeholder signature.
    pub fn prepare<'a>(
        network: NetworkId,
        origin: &str,
        checked: impl IntoIterator<Item = (&'a atoll_part::Manifest, &'a atoll_part::Lock)>,
        mut read: impl FnMut(&str, &str) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let mut texts: BTreeMap<ContentKey, BTreeMap<String, String>> = BTreeMap::new();
        let mut remaining = MAX_INPUT_BYTES;
        for (manifest, lock) in checked {
            if manifest.id != origin {
                continue;
            }
            for (_, item) in &manifest.provide {
                if !matches!(item.kind, atoll_part::Kind::Texts {}) {
                    continue;
                }
                let file = &item.file;
                let locale = file
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.strip_suffix(".json"))
                    .and_then(normalize_locale)
                    .ok_or_else(|| {
                        invalid(format!(
                            "{origin} needs a locale file name such as en.json for {file}"
                        ))
                    })?;
                let bytes = read(origin, file)?;
                if lock.files.get(file) != Some(&BlobId::digest(&bytes).to_string()) {
                    return Err(invalid(format!(
                        "{origin} changed {file}. Check the part again"
                    )));
                }
                remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or_else(|| invalid("Stage up to 8 MiB of texts at a time"))?;
                let entries: BTreeMap<String, String> = serde_json::from_slice(&bytes)
                    .map_err(|_| invalid(format!("Check the messages in {origin} / {file}")))?;
                for (id, value) in entries {
                    let key = format!("{origin}:{id}")
                        .parse::<ContentKey>()
                        .map_err(|_| {
                            invalid(format!("Use a lowercase message ID in {origin} / {file}"))
                        })?;
                    if texts
                        .entry(key.clone())
                        .or_default()
                        .insert(locale.clone(), value)
                        .is_some()
                    {
                        return Err(invalid(format!(
                            "{key} has two texts for {locale}. Keep one"
                        )));
                    }
                    if texts.len() > MAX_MESSAGES {
                        return Err(invalid("Stage up to 4096 messages at a time"));
                    }
                }
            }
        }
        let mut messages = BTreeMap::new();
        for (key, translations) in texts {
            let (locale, text) = translations
                .get_key_value("en")
                .or_else(|| translations.first_key_value())
                .ok_or_else(|| invalid(format!("Add a text for {key}")))?;
            let signature = Template::parse(text)
                .map_err(|error| invalid(format!("{key} in {locale} — {error}")))?;
            let message = Message {
                locales: LocalePolicy {
                    network_default: locale.clone(),
                    required: Vec::new(),
                    fallbacks: BTreeMap::new(),
                },
                placeholders: signature
                    .placeholders()
                    .map(|(name, kind)| (name.to_owned(), kind))
                    .collect(),
                text: Localized {
                    packaged: text.clone(),
                    translations,
                },
            };
            message
                .compile()
                .map_err(|error| invalid(format!("{key} — {error}")))?;
            let payload = serde_json::to_value(message).map_err(atoll_store::Error::from)?;
            let digest =
                BlobId::digest(&canonical_json(&payload).map_err(atoll_store::Error::from)?);
            messages.insert(key, (digest, payload));
        }
        Ok(Self {
            network,
            origin: origin.to_owned(),
            messages,
        })
    }

    fn wanted(&self) -> BTreeMap<ContentKey, BlobId> {
        self.messages
            .iter()
            .map(|(key, (digest, _))| (key.clone(), *digest))
            .collect()
    }

    /// The exact open import this change would supersede. The store revision
    /// advances on votes and comments even when the edit number is unchanged.
    pub fn superseded(
        &self,
        tx: &impl ReadTransaction,
    ) -> Result<Option<atoll_store::Record<Draft>>> {
        let Some(imports) = tx
            .get(IMPORTS, &self.network)?
            .and_then(|mut row| row.value.0.remove(&self.origin))
        else {
            return Ok(None);
        };
        if imports.requested == self.wanted() {
            return Ok(None);
        }
        let Some((id, edit)) = imports.draft else {
            return Ok(None);
        };
        Ok(tx.get(draft::DRAFTS, &(self.network, id))?.filter(|row| {
            row.value.edit_version == edit
                && !matches!(
                    row.value.status,
                    DraftStatus::Published(_) | DraftStatus::Discarded
                )
        }))
    }

    /// Replace the previous automatic import in the installer's transaction.
    /// A person must still review and publish the resulting development draft.
    /// Never discard an edited draft or retire an entry edited by the network.
    pub fn stage(&self, tx: &mut WriteTx, cms: &Kraken, who: Attribution) -> Result<Option<Draft>> {
        let n = self.network;
        if cms.network != n {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Part texts belong to another network",
            ));
        }
        let mut all = tx
            .get(IMPORTS, &n)?
            .map(|row| row.value)
            .unwrap_or_default();
        let imports = all.0.entry(self.origin.clone()).or_default();
        let wanted = self.wanted();
        if imports.requested == wanted {
            return Ok(None);
        }

        // A superseded proposal must not publish after disable or update.
        // Leave any edits made by the network in the author's own draft.
        if let Some(row) = self.superseded(tx)? {
            let item = row.value;
            let id = item.id;
            let closed = draft::discard(&item, item.edit_version)?;
            tx.put(draft::DRAFTS, &(n, id), &closed, None)?;
            crate::distribution::rollout::forget(tx, n, &closed)?;
            history::record(
                tx,
                n,
                who.clone(),
                "kraken.draft.discard",
                &id,
                &item,
                &closed,
            )?;
        }
        let batch = DraftBatch::load(tx, cms, None)?;
        let mut changes = BTreeMap::new();
        let mut retire = Vec::new();
        for (key, pin) in &imports.owned {
            if !self.messages.contains_key(key)
                && let Some(row) = batch.lookup(tx, key)?
                && row.reference() == *pin
                && !row.tombstone
            {
                retire.push(row);
            }
        }
        if !self.messages.is_empty() {
            if tx
                .get(crate::storage::SCHEMAS, &(n, MESSAGE.to_owned(), VERSION))?
                .is_none()
            {
                let schema = BindingCatalog::default()
                    .schemas()
                    .into_iter()
                    .find(|s| s.id == MESSAGE)
                    .ok_or_else(|| invalid("Missing message schema"))?;
                crate::install(tx, n, &[schema], true)?;
            }
            let schema = batch.schema(tx, MESSAGE, VERSION)?;
            for (key, (digest, payload)) in &self.messages {
                let id = match batch.lookup(tx, key)? {
                    None => ContentId::generate(),
                    Some(row)
                        if row.schema == MESSAGE
                            && !row.tombstone
                            && row.schema_version == VERSION =>
                    {
                        if row.digest == *digest {
                            continue;
                        }
                        if imports.owned.get(key) != Some(&row.reference()) {
                            if imports.requested.get(key) == Some(digest) {
                                continue;
                            }
                            return Err(ApiError::new(
                                ErrorCode::Conflict,
                                format!("{key} has been edited. Review the network text first"),
                            ));
                        }
                        row.id
                    }
                    Some(_) => {
                        return Err(ApiError::new(
                            ErrorCode::Conflict,
                            format!("{key} is already in use"),
                        ));
                    }
                };
                let row = batch.propose(tx, id, key.clone(), &schema, payload)?;
                changes.insert(id, (row, payload.clone()));
            }
        }
        let draft = if changes.is_empty() && retire.is_empty() {
            None
        } else {
            Some(batch.save_changes(tx, cms, who, changes, false, retire)?)
        };
        imports.requested = wanted;
        imports.draft = draft.as_ref().map(|d| (d.id, d.edit_version));
        tx.put(IMPORTS, &n, &all, None)?;
        Ok(draft)
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use atoll_store::{Storage, Store};
    use atoll_types::AccountId;

    use super::*;

    #[test]
    fn contributed_messages_are_ordinary_reviewed_translations_with_an_origin()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/parts/beacon-quests");
        let part = atoll_part::check(&root).unwrap();
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let network = NetworkId::generate();
        let cms = Kraken::new(store.clone(), network);
        cms.register_builtins(&BindingCatalog::default())?;
        let messages = PartTexts::prepare(
            network,
            &part.manifest.id,
            [(&part.manifest, &part.lock)],
            |origin, path| {
                assert_eq!(origin, part.manifest.id);
                assert_eq!(path, "texts/en.json");
                Ok(fs::read(root.join(path)).unwrap())
            },
        )?;
        let author = AccountId::generate();
        let stage = |cms: &Kraken| {
            store.write(|tx| Ok(messages.stage(tx, cms, Attribution::account(author))?))
        };
        assert!(stage(&Kraken::new(store.clone(), NetworkId::generate())).is_err());
        let draft = stage(&cms)?.unwrap();
        let key = "trail.beacon_quests:trail.accepted".parse()?;
        assert!(cms.get_by_key(&key, None)?.is_none());
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        let live = cms.publish(draft.id, candidate.digest, author)?;
        assert_eq!(live.content.len(), 4);
        let row = cms.get_by_key(&key, None)?.unwrap();
        assert_eq!(row.schema, MESSAGE);
        let message = serde_json::from_value::<Message>(row.payload)?.compile()?;
        assert!(
            message
                .render("en-GB", &Default::default())?
                .plain
                .starts_with("Quest accepted")
        );
        assert!(stage(&cms)?.is_none());
        assert!(
            PartTexts::prepare(
                network,
                &part.manifest.id,
                [(&part.manifest, &part.lock)],
                |_, _| Ok(b"{}".to_vec())
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn translations_share_a_checked_signature_and_cannot_replace_authored_text()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(
            root.join("part.toml"),
            r#"
format = 1
id = "test.greetings"
version = "1.0.0"
host = "^1"
provide = [
  {kind="texts", id="test.english", file="en.json"},
  {kind="texts", id="test.german", file="de_at.json"}
]
"#,
        )?;
        let network = NetworkId::generate();
        let prepare = |de: &str| -> Result<_> {
            fs::write(root.join("en.json"), br#"{"hello":"Hello <name>"}"#).unwrap();
            fs::write(root.join("de_at.json"), de).unwrap();
            let part = atoll_part::check(root).unwrap();
            PartTexts::prepare(
                network,
                &part.manifest.id,
                [(&part.manifest, &part.lock)],
                |_, file| Ok(fs::read(root.join(file)).unwrap()),
            )
        };
        assert!(prepare(r#"{"hello":"Hallo <name:int>"}"#).is_err());
        let first = prepare(r#"{"hello":"Hallo <name>"}"#)?;
        let next = prepare(r#"{"hello":"Servus <name>"}"#)?;
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let cms = Kraken::new(store.clone(), network);
        cms.register_builtins(&BindingCatalog::default())?;
        let author = AccountId::generate();
        let stage = |texts: &PartTexts| {
            store.write(|tx| Ok(texts.stage(tx, &cms, Attribution::account(author))?))
        };
        let draft = stage(&first)?.unwrap();
        let proposal = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, proposal.digest, author)?;
        let key = "test.greetings:hello".parse()?;
        let row = cms.get_by_key(&key, None)?.unwrap();
        assert_eq!(row.payload["text"]["translations"]["de-AT"], "Hallo <name>");
        assert!(stage(&next)?.unwrap().changes.contains_key(&row.id));
        let mut local = row.payload;
        local["text"]["translations"]["de-AT"] = "Willkommen <name>".into();
        cms.update(row.id, row.revision, VERSION, local)?;
        let newest = prepare(r#"{"hello":"Guten Tag <name>"}"#)?;
        assert!(stage(&newest).is_err());
        let empty = PartTexts::prepare(network, "test.greetings", [], |_, _| unreachable!())?;
        assert!(stage(&empty)?.is_none());
        assert_eq!(
            cms.get_by_key(&key, None)?.unwrap().payload["text"]["translations"]["de-AT"],
            "Willkommen <name>"
        );
        Ok(())
    }
}
