//! A library item has one stable identity, possibly with several proposals
//! and a different published pin. Never substitute the network authoring head
//! for the version people see in this environment.

use super::*;
use crate::kraken::listing::{Listed, Shelf};
use atoll_types::{ApiError, ErrorCode};
use serde::{Deserialize, de::DeserializeOwned};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Pin {
    pub id: String,
    pub key: String,
    pub revision: u64,
    pub schema: String,
    pub schema_version: u32,
    pub dependencies: Vec<Edge>,
    pub tombstone: bool,
    pub digest: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(super) struct Edge {
    pub id: String,
    #[serde(default)]
    pub schema: String,
}

// Game scaffolds give ordinary stacks a permanent item ID. Match the exact
// vanilla payload (including worn equipment) before folding one into its
// kit. Changing the name, behavior or model makes it an item in its own right.
fn scaffold_stack(pin: &Pin) -> bool {
    if pin.schema != "atoll.item" || pin.tombstone {
        return false;
    }
    let Some(path) = names::game_path(&pin.key).and_then(|(_, path)| path.strip_prefix("item/"))
    else {
        return false;
    };
    let mut parts = path.split('/');
    let Some(material) = parts.next().filter(|name| !name.is_empty()) else {
        return false;
    };
    let mut expected = json!({
        "display_name":[{"text":words(material)}],
        "material":format!("minecraft:{material}")
    });
    if let Some(slot) = parts.next() {
        let slot = match slot {
            "offhand" => "off_hand",
            "head" | "chest" | "legs" | "feet" => slot,
            _ => return false,
        };
        expected["components"] = json!({"equippable":{"slot":slot},"max_stack_size":1});
    }
    parts.next().is_none() && crate::kraken::api::evidence_key(&mut expected) == pin.digest
}

#[derive(Deserialize)]
struct Proposal {
    draft_id: String,
    name: String,
    status: Value,
    author: String,
    agent: Option<String>,
    source_release: Option<String>,
    changes: Vec<Pin>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Entry {
    pub pin: Pin,
    pub author: String,
    /// Originating change set, even when viewing a promoted revision.
    pub origin: String,
    pub status: &'static str,
    pub draft: String,
    pub name: String,
    pub delegated: bool,
}

impl Entry {
    fn shelf(&self, data: &Catalog) -> &str {
        if self.pin.schema == "atoll.sound_emitter" && data.versions.contains_key("atoll.sound") {
            "atoll.sound"
        } else {
            &self.pin.schema
        }
    }

    pub(super) fn label(&self, data: &Catalog, faces: &Faces) -> String {
        if self.pin.schema == "atoll.game"
            && let Some((key, "game")) = names::game_path(&self.pin.key)
            && let Some(name) = data.games.get(key)
        {
            return name.clone();
        }
        faces
            .get(&self.portrait())
            .map_or_else(|| words(&self.pin.key), |f| f.name.clone())
    }

    /// The game whose rules these are, when its Rules page can change them.
    pub(super) fn rules_of<'a>(&'a self, data: &Catalog) -> Option<&'a str> {
        if self.pin.schema != "atoll.game" || self.pin.tombstone || self.delegated {
            return None;
        }
        let (key, "game") = names::game_path(&self.pin.key)? else {
            return None;
        };
        data.playable.contains(key).then_some(key)
    }

    pub(super) fn kit_size(&self) -> Option<String> {
        (self.pin.schema == "atoll.kit" && !self.pin.tombstone).then(|| {
            let count = self
                .pin
                .dependencies
                .iter()
                .filter(|edge| edge.schema == "atoll.item")
                .count();
            if count == 1 {
                "1 thing".into()
            } else {
                format!("{count} things")
            }
        })
    }

    pub(super) fn selection(&self) -> String {
        format!("{}:{}", self.pin.id, self.draft)
    }

    /// A refresh can change a draft without changing its ID. Never reuse
    /// a name or picture from a different revision of the same selection.
    pub(super) fn portrait(&self) -> String {
        format!(
            "{}:{}:{}",
            self.selection(),
            self.pin.revision,
            self.pin.digest
        )
    }

    pub(super) fn edit(&self) -> View {
        if self.pin.tombstone || self.delegated {
            return View::Review {
                draft: self.draft.clone(),
            };
        }
        View::Entry {
            schema: self.pin.schema.clone(),
            version: self.pin.schema_version,
            id: self.pin.id.clone(),
            draft: self.draft.clone(),
        }
    }

    pub(super) fn detail(&self, data: &Catalog) -> String {
        self.detail_in(data, "")
            .unwrap_or_else(|| "Published".into())
    }

    pub(super) fn detail_in(&self, data: &Catalog, game: &str) -> Option<String> {
        if self.pin.tombstone {
            return Some("Marked for removal".into());
        }
        let place = if game.is_empty() {
            data.used_by.get(&self.selection())
        } else {
            data.kits.get(&self.selection())
        };
        match (self.draft.is_empty(), place) {
            (true, _) => place.cloned(),
            (false, Some(place)) => Some(format!("{place} · Changed, not published")),
            (false, None) => Some("Changed, not published".into()),
        }
    }

    fn matches(&self, filters: &Filters, label: &str, term: &str, data: &Catalog) -> bool {
        data.in_game(self, &filters.game)
            && (filters.status.is_empty() || self.status == filters.status)
            && (filters.author.is_empty() || self.author == filters.author)
            && ([
                label,
                &self.pin.key,
                &self.pin.id,
                &self.name,
                &self.pin.schema,
            ]
            .iter()
            .any(|value| value.to_lowercase().contains(term))
                || data
                    .used_by
                    .get(&self.selection())
                    .is_some_and(|place| place.to_lowercase().contains(term))
                || data.placements.get(&self.pin.id).is_some_and(|places| {
                    places.iter().any(|name| name.to_lowercase().contains(term))
                })
                || data.owners.get(&self.pin.id).is_some_and(|games| {
                    games.iter().any(|key| {
                        data.games
                            .get(key)
                            .is_some_and(|name| name.to_lowercase().contains(term))
                    })
                })
                || self.pin.dependencies.iter().any(|edge| {
                    edge.id.to_lowercase().contains(term)
                        || data.keys.get(&edge.id).is_some_and(|key| {
                            key.to_lowercase().contains(term)
                                || words(key).to_lowercase().contains(term)
                        })
                }))
    }

    fn accepts(&self, row: &Value) -> bool {
        row["id"] == self.pin.id
            && row["digest"] == self.pin.digest
            && row["revision"] == self.pin.revision
            && row["key"] == self.pin.key
            && row["schema"] == self.pin.schema
            && row["schema_version"] == self.pin.schema_version
            && row["tombstone"] == self.pin.tombstone
    }

    pub(super) async fn read(&self, cms: Cms) -> Result<Value, ApiError> {
        let row = if self.draft.is_empty() {
            cms.read(
                "entry.get",
                json!({"id":self.pin.id,"revision":self.pin.revision}),
            )
            .await?
        } else {
            cms.read(
                "draft.entry",
                json!({"id":self.pin.id,"draft_id":self.draft}),
            )
            .await?
        };
        if !self.accepts(&row) {
            return Err(ApiError::new(
                ErrorCode::Conflict,
                "This changed while you were looking at it. Refresh Content and try again.",
            ));
        }
        Ok(row)
    }
}

