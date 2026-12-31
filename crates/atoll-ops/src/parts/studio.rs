//! What Studio shows of the installed parts. A page is a description, so
//! each person gets a copy without the controls that are closed to them.
//! Recipes are for people who may see the installed parts.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use atoll_part::{
    ActiveSet, Definition, HostKind, Kind,
    page::{Area, Page},
    recipe::{Recipe, Signature},
};
use atoll_store::{ReadTransaction, Storage, parts::InstalledSet};
use atoll_types::{ApiError, ErrorCode, NetworkId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    active::{changed, damaged, load, usable},
    change::fill,
    invalid, network,
    view::{Empty, Rows, rows},
};
use crate::{Context, Operation, ReadOperation, Risk, WriteServices};

const SEE_PARTS: &str = "parts.read";
const WRITE_CONTENT: &str = "cms.write";
/// Studio asks these for the names in a picker. A page does not declare them.
const ENTRIES: [&str; 2] = ["kraken.entry.search", "kraken.draft.diff"];
const PLAYERS: [&str; 2] = ["player.list", "player.lookup"];

/// One generation of the parts and what this caller can use in it.
#[derive(Clone)]
pub(crate) struct Directory {
    /// Absent as long as the network never had a part.
    pub(crate) active: Option<ActiveSet>,
    /// Each operation with the right that it needs.
    pub(crate) operations: Arc<BTreeMap<String, String>>,
}

impl Directory {
    /// Caller and part both need the right. Neither lends it to the other.
    fn visible(&self, page: &Page, rights: &BTreeSet<String>) -> Option<(Page, BTreeSet<String>)> {
        let allowed = |name: &str| {
            self.operations
                .get(name)
                .is_some_and(|right| rights.contains(right))
        };
        let page = page.only(allowed)?;
        let mut operations = page
            .operations()
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        for (picks, names) in [
            (page.picks_entries(), ENTRIES),
            (page.picks_players(), PLAYERS),
        ] {
            let pickers = names.into_iter().filter(|name| picks && allowed(name));
            operations.extend(pickers.map(str::to_owned));
        }
        (!operations.is_empty()).then_some((page, operations))
    }
}

fn current(
    tx: &impl ReadTransaction,
    network: NetworkId,
    active: &ActiveSet,
) -> Result<InstalledSet, ApiError> {
    let (_, set) = load(tx, network)?;
    if set.generation != active.generation() {
        return Err(changed());
    }
    Ok(set)
}

fn closed() -> ApiError {
    ApiError::new(
        ErrorCode::NotFound,
        "This page is off or you have no access to it",
    )
}

#[derive(Default, Serialize, JsonSchema)]
pub(super) struct Listed {
    /// Pass this to part.studio.get and part.recipe.save.
    generation: u64,
    items: Vec<Item>,
    /// What a click can send to a part, if you may write content.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    words: Vec<Word>,
    /// What a menu can show in place of pages, if you may write content.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lists: Vec<Rows>,
}

