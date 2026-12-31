//! One compare-and-set point per network. The active index never contains
//! file bytes. Keep exact old file sets for readers draining a generation.
use std::collections::{BTreeMap, BTreeSet, HashSet};

use atoll_types::NetworkId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{BlobId, Error, ReadTransaction, Result, Table, WriteTransaction, WriteTx};

/// One network's installed providers, including switched-off parts.
pub const SETS: Table<NetworkId, InstalledSet> = Table::new("parts.sets", 1);
/// Files retained for an exact release. Keys include the network and digest
/// of the computed lock, which covers all dependency pins.
pub const FILES: Table<(NetworkId, BlobId), BTreeMap<String, BlobId>> =
    Table::new("parts.files", 1);
/// Rights that the installed parts of a network define. Every check of a
/// staff member's rights reads this row, so it stays apart from the set.
pub const RIGHTS: Table<NetworkId, BTreeMap<String, PartRight>> = Table::new("parts.rights", 1);
/// Durable notice for consumers to refresh their snapshot.
pub const CHANGED: &str = "parts.changed";
/// Last consumed outbox position per provider. Starting at the activation
/// notice excludes historical events, even if the host stops before the
/// worker observes the installation.
pub const CURSORS: Table<(NetworkId, String), u64> = Table::new("parts.cursor", 1);

/// Never delete an empty set. Its generation fences old plans and callers.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct InstalledSet {
    /// Monotonic across switches, including retirement and reinstall.
    pub generation: u64,
    /// Permanent part ID to one selected release.
    pub parts: BTreeMap<String, InstalledPart>,
}

/// A right ends with the part that defines it. Another part with the same
/// name for a right starts without anybody who holds it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PartRight {
    /// Installed part that defines it.
    pub part: String,
    /// Custom roles that hold it in this network.
    pub roles: BTreeSet<String>,
}

/// Exact selection made when the consumer's lock was computed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DependencyPin {
    /// Resolved semantic version of the provider.
    pub version: String,
    /// Digest of its lock, including transitive dependencies.
    pub release: BlobId,
}

/// What a part offers to players. A click, a menu and the chat find it here
/// without opening a file.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    /// Declared words by the type of their entry, each with its label.
    pub words: BTreeMap<String, BTreeMap<String, String>>,
    /// Lists by public name.
    pub lists: BTreeMap<String, PlayerList>,
    /// A recipe waits for clicks on the characters and floating texts that
    /// entries of this part name.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub figures: bool,
}

/// One list that a player can open.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlayerList {
    /// Its title in English, or in the only language of the part.
    pub title: String,
    /// Type of the entries in its rows.
    pub entry: String,
    /// Chat command that opens it, without the slash.
    pub command: Option<String>,
    /// Words that a click on a row can send.
    pub words: BTreeSet<String>,
}

/// Metadata needed to list a release or check a grant without opening blobs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledPart {
    /// Exact semantic version.
    pub version: String,
    /// Switched off parts keep their pins, entries and state.
    pub enabled: bool,
    /// BLAKE3 of the canonical lock.
    pub release: BlobId,
    /// Verified repository and full commit. Absent for a folder upload.
    pub git: Option<(String, String)>,
    /// Opaque approving account ID. Empty after erasure, denying all grants.
    pub issuer: String,
    /// Approved rights ceiling.
    pub grants: BTreeSet<String>,
    /// Rights that this release defines for its own operations, events and
    /// facts. They exist as long as the part is installed, even switched off.
    #[serde(default)]
    pub defines: BTreeSet<String>,
    /// Stored events that its recipes wait for, by name. Each counts from the
    /// outbox position after which this part began to hear it. [save] fills
    /// in the positions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub listens: BTreeMap<String, u64>,
    /// Public export name to its kind and checked file digest.
    pub exports: BTreeMap<String, (String, BlobId)>,
    /// Actual providers, including stand-ins. Only unresolved previews
    /// have no pin. Switching off a consumer retains the original selection.
    pub requires: BTreeMap<String, Option<DependencyPin>>,
    /// Operator choices by recipe ID, then step ID. Never edit the folder.
    /// They count on top of an operator's own version of the recipe.
    pub choices: BTreeMap<String, BTreeMap<String, String>>,
    /// Complete documents that operators run in place of supplied recipes.
    /// The folder keeps the original for a comparison and the way back.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub recipes: BTreeMap<String, Value>,
    /// Words and lists of this release.
    #[serde(default)]
    pub offers: Offer,
    /// Lists whose command the owner of the network has switched off. The
    /// choice survives an update of the part.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub muted: BTreeSet<String>,
}