#[derive(Clone, PartialEq, Default)]
pub(super) struct Catalog {
    pub versions: BTreeMap<String, BTreeSet<u32>>,
    pub entries: Vec<Entry>,
    pub keys: BTreeMap<String, String>,
    pub drafts: Vec<Choice>,
    pub generation: u64,
    pub pending: usize,
    pub has_open_drafts: bool,
    pub(super) used_by: BTreeMap<String, String>,
    pub(super) games: BTreeMap<String, String>,
    /// Games that exist. Content can outlive the game it was made for.
    pub(super) playable: BTreeSet<String>,
    pub(super) owners: BTreeMap<String, BTreeSet<String>>,
    pub(super) kits: BTreeMap<String, String>,
    /// Still addressable in the editor, technical record and copy picker.
    pub(super) nested: BTreeSet<String>,
    pub(super) placements: BTreeMap<String, Vec<String>>,
}

fn decode<T: DeserializeOwned>(v: Value) -> Result<T, ApiError> {
    serde_json::from_value(v).map_err(|_| {
        ApiError::new(
            ErrorCode::Internal,
            "Some content details are missing. Try refreshing Content.",
        )
    })
}

/// The entries of one type for a page outside the library. A saved change
/// stands in the row of its published entry.
pub(in crate::kraken) async fn shelf(cms: Cms, schema: &str) -> Result<Shelf, ApiError> {
    let catalog = Catalog::load(cms, false).await?;
    let rows = || {
        let rows = catalog.entries.iter();
        rows.filter(move |row| row.pin.schema == schema)
    };
    let live: BTreeSet<_> = rows()
        .filter(|row| row.draft.is_empty())
        .map(|row| row.pin.id.as_str())
        .collect();
    let mut entries = BTreeMap::new();
    // The catalog names the changes before what is published.
    for row in rows() {
        let id = row.pin.id.as_str();
        let state = match (row.pin.tombstone, row.draft.is_empty()) {
            (true, _) => "Marked for removal",
            (_, true) => "Published",
            _ if live.contains(id) => "Changed, not published",
            _ => "Not published yet",
        };
        entries.entry(id).or_insert_with(|| Listed {
            id: id.to_owned(),
            name: words(&row.pin.key),
            state,
            open: row.edit(),
        });
    }
    let mut entries: Vec<_> = entries.into_values().collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    let versions = catalog.versions.get(schema);
    Ok(Shelf {
        entries,
        newest: versions.and_then(|all| all.last().copied()),
    })
}