#[derive(Serialize, JsonSchema)]
struct Word {
    word: String,
    /// What the click does, such as Accept a quest.
    label: String,
    /// Type of the entry that belongs to the click.
    entry: String,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Item {
    /// A page with at least one control that you can use.
    Page {
        /// Part that supplies it. Show this next to the title, which the part
        /// chooses itself.
        part: String,
        address: String,
        title: String,
        /// Place in Studio's navigation.
        area: Area,
        /// Operations that you can use on this page.
        operations: BTreeSet<String>,
    },
    /// A recipe of a part that is switched on.
    Recipe {
        part: String,
        recipe: String,
        title: String,
    },
}

// A recipe has no title of its own. Its permanent name says what it does.
fn title(id: &str) -> String {
    let name = id.rsplit('.').next().unwrap_or(id).replace('_', " ");
    let mut letters = name.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

pub(super) struct List;
pub(super) struct Get;

impl Operation for List {
    type Input = Empty;
    type Output = Listed;
    const NAME: &'static str = "part.studio.list";
    const SUMMARY: &'static str = "List the pages, words, lists and recipes of installed parts";
    const DESCRIPTION: &'static str = "See which pages of installed parts you can open in the selected network and which operations you can use on each. If you may write content, the words that a click can send with an entry and the lists that a menu can show to players are listed too. Recipes are listed if you may see the installed parts.";
    const CAPABILITY: &'static str = "network.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    fn read_grants(output: &Listed) -> &'static [&'static str] {
        let recipes = output
            .items
            .iter()
            .any(|item| matches!(item, Item::Recipe { .. }));
        let offers = !output.words.is_empty() || !output.lists.is_empty();
        match (recipes, offers) {
            (true, true) => &[SEE_PARTS, WRITE_CONTENT],
            (true, false) => &[SEE_PARTS],
            (false, true) => &[WRITE_CONTENT],
            (false, false) => &[],
        }
    }

    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Listed, ApiError> {
        let network = network(ctx)?;
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            let directory = ctx.service::<Directory>()?;
            let Some(active) = &directory.active else {
                return Ok(Listed::default());
            };
            let store = &ctx.service::<WriteServices>()?.store;
            Ok(store.preview_write(|tx| {
                let set = current(tx, network, active)?;
                let recipes = ctx.principal.authorize(SEE_PARTS, Some(tx)).is_ok();
                let writes = ctx.principal.authorize(WRITE_CONTENT, Some(tx)).is_ok();
                let mut listed = Listed {
                    generation: active.generation(),
                    ..Listed::default()
                };
                for part in active.parts() {
                    let installed = set.parts.get(&part.manifest.id).ok_or_else(changed)?;
                    // An author needs no right to see the installed parts to
                    // use what they offer.
                    if writes {
                        for (entry, words) in &installed.offers.words {
                            listed.words.extend(words.iter().map(|(word, label)| Word {
                                word: word.clone(),
                                label: label.clone(),
                                entry: entry.clone(),
                            }));
                        }
                        listed.lists.extend(rows(installed));
                    }
                    let rights = if part.documents.pages.is_empty() {
                        BTreeSet::new()
                    } else {
                        usable(&ctx, tx, network, installed)?
                    };
                    for (_, item) in &part.manifest.provide {
                        if let Some(page) = part.documents.pages.get(&item.id) {
                            let Some((page, operations)) = directory.visible(page, &rights) else {
                                continue;
                            };
                            listed.items.push(Item::Page {
                                part: part.manifest.id.clone(),
                                address: page.address,
                                title: page.title,
                                area: page.area,
                                operations,
                            });
                        } else if recipes && part.documents.recipes.contains_key(&item.id) {
                            listed.items.push(Item::Recipe {
                                part: part.manifest.id.clone(),
                                recipe: item.id.clone(),
                                title: title(&item.id),
                            });
                        }
                    }
                }
                Ok(listed)
            })?)
        })
        .await
        .map_err(atoll_store::Error::from)?
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Open {
    /// Generation of the list that named this page or recipe.
    generation: u64,
    /// Address of a page.
    address: Option<String>,
    /// Name of a recipe, in place of an address.
    recipe: Option<String>,
}

/// A page with its schemas, or a recipe with everything needed to edit it.
#[derive(Default, Serialize, JsonSchema)]
pub(super) struct Opened {
    /// The page without the controls that you cannot use.
    #[serde(skip_serializing_if = "Option::is_none")]
    page: Option<Page>,
    /// Types that the page's forms edit.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    definitions: BTreeMap<String, Value>,
    /// Part that the page or recipe belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    /// The recipe that runs now.
    #[serde(skip_serializing_if = "Option::is_none")]
    saved: Option<Value>,
    /// The recipe without your changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    original: Option<Value>,
    /// Steps in use, and others with the same inputs and outputs.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    signatures: BTreeMap<String, Signature>,
    /// Plain words for steps and events of Atoll.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<String, String>,
}

impl Operation for Get {
    type Input = Open;
    type Output = Opened;
    const NAME: &'static str = "part.studio.get";
    const SUMMARY: &'static str = "Open a page or a recipe of an installed part";
    const DESCRIPTION: &'static str = "Pass the generation from part.studio.list and either an address or a recipe. A page comes without the controls that you cannot use. A recipe comes in its current and its original version, with the steps that can take each other's place.";
    const CAPABILITY: &'static str = "network.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Get {
    fn read_grants(output: &Opened) -> &'static [&'static str] {
        if output.saved.is_some() {
            &[SEE_PARTS]
        } else {
            &[]
        }
    }

    async fn execute(&self, ctx: &Context, input: Open) -> Result<Opened, ApiError> {
        let network = network(ctx)?;
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            let directory = ctx.service::<Directory>()?;
            let active = directory.active.as_ref().ok_or_else(closed)?;
            if active.generation() != input.generation {
                return Err(changed());
            }
            match (&input.address, &input.recipe) {
                (Some(address), None) => page(&ctx, network, directory, active, address),
                (None, Some(name)) => {
                    ctx.principal.authorize(SEE_PARTS, None)?;
                    recipe(&ctx, network, active, name)
                }
                _ => Err(invalid("Choose one address or one recipe")),
            }
        })
        .await
        .map_err(atoll_store::Error::from)?
    }
}

fn page(
    ctx: &Context,
    network: NetworkId,
    directory: &Directory,
    active: &ActiveSet,
    address: &str,
) -> Result<Opened, ApiError> {
    let (part, page) = active
        .parts()
        .find_map(|part| {
            let mut pages = part.documents.pages.values();
            Some((part, pages.find(|page| page.address == address)?))
        })
        .ok_or_else(closed)?;
    let store = &ctx.service::<WriteServices>()?.store;
    let rights = store.preview_write(|tx| {
        let set = current(tx, network, active)?;
        let part = set.parts.get(&part.manifest.id).ok_or_else(changed)?;
        Ok(usable(ctx, tx, network, part)?)
    })?;
    let (page, _) = directory.visible(page, &rights).ok_or_else(closed)?;
    let mut definitions = BTreeMap::new();
    for id in page.definitions() {
        let schema = definition(active, id).ok_or_else(damaged)?;
        let schema = serde_json::to_value(schema).map_err(atoll_store::Error::from)?;
        definitions.insert(id.to_owned(), schema);
    }
    Ok(Opened {
        owner: Some(part.manifest.id.clone()),
        page: Some(page),
        definitions,
        ..Default::default()
    })
}