impl InstalledSet {
    fn offers(&self) -> impl Iterator<Item = &InstalledPart> {
        self.parts.values().filter(|part| part.enabled)
    }

    /// Whether a click with this word on an entry of this type starts
    /// anything in a part that is switched on.
    pub fn hears(&self, entry: &str, word: &str) -> bool {
        self.offers()
            .filter_map(|part| part.offers.words.get(entry))
            .any(|words| words.contains_key(word))
    }

    /// Parts that are switched on and wait for clicks on the characters and
    /// floating texts that their entries name.
    pub fn figures(&self) -> impl Iterator<Item = (&String, &InstalledPart)> {
        let parts = self.parts.iter();
        parts.filter(|(_, part)| part.enabled && part.offers.figures)
    }

    /// Find a list of a part that is switched on.
    pub fn list(&self, id: &str) -> Option<&PlayerList> {
        self.offers().find_map(|part| part.offers.lists.get(id))
    }

    /// Chat commands that players can use now, with the list of each.
    pub fn commands(&self) -> BTreeMap<&str, &str> {
        self.offers()
            .flat_map(|part| {
                let lists = part.offers.lists.iter();
                lists.filter(|(id, _)| !part.muted.contains(*id))
            })
            .filter_map(|(id, list)| Some((list.command.as_deref()?, id.as_str())))
            .collect()
    }
}

/// The event carries no source, account or data from the installed part.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Changed {
    /// Network that switched.
    pub network: NetworkId,
    /// New generation, for stale readers to detect a missed notice.
    pub generation: u64,
}

/// Switch the entire set in the same writer as the audit and receipt. Returns
/// the rights that ended with it. Custom roles and the other parts have lost
/// them already. The caller has to delete what else was given under these
/// names in this transaction.
pub fn save(
    tx: &mut WriteTx,
    network: NetworkId,
    set: &InstalledSet,
    expected: u64,
) -> Result<BTreeSet<String>> {
    let current = tx.get(SETS, &network)?;
    let previous = current.as_ref().map_or(0, |row| row.value.generation);
    if previous.checked_add(1).ok_or(Error::Exhausted)? != set.generation {
        return Err(Error::Conflict {
            expected: set.generation.saturating_sub(1),
            actual: previous,
        });
    }
    let ended = save_rights(tx, network, set)?;
    let mut set = set.clone();
    for part in set.parts.values_mut() {
        let defines = &part.defines;
        part.grants
            .retain(|right| !ended.contains(right) || defines.contains(right));
    }
    let position = tx.append(
        CHANGED,
        Changed {
            network,
            generation: set.generation,
        },
    )?;
    let running = |id: &String| {
        let old = current.as_ref()?.value.parts.get(id)?;
        old.enabled.then_some(old)
    };
    // What happened before a part began to listen never reaches it, neither
    // after an installation nor after an update that adds a subscription.
    for (id, part) in &mut set.parts {
        for (event, since) in &mut part.listens {
            let before = running(id).and_then(|old| old.listens.get(event));
            *since = before.copied().unwrap_or(position);
        }
    }
    tx.put(SETS, &network, &set, Some(expected))?;
    for (id, part) in &set.parts {
        if part.enabled && running(id).is_none() {
            tx.put(CURSORS, &(network, id.clone()), &position, None)?;
        }
    }
    if let Some(old) = current {
        for id in old.value.parts.into_keys() {
            if !set.parts.contains_key(&id) {
                tx.delete(CURSORS, &(network, id), None)?;
            }
        }
    }
    Ok(ended)
}

// A name that moves from one part to another ends in between. Nobody keeps it.
fn save_rights(
    tx: &mut WriteTx,
    network: NetworkId,
    set: &InstalledSet,
) -> Result<BTreeSet<String>> {
    let before = tx
        .get(RIGHTS, &network)?
        .map(|row| row.value)
        .unwrap_or_default();
    let mut rights = before.clone();
    rights.retain(|name, right| {
        set.parts
            .get(&right.part)
            .is_some_and(|part| part.defines.contains(name))
    });
    let ended = before
        .keys()
        .filter(|name| !rights.contains_key(*name))
        .cloned()
        .collect();
    for (id, part) in &set.parts {
        for name in &part.defines {
            rights.entry(name.clone()).or_insert_with(|| PartRight {
                part: id.clone(),
                roles: BTreeSet::new(),
            });
        }
    }
    if rights != before {
        tx.put(RIGHTS, &network, &rights, None)?;
    }
    Ok(ended)
}