pub(in crate::kraken) type Versions = BTreeMap<String, BTreeSet<u32>>;

pub(in crate::kraken) async fn versions(cms: Cms) -> Result<Versions, ApiError> {
    let mut families = Versions::new();
    for row in cms.pages("schema.list", json!({})).await? {
        let schema: String = decode(row["schema"].clone())?;
        families
            .entry(schema)
            .or_default()
            .insert(decode(row["version"].clone())?);
    }
    Ok(families)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Kind {
    pub schema: String,
    pub version: u32,
    pub count: usize,
}

impl Kind {
    pub(super) fn view(&self) -> View {
        View::Kind {
            schema: self.schema.clone(),
            version: self.version,
        }
    }
}

/// Read the pins of this destination. A network-wide entry search would
/// show placements from other destinations and miss unpublished sources.
struct Inventory {
    generation: u64,
    live: BTreeMap<String, Pin>,
    proposals: Vec<Proposal>,
}

impl Inventory {
    async fn load(cms: Cms) -> Result<Self, ApiError> {
        let target = json!({"environment":cms.environment()});
        let env = cms.read("environment.get", target.clone()).await?;
        let generation = decode(env["generation"].clone())?;
        let live: BTreeMap<String, Pin> = if let Some(release) = env["active"].as_str() {
            let snapshot = cms
                .read("release.get", json!({"release_id":release}))
                .await?;
            decode(snapshot["content"].clone())?
        } else {
            BTreeMap::new()
        };
        let proposals = cms
            .pages("draft.list", target)
            .await?
            .into_iter()
            .map(decode)
            .collect::<Result<_, _>>()?;
        Ok(Self {
            generation,
            live,
            proposals,
        })
    }
}

fn placed_sound(pin: &Pin) -> Option<&str> {
    if pin.schema != "atoll.sound_emitter" || pin.tombstone {
        return None;
    }
    pin.dependencies
        .iter()
        .find(|edge| edge.schema == "atoll.sound")
        .map(|edge| edge.id.as_str())
}

pub(in crate::kraken) async fn message_sources(
    cms: Cms,
    id: &str,
) -> Result<Vec<(String, View)>, ApiError> {
    sources(cms, id, "atoll.message").await
}

pub(super) fn uses(pin: &Pin, id: &str, family: &str) -> bool {
    if family == "atoll.sound" {
        return placed_sound(pin) == Some(id);
    }
    !pin.tombstone
        && (family != "atoll.menu" || matches!(pin.schema.as_str(), "atoll.npc" | "atoll.hologram"))
        && pin
            .dependencies
            .iter()
            .any(|edge| edge.id == id && edge.schema == family)
}

/// Keep live and proposed links separate, even when both pins have the
/// same ID. A delegated change must open in review.
pub(super) async fn sources(
    cms: Cms,
    id: &str,
    family: &str,
) -> Result<Vec<(String, View)>, ApiError> {
    let inventory = Inventory::load(cms).await?;
    let mut links = Vec::new();
    let mut add = |pin: &Pin, draft: &str, delegated: bool| {
        if uses(pin, id, family) {
            let key = words(&pin.key);
            let mut name = match family {
                "atoll.sound" => key,
                "atoll.message" => match pin.schema.as_str() {
                    "atoll.network_settings" => format!("Maintenance · {key}"),
                    "atoll.game" => format!("Game · {key}"),
                    _ => format!("{} · {key}", words(&pin.schema)),
                },
                _ => format!("{key} · {}", kind_name(&pin.schema)),
            };
            if !draft.is_empty() {
                name.push_str(" · Changed, not published");
            }
            let view = if delegated {
                View::Review {
                    draft: draft.into(),
                }
            } else {
                View::Entry {
                    schema: pin.schema.clone(),
                    version: pin.schema_version,
                    id: pin.id.clone(),
                    draft: draft.into(),
                }
            };
            links.push((name, view));
        }
    };
    for pin in inventory.live.values() {
        add(pin, "", false);
    }
    for draft in inventory
        .proposals
        .iter()
        .filter(|d| d.status.is_string() && d.status != "discarded")
    {
        for pin in &draft.changes {
            add(pin, &draft.draft_id, draft.agent.is_some());
        }
    }
    links.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(links)
}

impl Catalog {
    pub(super) async fn load(cms: Cms, game_names: bool) -> Result<Rc<Self>, ApiError> {
        let Inventory {
            generation,
            live,
            proposals,
        } = Inventory::load(cms).await?;
        let mut catalog = Self {
            generation,
            versions: versions(cms).await?,
            ..Self::default()
        };
        let mut authors = BTreeMap::new();
        for proposal in proposals {
            let status = match proposal.status.as_str() {
                Some("editing") => "Changed, not published",
                Some("in_review") => "In review",
                Some("changes_requested") => "Changes requested",
                Some("approved") => "Approved",
                _ if proposal.status.get("published").is_some() => {
                    for change in proposal.changes {
                        authors.insert(
                            (change.id, change.revision),
                            (proposal.author.clone(), proposal.draft_id.clone()),
                        );
                    }
                    continue;
                }
                _ => continue,
            };
            catalog.has_open_drafts = true;
            if proposal.agent.is_none()
                && proposal.source_release.is_none()
                && proposal.status == "editing"
            {
                catalog
                    .drafts
                    .push(Choice::new(&proposal.draft_id, &proposal.name));
            }
            // Promotions reuse existing pins. Their proposal overlay can be
            // empty even when they would change many things for players.
            catalog.pending += if proposal.source_release.is_some() {
                cms.pages("draft.diff", json!({"draft_id":proposal.draft_id}))
                    .await?
                    .len()
            } else {
                proposal.changes.len()
            };
            for pin in proposal.changes {
                catalog.entries.push(Entry {
                    pin,
                    author: proposal.author.clone(),
                    origin: proposal.draft_id.clone(),
                    status,
                    draft: proposal.draft_id.clone(),
                    name: proposal.name.clone(),
                    delegated: proposal.agent.is_some(),
                });
            }
        }
        // A promotion reuses pins and does not create revisions of its own.
        // Attribute a pin only to an exact published edit.
        let current = cms.environment();
        for source in (cms.envs)().iter().filter(|e| **e != current) {
            if live
                .values()
                .all(|p| authors.contains_key(&(p.id.clone(), p.revision)))
            {
                break;
            }
            for row in cms
                .pages("draft.list", json!({"environment":source}))
                .await?
            {
                if row["status"]["published"].is_string() {
                    let proposal: Proposal = decode(row)?;
                    for pin in proposal.changes {
                        if live.get(&pin.id) == Some(&pin) {
                            authors.insert(
                                (pin.id, pin.revision),
                                (proposal.author.clone(), proposal.draft_id.clone()),
                            );
                        }
                    }
                }
            }
        }
        for (id, pin) in live {
            let (author, origin) = authors.remove(&(id, pin.revision)).unwrap_or_default();
            if !pin.tombstone {
                catalog.entries.push(Entry {
                    pin,
                    author,
                    origin,
                    status: "Published",
                    draft: String::new(),
                    name: String::new(),
                    delegated: false,
                });
            }
        }
        for row in &catalog.entries {
            catalog.keys.insert(row.pin.id.clone(), row.pin.key.clone());
        }
        let games = if catalog
            .entries
            .iter()
            .any(|e| names::game_path(&e.pin.key).is_some())
            && game_names
        {
            // A missing directory must not prevent use of the library.
            match crate::control::list::<Value>(&(cms.session.client)(), "game.list", json!({}))
                .await
            {
                Ok(rows) => rows,
                Err(error) if error.code == ErrorCode::Unauthorized => {
                    cms.session.expired.call(());
                    return Err(error);
                }
                Err(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };
        catalog.locate(&games);
        Ok(Rc::new(catalog))
    }

    pub(super) fn locate(&mut self, games: &[Value]) {
        let titles: BTreeMap<_, _> = games
            .iter()
            .filter_map(|row| Some((row["key"].as_str()?, row["name"].as_str()?)))
            .collect();
        self.playable = titles.keys().map(|key| (*key).to_owned()).collect();
        // The same asset can serve several games. Follow every saved and
        // published use of an identity, without changing its pinned version.
        let mut edges = BTreeMap::<&str, Vec<&str>>::new();
        let mut pending = Vec::new();
        for row in &self.entries {
            if let Some((game, _)) = names::game_path(&row.pin.key) {
                self.games.entry(game.to_owned()).or_insert_with(|| {
                    titles
                        .get(game)
                        .map_or_else(|| words(game), |title| (*title).to_owned())
                });
                pending.push((game, row.pin.id.as_str()));
            }
            if !row.pin.tombstone {
                edges
                    .entry(&row.pin.id)
                    .or_default()
                    .extend(row.pin.dependencies.iter().map(|edge| edge.id.as_str()));
            }
        }
        while let Some((game, id)) = pending.pop() {
            if self
                .owners
                .entry(id.to_owned())
                .or_default()
                .insert(game.to_owned())
                && let Some(children) = edges.get(id)
            {
                pending.extend(children.iter().map(|&child| (game, child)));
            }
        }
        // Keep proposals separate. Prefer an actual kit edge over a game
        // reference, regardless of iteration order in the manifest.
        let mut parents = BTreeMap::new();
        let mut other_uses = BTreeSet::new();
        let sounds = self
            .entries
            .iter()
            .filter(|row| row.pin.schema == "atoll.sound" && !row.pin.tombstone)
            .map(|row| row.pin.id.as_str())
            .collect::<BTreeSet<_>>();
        for owner in self.entries.iter().filter(|e| !e.pin.tombstone) {
            if let Some(sound) = placed_sound(&owner.pin).filter(|id| sounds.contains(id)) {
                self.nested.insert(owner.selection());
                self.placements
                    .entry(sound.to_owned())
                    .or_default()
                    .push(words(&owner.pin.key));
                continue;
            }
            for edge in &owner.pin.dependencies {
                let key = (owner.draft.as_str(), edge.id.as_str());
                if owner.pin.schema == "atoll.kit" {
                    parents.insert(key, &owner.pin);
                } else {
                    if owner.pin.schema != "atoll.game" {
                        other_uses.insert(edge.id.as_str());
                    }
                    parents.entry(key).or_insert(&owner.pin);
                }
            }
        }
        for row in &self.entries {
            let id = row.pin.id.as_str();
            let parent = parents
                .get(&(row.draft.as_str(), id))
                .or_else(|| parents.get(&("", id)));
            if parent.is_some_and(|p| p.schema == "atoll.kit")
                && !other_uses.contains(id)
                && scaffold_stack(&row.pin)
            {
                self.nested.insert(row.selection());
            }
            if row.pin.schema == "atoll.game" && names::game_path(&row.pin.key).is_some() {
                continue;
            }
            let game = self.owners.get(id).and_then(|keys| {
                let first = keys
                    .iter()
                    .filter_map(|key| self.games.get(key))
                    .min_by_key(|name| name.to_lowercase())?;
                Some(match keys.len() {
                    1 => first.clone(),
                    several => format!("{first} and {} more", several - 1),
                })
            });
            let place = match (parent, game) {
                (Some(kit), Some(name)) if kit.schema == "atoll.kit" => {
                    let kit = words(&kit.key);
                    self.kits.insert(row.selection(), kit.clone());
                    format!("{kit} of {name}")
                }
                (_, Some(name)) => name,
                (Some(owner), None) => words(&owner.key),
                (None, None) => continue,
            };
            self.used_by.insert(row.selection(), place);
        }
    }

    // The list counts entry pins. A draft can also carry only pack files,
    // which the host checks when opening its review.
    pub(super) fn review_label(&self) -> Option<String> {
        (self.has_open_drafts || self.pending > 0).then(|| super::publish_label(self.pending))
    }

    pub(super) fn kinds(&self) -> Vec<Kind> {
        self.kinds_for("")
    }

    pub(super) fn in_game(&self, row: &Entry, game: &str) -> bool {
        game.is_empty()
            || self
                .owners
                .get(&row.pin.id)
                .is_some_and(|ids| ids.contains(game))
    }

    pub(super) fn creatable(&self, kinds: &[Kind]) -> Vec<Kind> {
        kinds
            .iter()
            .filter(|kind| self.versions.contains_key(&kind.schema))
            .cloned()
            .collect()
    }

    pub(super) fn kinds_for(&self, game: &str) -> Vec<Kind> {
        let mut counts = BTreeMap::<&str, BTreeSet<&str>>::new();
        // Keep existing pins reachable after an editorial restore. Their
        // schemas are readable even while the provider is unavailable.
        let mut absent = BTreeMap::new();
        for row in self
            .entries
            .iter()
            .filter(|row| self.in_game(row, game) && !self.nested.contains(&row.selection()))
        {
            if !self.versions.contains_key(&row.pin.schema) && !row.pin.schema.starts_with("atoll.")
            {
                absent.insert(row.pin.schema.clone(), row.pin.schema_version);
            }
            counts
                .entry(row.shelf(self))
                .or_default()
                .insert(&row.pin.id);
        }
        let mut kinds: Vec<_> = self
            .versions
            .iter()
            .filter_map(|(schema, versions)| {
                Some(Kind {
                    schema: schema.clone(),
                    version: *versions.last()?,
                    count: counts.get(schema.as_str()).map_or(0, BTreeSet::len),
                })
            })
            .collect();
        kinds.extend(absent.into_iter().map(|(schema, version)| Kind {
            count: counts.get(schema.as_str()).map_or(0, BTreeSet::len),
            schema,
            version,
        }));
        kinds.sort_by_key(|k| {
            (
                group(&k.schema).unwrap_or(usize::MAX),
                names::rank(&k.schema),
            )
        });
        kinds
    }

    /// The audit records edits at draft granularity. Read newest first and
    /// stop as soon as every change set in this library is accounted
    /// for. A vote, a later publish or a promotion is not another edit.
    pub(super) async fn edits(&self, cms: Cms) -> Result<BTreeMap<String, u64>, ApiError> {
        let mut order = BTreeMap::new();
        let mut wanted: BTreeMap<_, _> = self
            .entries
            .iter()
            .filter(|row| !row.origin.is_empty())
            .map(|row| {
                (
                    crate::kraken::api::evidence_key(&mut json!(row.origin)),
                    &row.origin,
                )
            })
            .collect();
        let mut cursor = None;
        while wanted.len() > 1 {
            let page = cms.audit(cursor.clone()).await?;
            for record in page.items {
                if matches!(
                    record.action.as_str(),
                    "kraken.draft.add"
                        | "kraken.draft.save"
                        | "kraken.draft.patch"
                        | "kraken.draft.rename"
                        | "kraken.draft.tombstone"
                        | "kraken.entry.restore"
                ) && let Some(origin) = wanted.remove(&record.target)
                {
                    order.insert(origin.clone(), record.sequence);
                }
            }
            if page.next_cursor.is_none() || page.next_cursor == cursor {
                break;
            }
            cursor = page.next_cursor;
        }
        Ok(order)
    }

    pub(super) fn visible<'a>(
        &'a self,
        schema: &str,
        filters: &Filters,
        faces: &Faces,
    ) -> Vec<(&'a Entry, String)> {
        let term = filters.search.trim().to_lowercase();
        let mut seen = BTreeSet::new();
        let mut rows = Vec::new();
        // draft.list returns newest proposals first. Filtering comes before
        // grouping, so Published can still open the deployed version.
        for row in self.entries.iter().filter(|r| r.shelf(self) == schema) {
            let label = row.label(self, faces);
            if !self.nested.contains(&row.selection())
                && row.matches(filters, &label, &term, self)
                && seen.insert(&row.pin.id)
            {
                rows.push((row, label));
            }
        }
        rows.sort_by_cached_key(|(_, label)| label.to_lowercase());
        rows
    }
}

pub(super) fn recent_first(rows: &mut [(&Entry, String)], edits: &BTreeMap<String, u64>) {
    // The change list itself is ordered by its time-sortable draft IDs.
    // Keep that order when the role cannot read audit evidence.
    rows.sort_by(|(a, _), (b, _)| {
        edits
            .get(&b.origin)
            .cmp(&edits.get(&a.origin))
            .then_with(|| b.origin.cmp(&a.origin))
    });
}

pub(super) type Faces = BTreeMap<String, Rc<Face>>;

#[derive(Clone, PartialEq)]
pub(super) struct Face {
    pub name: String,
    pub picture: Option<(String, Value)>,
}

impl Face {
    pub(super) async fn load(cms: Cms, entry: &Entry, data: &Catalog) -> Result<Self, ApiError> {
        let mut row = entry.read(cms).await?;
        let name = title(&entry.pin.key, &row["payload"]);
        let schema = &entry.pin.schema;
        if schema == "atoll.mob"
            && let Some(rig) = row["payload"]["model"].as_str()
        {
            // Mob models resolve in the very same proposal or published
            // manifest. A different draft might refer to a different rig.
            if entry.draft.is_empty() {
                if let Some(source) = data
                    .entries
                    .iter()
                    .find(|r| r.draft.is_empty() && r.pin.id == rig)
                {
                    row = source.read(cms).await?;
                }
            } else {
                row = cms
                    .read("draft.entry", json!({"id":rig,"draft_id":entry.draft}))
                    .await?;
            }
        }
        let family = row["schema"].as_str().unwrap_or_default().to_owned();
        let picture = picture::card(&family, row["payload"].take()).map(|file| (family, file));
        Ok(Self { name, picture })
    }
}