fn definition(active: &ActiveSet, id: &str) -> Option<Definition> {
    let own = active
        .parts()
        .find_map(|part| part.documents.definitions.get(id));
    if let Some(definition) = own {
        return Some(definition.clone());
    }
    let host = atoll_part::catalogue().ok()?.get(id)?;
    (host.kind == HostKind::Type).then(|| Definition {
        version: host.version,
        json_schema: host.output.clone(),
        references: BTreeMap::new(),
        players: vec![],
        migrations: BTreeMap::new(),
        rhythm: None,
    })
}

fn recipe(
    ctx: &Context,
    network: NetworkId,
    active: &ActiveSet,
    name: &str,
) -> Result<Opened, ApiError> {
    let (owner, item) = active
        .contribution(name)
        .filter(|(_, item)| matches!(item.kind, Kind::Recipe {}))
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotFound,
                "No part that is switched on has this recipe",
            )
        })?;
    let store = &ctx.service::<WriteServices>()?.store;
    let set = store.read(|tx| Ok(current(tx, network, active)?))?;
    let part = set.parts.get(&owner.manifest.id).ok_or_else(changed)?;
    let file = owner.file(&item.file).map_err(|_| damaged())?;
    let mut original: Value = serde_json::from_slice(&file).map_err(|_| damaged())?;
    let mut saved = part.recipes.get(name).unwrap_or(&original).clone();
    let mut filled = active
        .resolution()
        .bindings
        .get(name)
        .cloned()
        .unwrap_or_default();
    if let Some(choices) = part.choices.get(name) {
        fill(&mut saved, choices);
        filled.retain(|step, _| !choices.contains_key(step));
    }
    // What the folder of another part fills is as supplied for this network.
    for document in [&mut saved, &mut original] {
        fill(document, &filled);
    }

    let steps = active.steps(owner);
    let mut signatures = BTreeMap::new();
    let mut names = BTreeSet::new();
    for document in [&saved, &original] {
        let recipe = Recipe::deserialize(document).map_err(|_| damaged())?;
        names.extend(recipe.on.map(|on| on.event));
        for step in recipe.steps {
            let ports = steps.get(&step.uses).cloned();
            if let Some(ports) = ports.or_else(|| active.step(&step.uses)) {
                signatures.insert(step.uses, ports);
            }
        }
    }
    let used = signatures.values().cloned().collect::<Vec<_>>();
    for (id, ports) in steps {
        if id != name && used.contains(&ports) {
            signatures.insert(id, ports);
        }
    }
    names.extend(signatures.keys().cloned());
    let labels = names
        .into_iter()
        .filter_map(|name| {
            let words = label(&name)?.to_owned();
            Some((name, words))
        })
        .collect();
    Ok(Opened {
        owner: Some(owner.manifest.id.clone()),
        saved: Some(saved),
        original: Some(original),
        signatures,
        labels,
        ..Default::default()
    })
}

/// A part's own names speak for themselves. Those of Atoll get a sentence.
fn label(name: &str) -> Option<&'static str> {
    Some(match name {
        "appeal.decided" => "When an appeal is decided.",
        "appeal.filed" => "When a player appeals.",
        "atoll.clock.wake" => "When the time that this part set has come.",
        "atoll.entry.released" => "When an entry goes live.",
        "atoll.entry.retired" => "When an entry is taken down.",
        "atoll.figure.clicked" => "When a player clicks a character or a floating text.",
        "atoll.interaction.accepted" => "When a player uses something in the world or in a menu.",
        "atoll.notify" => "Send the player a message.",
        "atoll.round.confirmed" => "When the result of a round is certain.",
        "case.escalated" => "When a report goes to a higher level.",
        "case.opened" => "When a report comes in.",
        "kraken.release.published" => "When content is published.",
        "kraken.release.rolled_back" => "When content goes back to an earlier version.",
        "map.release.published" => "When a map is published.",
        "sanction.decided" => "When staff decide on a warning, mute or ban.",
        _ => return None,
    })
}

#[test]
fn every_event_and_step_of_atoll_has_a_sentence() {
    let host = atoll_part::catalogue().unwrap();
    let silent = host
        .iter()
        .filter(|(_, item)| matches!(item.kind, HostKind::Event | HostKind::Action))
        .filter(|(name, _)| label(name).is_none_or(|text| !text.ends_with('.')))
        .collect::<Vec<_>>();
    assert!(silent.is_empty(), "{silent:?}");
    assert_eq!(title("trail.turn_in"), "Turn in");
    assert_eq!(title("trail"), "Trail");
}