/// Include in the shared blob sweep. Retirement must not break an existing
/// consumer or a retained release.
pub fn roots(tx: &impl ReadTransaction, live: &mut HashSet<BlobId>) -> Result<()> {
    tx.visit(FILES, |_, row| {
        live.extend(row.value.into_values());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Storage, Store};

    #[test]
    fn activation_skips_history_but_an_update_keeps_pending_work() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let network = NetworkId::generate();
        let key = (network, "garden.events".to_owned());
        let mut set = InstalledSet {
            generation: 1,
            ..Default::default()
        };
        set.parts.insert(
            key.1.clone(),
            InstalledPart {
                enabled: true,
                version: "1.0.0".into(),
                release: BlobId::digest(b"release"),
                issuer: "reviewer".into(),
                grants: Default::default(),
                defines: Default::default(),
                listens: Default::default(),
                exports: Default::default(),
                choices: Default::default(),
                recipes: Default::default(),
                offers: Default::default(),
                muted: Default::default(),
                requires: Default::default(),
                git: None,
            },
        );
        store.write(|tx| {
            tx.append("past.event", ())?;
            save(tx, network, &set, 0)?;
            assert_eq!(tx.get(CURSORS, &key)?.unwrap().value, 2);
            tx.append("new.event", ())?;
            let version = tx.get(SETS, &network)?.unwrap().version;
            set.generation += 1;
            save(tx, network, &set, version)?;
            assert_eq!(tx.get(CURSORS, &key)?.unwrap().value, 2);

            // Each subscription counts from the change that adds it.
            let mut listen = |tx: &mut WriteTx, enabled: bool, events: &[&str]| {
                let part = set.parts.get_mut(&key.1).unwrap();
                part.enabled = enabled;
                part.listens = events.iter().map(|name| ((*name).into(), 0)).collect();
                set.generation += 1;
                let version = tx.get(SETS, &network)?.unwrap().version;
                save(tx, network, &set, version)?;
                let mut parts = tx.get(SETS, &network)?.unwrap().value.parts;
                let since = parts.remove(&key.1).unwrap().listens;
                Ok::<_, Error>((since, tx.outbox_tail()?))
            };
            let (since, first) = listen(tx, true, &["round"])?;
            assert_eq!(since["round"], first);
            tx.append("new.event", ())?;
            let (since, second) = listen(tx, true, &["round", "entry"])?;
            assert_eq!((since["round"], since["entry"]), (first, second));
            // A part that is off hears nothing, and later no history.
            let _ = listen(tx, false, &["round", "entry"])?;
            let (since, back) = listen(tx, true, &["round", "entry"])?;
            assert_eq!((since["round"], since["entry"]), (back, back));
            assert_eq!(tx.get(CURSORS, &key)?.unwrap().value, back);
            Ok(())
        })
    }

    #[test]
    fn only_a_part_that_is_on_offers_words_lists_and_commands() {
        let list = PlayerList {
            title: "Quests".into(),
            entry: "trail.quest".into(),
            command: Some("quests".into()),
            words: BTreeSet::from(["accept".into()]),
        };
        let words = BTreeMap::from([("accept".to_owned(), "Accept a quest".to_owned())]);
        let mut set = InstalledSet::default();
        set.parts.insert(
            "trail.quests".into(),
            InstalledPart {
                enabled: true,
                version: "1.0.0".into(),
                release: BlobId::digest(b"release"),
                issuer: "reviewer".into(),
                grants: Default::default(),
                defines: Default::default(),
                listens: Default::default(),
                exports: Default::default(),
                choices: Default::default(),
                recipes: Default::default(),
                offers: Offer {
                    words: BTreeMap::from([("trail.quest".into(), words)]),
                    lists: BTreeMap::from([("trail.list".into(), list)]),
                    figures: true,
                },
                muted: Default::default(),
                requires: Default::default(),
                git: None,
            },
        );
        assert!(set.hears("trail.quest", "accept"));
        assert!(!set.hears("trail.place", "accept") && !set.hears("trail.quest", "acept"));
        assert_eq!(set.commands(), BTreeMap::from([("quests", "trail.list")]));
        assert_eq!(set.figures().count(), 1);
        // Without its command a list still opens from a menu.
        let part = set.parts.get_mut("trail.quests").unwrap();
        part.muted.insert("trail.list".into());
        assert!(set.commands().is_empty());
        assert!(set.list("trail.list").is_some());
        set.parts.get_mut("trail.quests").unwrap().enabled = false;
        assert!(!set.hears("trail.quest", "accept") && set.list("trail.list").is_none());
        assert_eq!(set.figures().count(), 0);
    }

    #[test]
    fn a_right_ends_with_its_part_and_a_namesake_starts_empty() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let [network, other] = [NetworkId::generate(), NetworkId::generate()];
        let part = |rights: &[&str]| InstalledPart {
            enabled: true,
            version: "1.0.0".into(),
            release: BlobId::digest(b"release"),
            issuer: "reviewer".into(),
            grants: Default::default(),
            defines: rights.iter().map(|name| (*name).to_owned()).collect(),
            listens: Default::default(),
            exports: Default::default(),
            choices: Default::default(),
            recipes: Default::default(),
            offers: Default::default(),
            muted: Default::default(),
            requires: Default::default(),
            git: None,
        };
        let names = |rights: &[&str]| -> BTreeSet<String> {
            rights.iter().map(|name| (*name).to_owned()).collect()
        };
        store.write(|tx| {
            let mut set = InstalledSet {
                generation: 1,
                ..Default::default()
            };
            set.parts
                .insert("trail.quests".into(), part(&["trail.read", "trail.write"]));
            for n in [network, other] {
                assert!(save(tx, n, &set, 0)?.is_empty());
                let mut rights = tx.get(RIGHTS, &n)?.unwrap().value;
                for right in rights.values_mut() {
                    assert_eq!(right.part, "trail.quests");
                    right.roles.insert("guide".into());
                }
                tx.put(RIGHTS, &n, &rights, None)?;
            }
            let mut switch = |tx: &mut WriteTx, parts: &[(&str, InstalledPart)]| {
                let version = tx.get(SETS, &network)?.unwrap().version;
                set.generation += 1;
                set.parts = parts
                    .iter()
                    .map(|(id, part)| ((*id).to_owned(), part.clone()))
                    .collect();
                let ended = save(tx, network, &set, version)?;
                Ok::<_, Error>((ended, tx.get(RIGHTS, &network)?.unwrap().value))
            };
            // Switching a part off keeps its rights. An update may drop one.
            let mut off = part(&["trail.read"]);
            off.enabled = false;
            let (ended, rights) = switch(tx, &[("trail.quests", off)])?;
            assert_eq!(ended, names(&["trail.write"]));
            assert_eq!(rights["trail.read"].roles, names(&["guide"]));
            // The name passes to another part within one switch. The approval
            // of a third part was for the right that ended.
            let mut copy = part(&["trail.read"]);
            copy.grants = names(&["trail.read"]);
            let mut map = part(&[]);
            map.grants = names(&["content.read", "trail.read"]);
            let (ended, rights) = switch(tx, &[("trail.copy", copy), ("trail.map", map)])?;
            assert_eq!(ended, names(&["trail.read"]));
            assert_eq!(rights["trail.read"].part, "trail.copy");
            assert!(rights["trail.read"].roles.is_empty());
            let parts = tx.get(SETS, &network)?.unwrap().value.parts;
            assert_eq!(parts["trail.copy"].grants, names(&["trail.read"]));
            assert_eq!(parts["trail.map"].grants, names(&["content.read"]));
            let (ended, rights) = switch(tx, &[])?;
            assert_eq!(ended, names(&["trail.read"]));
            assert!(rights.is_empty());
            // The same part in another network is not concerned.
            let rights = tx.get(RIGHTS, &other)?.unwrap().value;
            assert_eq!(rights["trail.write"].roles, names(&["guide"]));
            Ok(())
        })
    }

    #[test]
    fn failure_after_switch_and_stale_generation_cannot_publish() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let initial = InstalledSet {
            generation: 1,
            ..Default::default()
        };
        {
            let store = Store::open(dir.path())?;
            store.write(|tx| save(tx, network, &initial, 0))?;
            let next = InstalledSet {
                generation: 2,
                ..Default::default()
            };
            let result: Result<()> = store.write(|tx| {
                let row = tx.get(SETS, &network)?.unwrap();
                save(tx, network, &next, row.version)?;
                Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
            });
            assert!(result.is_err());
        }
        let store = Store::open(dir.path())?;
        let current = store.read(|tx| tx.get(SETS, &network))?.unwrap();
        assert_eq!(current.value.generation, 1);
        assert!(
            store
                .write(|tx| save(tx, network, &initial, current.version))
                .is_err()
        );
        assert_eq!(store.read(|tx| tx.outbox_tail())?, 1);
        Ok(())
    }
}
