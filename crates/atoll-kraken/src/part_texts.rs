//! Import the texts of authorized parts through Kraken's ordinary message
//! schema and development draft. The part ID is the namespace of each key.

use std::collections::BTreeMap;

use atoll_content::rich_text::{Template, normalize_locale};
use atoll_store::{BlobId, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use serde_json::Value;

use crate::{
    ContentKey, Draft, Kraken, Result,
    builtin::{LocalePolicy, Localized, MESSAGE, Message, VERSION},
    canonical_json,
    history::Attribution,
    operations::DraftBatch,
};

// Bound the provisional revision table and the translations the installer
// holds at once. Large installations can stage independent parts separately.
const MAX_MESSAGES: usize = 4096;
const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// A short-lived installation input. Prepare this before taking the writer.
/// Keep only the resulting Kraken revisions after the installation.
pub struct PartTexts {
    network: NetworkId,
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
        checked: impl IntoIterator<Item = (&'a atoll_part::Manifest, &'a atoll_part::Lock)>,
        mut read: impl FnMut(&str, &str) -> Result<Vec<u8>>,
    ) -> Result<Self> {
        let mut texts: BTreeMap<ContentKey, BTreeMap<String, String>> = BTreeMap::new();
        let mut remaining = MAX_INPUT_BYTES;
        for (manifest, lock) in checked {
            let origin = &manifest.id;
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
        Ok(Self { network, messages })
    }

    /// Save a single audited development draft in the installer's transaction.
    /// The caller checks the right to author content and supplies authenticated
    /// attribution. A matching existing message needs no new revision. For
    /// upgrades, supply the preceding checked texts so an edited translation
    /// or a key already in use is never overwritten without review.
    pub fn stage(
        &self,
        tx: &mut WriteTx,
        cms: &Kraken,
        who: Attribution,
        previous: Option<&Self>,
    ) -> Result<Option<Draft>> {
        if cms.network != self.network || previous.is_some_and(|p| p.network != self.network) {
            return Err(ApiError::new(
                ErrorCode::Forbidden,
                "Part texts belong to another network",
            ));
        }
        if self.messages.is_empty() {
            return Ok(None);
        }
        let batch = DraftBatch::load(tx, cms, None)?;
        let schema = batch.schema(tx, MESSAGE, VERSION)?;
        let mut changes = BTreeMap::new();
        for (key, (digest, payload)) in &self.messages {
            let id = match batch.lookup(tx, key)? {
                None => ContentId::generate(),
                Some(row) => {
                    let current =
                        row.schema == MESSAGE && row.schema_version == VERSION && !row.tombstone;
                    if current && row.digest == *digest {
                        continue;
                    }
                    if !current
                        || previous
                            .and_then(|p| p.messages.get(key))
                            .is_none_or(|(old, _)| *old != row.digest)
                    {
                        return Err(ApiError::new(
                            ErrorCode::Conflict,
                            format!(
                                "{key} is already in use or has been edited. Review the network text first"
                            ),
                        ));
                    }
                    row.id
                }
            };
            let row = batch.propose(tx, id, key.clone(), &schema, payload)?;
            changes.insert(id, (row, payload.clone()));
        }
        if changes.is_empty() {
            return Ok(None);
        }
        batch.save(tx, cms, who, changes).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use crate::builtin::BindingCatalog;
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
        let messages =
            PartTexts::prepare(network, [(&part.manifest, &part.lock)], |origin, path| {
                assert_eq!(origin, part.manifest.id);
                assert_eq!(path, "texts/en.json");
                Ok(fs::read(root.join(path)).unwrap())
            })?;
        let author = AccountId::generate();
        let stage = |cms: &Kraken| {
            store.write(|tx| Ok(messages.stage(tx, cms, Attribution::account(author), None)?))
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
            PartTexts::prepare(network, [(&part.manifest, &part.lock)], |_, _| Ok(
                b"{}".to_vec()
            ))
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
            PartTexts::prepare(network, [(&part.manifest, &part.lock)], |_, file| {
                Ok(fs::read(root.join(file)).unwrap())
            })
        };
        assert!(prepare(r#"{"hello":"Hallo <name:int>"}"#).is_err());
        let first = prepare(r#"{"hello":"Hallo <name>"}"#)?;
        let next = prepare(r#"{"hello":"Servus <name>"}"#)?;
        let data = tempfile::tempdir()?;
        let store = Store::open(data.path())?;
        let cms = Kraken::new(store.clone(), network);
        cms.register_builtins(&BindingCatalog::default())?;
        let author = AccountId::generate();
        let stage = |texts: &PartTexts, old: Option<&PartTexts>| {
            store.write(|tx| Ok(texts.stage(tx, &cms, Attribution::account(author), old)?))
        };
        let draft = stage(&first, None)?.unwrap();
        let proposal = cms.submit_draft(draft.id, draft.edit_version)?;
        cms.publish(draft.id, proposal.digest, author)?;
        let key = "test.greetings:hello".parse()?;
        let row = cms.get_by_key(&key, None)?.unwrap();
        assert_eq!(row.payload["text"]["translations"]["de-AT"], "Hallo <name>");
        assert!(stage(&next, None).is_err());
        assert!(
            stage(&next, Some(&first))?
                .unwrap()
                .changes
                .contains_key(&row.id)
        );
        let mut local = row.payload;
        local["text"]["translations"]["de-AT"] = "Willkommen <name>".into();
        cms.update(row.id, row.revision, VERSION, local)?;
        assert!(stage(&next, Some(&first)).is_err());
        Ok(())
    }
}
