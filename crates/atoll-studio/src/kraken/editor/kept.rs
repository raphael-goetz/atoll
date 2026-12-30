//! What a person has not saved yet stays in this browser, per account,
//! network and entry. It is never sent anywhere and goes away once it is saved
//! or discarded. The same place remembers which changes this person has open,
//! so that the next thing they make can lead to the last one.

use atoll_types::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Record, text};
use crate::kraken::Cms;

/// Browsers allow a few megabytes for the whole site.
const LIMIT: usize = 512 * 1024;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    pub schema: String,
    pub version: u32,
    pub key: String,
    pub draft: String,
    /// What the edits started from, to find changes that others made since.
    pub base: Value,
    pub payload: Value,
}

/// The part of the browser's storage that belongs to one account in one place.
#[derive(Clone, PartialEq)]
pub(crate) struct Shelf(String);

impl Shelf {
    pub(in crate::kraken) fn new(cms: Cms, account: Option<&str>) -> Self {
        // The name of an account does not have to stand in the browser.
        let owner = format!("{}\n{}\n{}", account.unwrap_or(""), cms.network, cms.env);
        Self(format!(
            "atoll.kept.{}",
            &blake3::hash(owner.as_bytes()).to_hex()[..24]
        ))
    }

    fn at(&self, name: &str) -> String {
        format!("{}.{name}", self.0)
    }

    pub(crate) fn read(&self, name: &str) -> Option<Kept> {
        serde_json::from_str(&storage::get(&self.at(name))?).ok()
    }

    /// Whether the browser really has it. A full or closed store says no.
    pub(super) fn keep(&self, name: &str, kept: &Kept) -> bool {
        let Ok(value) = serde_json::to_string(kept) else {
            return false;
        };
        value.len() <= LIMIT && storage::set(&self.at(name), &value)
    }

    pub(crate) fn forget(&self, name: &str) {
        storage::remove(&self.at(name));
    }

    /// The changes that this person has open.
    pub(crate) fn changes(&self) -> Option<String> {
        storage::get(&self.at("changes"))
    }

    pub(super) fn open_changes(&self, draft: &str) {
        storage::set(&self.at("changes"), draft);
    }
}

/// One new entry per kind can wait. An existing one waits under its own ID.
pub(crate) fn name(id: &str, schema: &str) -> String {
    if id.is_empty() {
        format!("new.{schema}")
    } else {
        id.to_owned()
    }
}

/// Put an entry with the other changes this person has open. References only
/// reach published content and the same set of changes, so a menu and the
/// hologram that opens it belong together. Changes under review, of a program
/// or with their own version of this entry stay as they are.
pub(super) async fn join(cms: Cms, shelf: &Shelf, record: &mut Record) -> Result<bool, ApiError> {
    let Some(draft) = shelf.changes() else {
        return Ok(false);
    };
    let Ok(details) = cms.read("draft.get", json!({"draft_id":draft})).await else {
        storage::remove(&shelf.at("changes"));
        return Ok(false);
    };
    let open = details["environment"] == cms.environment()
        && details["status"] == "editing"
        && details["agent"].is_null()
        && details["source_release"].is_null()
        && details["candidate"].is_null();
    if !open {
        storage::remove(&shelf.at("changes"));
        return Ok(false);
    }
    let changes = cms.pages("draft.diff", json!({"draft_id":draft})).await?;
    if !record.id.is_empty() && changes.iter().any(|row| row["id"] == record.id) {
        return Ok(false);
    }
    record.expected = details["edit_version"].as_u64().unwrap_or_default();
    record.changes = changes.len();
    record.draft = text(&details["draft_id"]);
    if record.draft.is_empty() {
        record.draft = draft;
    }
    Ok(true)
}

#[cfg(target_arch = "wasm32")]
mod storage {
    fn store() -> Option<web_sys::Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    pub(super) fn get(key: &str) -> Option<String> {
        store()?.get_item(key).ok()?
    }

    pub(super) fn set(key: &str, value: &str) -> bool {
        store().is_some_and(|store| store.set_item(key, value).is_ok())
    }

    pub(super) fn remove(key: &str) {
        if let Some(store) = store() {
            let _ = store.remove_item(key);
        }
    }
}

/// Tests open the same page twice on one thread, like a browser does.
#[cfg(not(target_arch = "wasm32"))]
mod storage {
    use std::{cell::RefCell, collections::BTreeMap};

    thread_local! {
        static STORE: RefCell<BTreeMap<String, String>> = const { RefCell::new(BTreeMap::new()) };
    }

    pub(super) fn get(key: &str) -> Option<String> {
        STORE.with_borrow(|store| store.get(key).cloned())
    }

    pub(super) fn set(key: &str, value: &str) -> bool {
        STORE.with_borrow_mut(|store| store.insert(key.into(), value.into()));
        true
    }

    pub(super) fn remove(key: &str) {
        STORE.with_borrow_mut(|store| store.remove(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_content_cannot_move_or_erase_another_drafts_edits() {
        use super::super::{Found, find_kept};

        let shelf = Shelf("atoll.kept.scope".into());
        let mut kept = Kept {
            schema: "atoll.menu".into(),
            version: 2,
            key: "studio:shop".into(),
            draft: "first".into(),
            base: json!({"rows":1}),
            payload: json!({"rows":2}),
        };
        for draft in ["first", ""] {
            kept.draft = draft.into();
            assert!(shelf.keep("cnt_1", &kept));
            for base in [kept.base.clone(), kept.payload.clone()] {
                let other = Record {
                    id: "cnt_1".into(),
                    draft: "second".into(),
                    base,
                    ..Record::default()
                };
                assert!(matches!(
                    find_kept(&shelf, &other, &kept.schema, 2),
                    Some(Found::Elsewhere(owner)) if owner == draft
                ));
                assert!(shelf.read("cnt_1").is_some_and(|copy| copy == kept));
            }
        }
        shelf.forget("cnt_1");
    }

    #[test]
    fn what_waits_belongs_to_one_account_and_one_entry() {
        let [mine, other] = ["atoll.kept.a", "atoll.kept.b"].map(|s| Shelf(s.into()));
        let kept = Kept {
            schema: "atoll.menu".into(),
            version: 2,
            key: "studio:shop".into(),
            draft: String::new(),
            base: json!({"pages":[]}),
            payload: json!({"pages":[{"rows":3}]}),
        };
        let slot = name("", "atoll.menu");
        assert!(mine.keep(&slot, &kept));
        assert!(mine.read(&slot).is_some_and(|found| found == kept));
        assert!(other.read(&slot).is_none());
        assert!(mine.read(&name("cnt_1", "atoll.menu")).is_none());
        let large = Kept {
            payload: json!("a".repeat(LIMIT)),
            ..kept
        };
        assert!(!mine.keep("large", &large));
        assert!(mine.read("large").is_none());
        mine.forget(&slot);
        assert!(mine.read(&slot).is_none());
    }
}
