//! From chosen values to Kraken entries, and from saved entries back to the
//! exact thing that is tested, deployed and published.

use std::{
    collections::BTreeMap,
    sync::{Arc, OnceLock},
};

use atoll_kraken::{
    ContentKey, Kraken, ReleaseManifest, RevisionMetadata,
    builtin::{
        GAME, Game, GameMap, ITEM, KIT, Kit, KitEntry, KitEntryId, KitSlot, MAP, Map, PlayerBounds,
        REWARD, RequiredSpawn, Reward, RewardGrant, Setting, SettingInput, SettingValue, in_pack,
        validation::{self, Target, Targets},
    },
    canonical_json,
    distribution::ReleaseTrial,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, WriteTx};
use atoll_types::{ApiError, ContentId, ErrorCode, NetworkId};
use atoll_world::{MapMetadata, MapStore};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{
    MAX_BUILDS, Published, Pushed, Record, Runtime, SuiteBy, conflict, hash, records, save,
    scenario::{GuestManifest, SUITE_VERSION, Scenario},
    template::{Issue, Template, Values, kit_slot, kit_spec, refuse, seats},
};

mod terrain;
pub(super) use terrain::{PinnedBlocks, pinned_blocks};
mod trial_items;
pub use trial_items::TrialItems;

/// One entry of a generated game.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ManifestEntry {
    /// Kraken schema.
    pub schema: String,
    /// Digest of the payload.
    #[schemars(with = "String")]
    pub digest: BlobId,
}

/// What a scaffold produces. Equal input gives equal bytes on every surface:
/// nothing in here is random or depends on the time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BuildManifest {
    /// Layout of this manifest.
    pub format: u32,
    /// Source template.
    pub template: Template,
    /// Game key.
    pub key: String,
    /// Display name.
    pub name: String,
    /// The pinned development build.
    #[schemars(with = "String")]
    pub component: BlobId,
    /// Content-addressed world.
    #[schemars(with = "String")]
    pub world: BlobId,
    /// Kraken entries by key. The digest of the game leaves out the revision
    /// number of its map entry, and the map is the world above.
    pub entries: BTreeMap<String, ManifestEntry>,
    /// How the component is started.
    pub guest: GuestManifest,
    /// The suite of `game.test`.
    pub scenario: Scenario,
    /// Seed of the suite.
    pub seed: u64,
}

/// Exactly what a report is evidence for.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    /// Digest over the keys and payloads of the game and all it uses.
    #[schemars(with = "String")]
    pub definition: BlobId,
    /// Component digest.
    #[schemars(with = "String")]
    pub component: BlobId,
    /// Map revision.
    #[schemars(with = "String")]
    pub world: BlobId,
    /// Digest of the settings and capabilities the component is started with.
    #[schemars(with = "String")]
    pub manifest: BlobId,
    /// Digest of the bot script, including the world, rules and seed for a Ghost House template walk.
    #[schemars(with = "String")]
    pub scenario: BlobId,
    /// Server executable.
    #[schemars(with = "String")]
    pub runtime: BlobId,
    /// Version of Atoll that ran the test.
    pub runtime_version: String,
    /// Version of the checks.
    pub suite: String,
    /// Seed of the match.
    pub seed: u64,
}

/// An entry to write.
#[derive(Clone)]
pub(super) struct Entry {
    pub(super) id: ContentId,
    pub(super) key: ContentKey,
    pub(super) schema: &'static str,
    pub(super) payload: Value,
}

/// Everything a scaffold writes, except the map entry, which exists only once
/// its world is published.
pub(super) struct Generated {
    pub(super) entries: Vec<Entry>,
    pub(super) files: BTreeMap<String, &'static [u8]>,
    pub(super) game: Game,
    pub(super) manifest: BuildManifest,
}

/// Content keys of a game share the prefix `games:<key>/`.
pub(super) fn content_key(game: &str, path: &str) -> Result<ContentKey, ApiError> {
    format!("games:{game}/{path}")
        .parse()
        .map_err(|_| refuse(&[Issue::new("/key", "use lowercase letters, digits, - and _")]))
}

/// Identities follow from the key, so a second scaffold revises the entries of
/// the first one.
fn derived(key: &str) -> u128 {
    let digest = blake3::derive_key("atoll game scaffold v1", key.as_bytes());
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    u128::from_be_bytes(id)
}

pub(super) fn content_id(key: &ContentKey) -> ContentId {
    ContentId::from_ulid(derived(key.as_str()).into())
}

fn asset(id: BlobId) -> Result<atoll_content::AssetHash, ApiError> {
    id.to_string()
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Cannot encode a digest"))
}

fn blob(hash: &atoll_content::AssetHash) -> Result<BlobId, ApiError> {
    hash.to_string()
        .parse()
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Unreadable digest"))
}

pub(super) fn version_label(component: BlobId) -> String {
    component.to_string().chars().take(16).collect()
}

/// Keep the description and terrain of one revision together. Only Ghost
/// House walks the blocks. Other templates follow their named waypoints.
pub(super) struct BotMap {
    pub(super) metadata: MapMetadata,
    pub(super) blocks: Option<PinnedBlocks>,
}

impl BotMap {
    pub(super) fn terrain(&self) -> Result<&PinnedBlocks, Issue> {
        self.blocks
            .as_ref()
            .ok_or_else(|| Issue::new("/map", "The saved terrain is missing."))
    }

    pub(super) fn load(
        store: &Store,
        template: Template,
        world: BlobId,
        metadata: MapMetadata,
    ) -> Result<Self, ApiError> {
        let blocks = (template == Template::GhostHouse)
            .then(|| pinned_blocks(store, world))
            .transpose()?;
        Ok(Self { metadata, blocks })
    }

    fn scenario(
        &self,
        template: Template,
        guest: &mut GuestManifest,
        players: u32,
        seed: u64,
        pushed: Option<&Pushed>,
    ) -> Result<Scenario, Issue> {
        // An author's script can replace the walk, but the live draw still
        // needs a route to every key block on this revision.
        if template == Template::GhostHouse {
            let blocks = self.terrain()?;
            if let Some(draws) = super::template::check_vaults(
                &self.metadata,
                |at| blocks.get(&at),
                Some((&guest.settings, players as usize)),
            )? {
                if guest.settings.len() >= 64 {
                    return Err(Issue::new(
                        "/settings",
                        "Leave one setting free for playable vault draws.",
                    ));
                }
                guest.settings.insert("vault_draws".into(), draws);
            }
        }
        match pushed.and_then(|p| p.scenario.as_ref()) {
            Some(script) => Ok(script.clone()),
            None => template.scenario_for(&guest.settings, seed, self),
        }
    }
}

// Publish checks the game during preparation, preview and submission, and
// deploy and reload check it again on apply. Keep at most one terrain in
// memory for this action, even when a draft contains many games.
struct Walk {
    world: BlobId,
    seed: u64,
    players: u32,
    draws: Option<String>,
    settings: BTreeMap<String, String>,
    map: Arc<BotMap>,
    scenario: Scenario,
}

pub(super) fn with_walk(ctx: &crate::Context) -> crate::Context {
    ctx.clone().with_service(OnceLock::<Walk>::new())
}

pub(super) struct Source<'a> {
    pub(super) template: Template,
    pub(super) key: &'a str,
    pub(super) name: &'a str,
    pub(super) values: &'a Values,
    pub(super) seed: u64,
    pub(super) component: BlobId,
    pub(super) world: BlobId,
    pub(super) map: &'a BotMap,
    /// Capabilities and suite of a pushed build.
    pub(super) pushed: Option<&'a Pushed>,
}

/// The one generator behind every surface.
pub(super) fn generate(source: &Source<'_>) -> Result<Generated, ApiError> {
    let Source {
        template,
        key,
        values,
        ..
    } = *source;
    let metadata = &source.map.metadata;
    let mut entries: Vec<Entry> = Vec::new();
    let mut add = |path: String, schema, payload: Value| -> Result<ContentId, ApiError> {
        let key = content_key(key, &path)?;
        let id = content_id(&key);
        if !entries.iter().any(|entry| entry.id == id) {
            entries.push(Entry {
                id,
                key,
                schema,
                payload,
            });
        }
        Ok(id)
    };

    let (mut settings_schema, mut settings) = template.settings(values);
    let mut specs = BTreeMap::new();
    for (team, stacks) in template.kits(values).iter() {
        let mut kit = Kit {
            inventory_slots: stacks
                .iter()
                .filter(|s| s.slot < 36)
                .map(|s| s.slot + 1)
                .max()
                .unwrap_or(1)
                .max(9),
            entries: Vec::new(),
            cooldown_seconds: None,
        };
        for stack in stacks {
            let slot = kit_slot(stack.slot);
            let (item, identity) = if let Ok(id) = stack.item.parse::<ContentId>() {
                let occurrence = kit.entries.iter().filter(|entry| entry.item == id).count();
                (id, format!("{id}/{occurrence}"))
            } else {
                let (path, payload) = vanilla(&stack.item, slot);
                (add(path, ITEM, payload)?, stack.slot.to_string())
            };
            kit.entries.push(KitEntry {
                id: KitEntryId::from_ulid(derived(&format!("{key}/kit/{team}/{identity}")).into()),
                slot,
                item,
                quantity: stack.quantity,
                places: None,
            });
        }
        let materials: Vec<String> = stacks.iter().map(|s| s.item.clone()).collect();
        specs.insert(
            team.clone(),
            kit_spec(&kit, |i| materials.get(i).cloned()).map_err(|issue| refuse(&[issue]))?,
        );
        let id = add(format!("kit/{team}"), KIT, crate::encode(&kit)?)?;
        settings_schema.insert(
            format!("kit_{team}"),
            Setting::Reference {
                target: KIT.into(),
                default: None,
            },
        );
        settings.insert(format!("kit_{team}"), SettingInput::Reference(id));
    }
    for (name, &amount) in &values.rewards {
        let reward = Reward {
            grants: vec![RewardGrant::Currency {
                currency: "games:tokens"
                    .parse()
                    .map_err(|_| ApiError::new(ErrorCode::Internal, "Invalid currency"))?,
                amount,
            }],
        };
        let id = add(format!("reward/{name}"), REWARD, crate::encode(&reward)?)?;
        settings_schema.insert(
            format!("reward_{name}"),
            Setting::Reference {
                target: REWARD.into(),
                default: None,
            },
        );
        settings.insert(format!("reward_{name}"), SettingInput::Reference(id));
    }

    let bundle = super::bundle::load(template)?;
    entries.extend(bundle.entries);
    let (initial_phase, phases) = template.phases();
    let map_key = content_key(key, "map")?;
    let game = Game {
        component: asset(source.component)?,
        pack: None,
        models: Vec::new(),
        map: GameMap {
            id: content_id(&map_key),
            revision: 1,
            spawns: metadata
                .spawns
                .iter()
                .map(|(id, spawn)| {
                    (
                        id.clone(),
                        RequiredSpawn {
                            purpose: spawn.purpose.clone(),
                            team: spawn.team.clone(),
                        },
                    )
                })
                .collect(),
            regions: metadata.regions.keys().cloned().collect(),
            objectives: metadata.objectives.keys().cloned().collect(),
        },
        players: PlayerBounds {
            min: if template == Template::GhostHouse && values.numbers["house"] == 0 {
                metadata.players.min.max(2)
            } else {
                metadata.players.min
            },
            max: seats(values),
        },
        teams: values
            .teams
            .iter()
            .map(|(team, &max)| (team.clone(), PlayerBounds { min: 1, max }))
            .collect(),
        initial_phase: initial_phase.into(),
        phases,
        events: Vec::new(),
        settings_schema,
        settings,
        dependencies: bundle.dependencies,
        loot_tables: BTreeMap::new(),
    };
    let mut guest = GuestManifest {
        game: key.into(),
        version: version_label(source.component),
        capabilities: source
            .pushed
            .map_or_else(|| template.capabilities(), |p| p.capabilities.clone()),
        secrets: source.pushed.map(|p| p.secrets.clone()).unwrap_or_default(),
        settings: template
            .guest_settings(&game, &specs, metadata)
            .map_err(|issue| refuse(&[issue]))?,
    };
    let scenario = source
        .map
        .scenario(
            template,
            &mut guest,
            game.players.max,
            source.seed,
            source.pushed,
        )
        .map_err(|issue| refuse(&[issue]))?;
    let mut listed = entries
        .iter()
        .map(|entry| {
            // The digest that Kraken gives this entry, whatever order its
            // fields have here. Two that differ mean a change made in Content.
            let payload = canonical_json(&entry.payload).map_err(atoll_store::Error::from)?;
            Ok((
                entry.key.to_string(),
                ManifestEntry {
                    schema: entry.schema.into(),
                    digest: BlobId::digest(&payload),
                },
            ))
        })
        .collect::<Result<BTreeMap<_, _>, ApiError>>()?;
    listed.insert(
        content_key(key, "game")?.to_string(),
        ManifestEntry {
            schema: GAME.into(),
            digest: hash(&game)?,
        },
    );
    Ok(Generated {
        entries,
        files: bundle.files,
        game,
        manifest: BuildManifest {
            format: 1,
            template,
            key: key.into(),
            name: source.name.into(),
            component: source.component,
            world: source.world,
            entries: listed,
            guest,
            scenario,
            seed: source.seed,
        },
    })
}

fn vanilla(material: &str, slot: KitSlot) -> (String, Value) {
    let name = material.trim_start_matches("minecraft:");
    let mut path = format!("item/{name}");
    let mut payload = json!({"display_name": [{"text": title(name)}], "material": material});
    if let KitSlot::Equipment(worn) = slot {
        path.push_str(&format!("/{worn:?}").to_ascii_lowercase());
        payload["components"] = json!({"equippable": {"slot": worn}, "max_stack_size": 1});
    }
    (path, payload)
}

fn title(item: &str) -> String {
    let words = item.replace('_', " ");
    let mut chars = words.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// A saved entry with its payload.
pub(super) struct Row {
    pub(super) key: String,
    pub(super) schema: String,
    schema_version: u32,
    revision: u64,
    digest: BlobId,
    dependencies: Vec<ContentId>,
    payload: Value,
}

impl Row {
    pub(super) fn game_payload(&self) -> std::borrow::Cow<'_, Value> {
        atoll_kraken::builtin::game_payload(self.schema_version, &self.payload)
    }

    pub(super) fn payload(&self) -> &Value {
        &self.payload
    }
}

/// The game and all it uses, as saved.
pub(super) type Rows = BTreeMap<ContentId, Row>;

fn row(store: &Store, saved: &RevisionMetadata) -> Result<Row, ApiError> {
    let bytes = store
        .blobs()
        .get(saved.digest)
        .map_err(atoll_store::Error::from)?;
    Ok(Row {
        key: saved.key.to_string(),
        schema: saved.schema.clone(),
        schema_version: saved.schema_version,
        revision: saved.revision,
        digest: saved.digest,
        dependencies: saved.dependencies.iter().map(|edge| edge.id).collect(),
        payload: serde_json::from_slice(&bytes)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "Unreadable game entry"))?,
    })
}

/// Follow the references of the game entry. Entries of `edited` win over the
/// authored heads.
pub(super) fn collect(
    store: &Store,
    cms: &Kraken,
    game: ContentId,
    edited: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<Rows, ApiError> {
    collect_from(store, Some(cms), game, edited)
}

/// A published snapshot must be complete on its own. Never fill gaps from
/// the author's newer heads, even when an older release is selected.
pub(super) fn published_rows(
    store: &Store,
    key: &str,
    release: &ReleaseManifest,
) -> Result<Rows, ApiError> {
    let id = content_id(&content_key(key, "game")?);
    collect_from(store, None, id, &release.content)
}

fn collect_from(
    store: &Store,
    cms: Option<&Kraken>,
    game: ContentId,
    edited: &BTreeMap<ContentId, RevisionMetadata>,
) -> Result<Rows, ApiError> {
    let mut rows = Rows::new();
    let mut open = vec![game];
    while let Some(id) = open.pop() {
        if rows.contains_key(&id) {
            continue;
        }
        let head;
        let (saved, dependencies) = if let Some(saved) = edited.get(&id)
            && (cms.is_some() || !saved.tombstone)
        {
            (row(store, saved)?, &saved.dependencies)
        } else if let Some(cms) = cms {
            let Some(found) = cms.get(id, None)? else {
                // The check of the entry that names it reports the field.
                continue;
            };
            head = found;
            (
                Row {
                    key: head.key.to_string(),
                    schema: head.schema.clone(),
                    schema_version: head.schema_version,
                    revision: head.revision,
                    digest: head.digest,
                    dependencies: head.dependencies.iter().map(|edge| edge.id).collect(),
                    payload: head.payload.clone(),
                },
                &head.dependencies,
            )
        } else {
            return Err(
                conflict("The release does not contain this game and all its entries")
                    .with_guidance("Test and publish the game, then select that release."),
            );
        };
        rows.insert(id, saved);
        if rows.len() > 512 {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "A game uses at most 512 entries",
            ));
        }
        open.extend(dependencies.iter().map(|edge| edge.id));
    }
    Ok(rows)
}

/// A game that passed every check of its definition.
pub(super) struct Definition {
    /// A push can restore the stock walk and publish the checked snapshot.
    pub(super) bot_map: Arc<BotMap>,
    pub(super) source_map: Option<super::saved_map::Pin>,
    /// Optional resources of the game, including those brought by a template.
    pub(super) resources: BTreeMap<ContentId, BlobId>,
    /// Whether a Java pack carries anything for this game. A text needs none.
    pub(super) packed: bool,
    /// Required released stacks, pinned to the item revisions tested with this build.
    pub(super) items: BTreeMap<ContentId, BlobId>,
    pub(super) trial_items: Option<TrialItems>,
    /// Process requirement from the tested definition, independent of guest permissions.
    pub(super) dynamic_light: bool,
    pub(super) guest: GuestManifest,
    pub(super) scenario: Scenario,
    pub(super) suite: SuiteBy,
    pub(super) candidate: Candidate,
    pub(super) digest: BlobId,
    pub(super) players: PlayerBounds,
    pub(super) teams: BTreeMap<String, PlayerBounds>,
    /// Published world the map entry names.
    pub(super) map: (String, String),
}

fn decode<T: DeserializeOwned>(row: &Row) -> Result<T, Issue> {
    T::deserialize(&row.payload).map_err(|_| Issue {
        entry: Some(row.key.clone()),
        ..Issue::new("", "this entry cannot be read")
    })
}

/// Check the entries of a game and derive what runs. Every issue names the
/// entry and the field to repair.
pub(super) fn resolve(
    tx: &impl ReadTransaction,
    ctx: &crate::Context,
    cms: &Kraken,
    record: &Record,
    key: &str,
    rows: &Rows,
    runtime: Runtime,
) -> Result<Result<Definition, Vec<Issue>>, ApiError> {
    let id = content_id(&content_key(key, "game")?);
    let Some(game_row) = rows.get(&id) else {
        return Ok(Err(vec![Issue::new(
            "",
            "this game has no entries, because its draft was discarded. Scaffold it again",
        )]));
    };
    let targets: Targets = rows
        .iter()
        .map(|(id, row)| {
            (
                *id,
                Target {
                    schema: row.schema.clone(),
                    schema_version: row.schema_version,
                    revision: row.revision,
                    payload: row.payload.clone(),
                },
            )
        })
        .collect();
    let batch = atoll_kraken::operations::DraftBatch::load(tx, cms, None)?;
    let mut issues = Vec::new();
    for row in rows
        .values()
        .filter(|row| [GAME, MAP, KIT, REWARD].contains(&row.schema.as_str()))
    {
        let schema = batch.schema(tx, &row.schema, row.schema_version)?;
        if let Err(problem) = validation::check(&schema, &row.payload, &targets, &|_| false) {
            issues.push(Issue {
                path: problem.path,
                message: problem.message,
                entry: Some(row.key.clone()),
            });
        }
    }
    if !issues.is_empty() {
        return Ok(Err(issues));
    }
    Ok(derive(ctx, tx, record, key, game_row, rows, runtime)?.map_err(|issue| vec![issue]))
}

fn derive(
    ctx: &crate::Context,
    tx: &impl ReadTransaction,
    record: &Record,
    key: &str,
    game_row: &Row,
    rows: &Rows,
    runtime: Runtime,
) -> Result<Result<Definition, Issue>, ApiError> {
    let at_game = |issue: Issue| Issue {
        entry: issue.entry.or_else(|| Some(game_row.key.clone())),
        ..issue
    };
    let parts = || -> Result<_, Issue> {
        let game = Game::deserialize(game_row.game_payload().as_ref())
            .map_err(|_| Issue::new("", "this game cannot be read"))?;
        let map_row = rows
            .get(&game.map.id)
            .ok_or_else(|| at_game(Issue::new("/map/id", "select a live map")))?;
        let map: Map = decode(map_row)?;
        let mut kits = BTreeMap::new();
        let mut items = BTreeMap::new();
        let settings = game
            .typed_settings()
            .map_err(|p| at_game(Issue::new(p.path, p.message)))?;
        // Legacy definitions have no switch. Only a declared Boolean can opt in.
        let dynamic_light = settings.get(atoll_control::DYNAMIC_LIGHT_CAPABILITY)
            == Some(&SettingValue::Boolean(true));
        for (name, value) in settings {
            let (Some(team), SettingValue::Reference(target)) = (name.strip_prefix("kit_"), value)
            else {
                continue;
            };
            let field = || Issue::new(format!("/settings/{name}"), "select a live kit");
            let kit_row = rows.get(&target.id).ok_or_else(|| at_game(field()))?;
            let kit: Kit = decode(kit_row)?;
            let spec = kit_spec(&kit, |i| {
                let entry = kit.entries.get(i)?;
                let item = rows.get(&entry.item)?;
                let material = item.payload.get("material")?.as_str()?;
                let (path, plain) = vanilla(material, entry.slot);
                // Only an untouched shorthand owned by this scaffold is vanilla.
                // An authored item keeps its ID even if it is made of the same paper.
                if item.key == format!("games:{key}/{path}") && item.payload == plain {
                    return Some(material.to_owned());
                }
                items.insert(entry.item, item.digest);
                Some(entry.item.to_string())
            })
            .map_err(|issue| Issue {
                entry: Some(kit_row.key.clone()),
                ..issue
            })?;
            kits.insert(team.to_owned(), spec);
        }
        Ok((game, map, kits, dynamic_light, items))
    };
    let (game, map, kits, dynamic_light, items) = match parts() {
        Ok(parts) => parts,
        Err(issue) => return Ok(Err(issue)),
    };
    let (component, world) = (blob(&game.component)?, blob(&map.manifest)?);
    // A restore can refer to a different source than the current game.
    // Check access before even a failed walk can name any of its places.
    let source_map = record.source_for(world).cloned();
    if let Some(pin) = &source_map {
        pin.authorize(ctx, tx)?;
    }
    let store = &ctx.service::<crate::WriteServices>()?.store;
    let metadata = MapStore::new(store.clone()).metadata(world)?;
    let settings = match record.template.guest_settings(&game, &kits, &metadata) {
        Ok(settings) => settings,
        Err(issue) => return Ok(Err(at_game(issue))),
    };
    let pushed = record.author(component);
    let mut guest = GuestManifest {
        game: key.into(),
        version: version_label(component),
        capabilities: pushed.map_or_else(
            || record.template.capabilities(),
            |pushed| pushed.capabilities.clone(),
        ),
        secrets: pushed.map(|p| p.secrets.clone()).unwrap_or_default(),
        settings,
    };
    let suite = SuiteBy::of(pushed.and_then(|pushed| pushed.scenario.as_ref()));
    let stock = record.template == Template::GhostHouse && suite == SuiteBy::Template;
    let prepared = ctx.service::<OnceLock<Walk>>().ok().filter(|_| stock);
    let (bot_map, scenario) = if let Some(walk) = prepared.and_then(OnceLock::get)
        && walk.world == world
        && walk.seed == record.seed
        && walk.players == game.players.max
        && walk.settings == guest.settings
    {
        if let Some(draws) = &walk.draws {
            guest.settings.insert("vault_draws".into(), draws.clone());
        }
        (walk.map.clone(), walk.scenario.clone())
    } else {
        let map = Arc::new(BotMap::load(store, record.template, world, metadata)?);
        let original = guest.settings.clone();
        let scenario = match map.scenario(
            record.template,
            &mut guest,
            game.players.max,
            record.seed,
            pushed,
        ) {
            Ok(scenario) => scenario,
            Err(issue) => return Ok(Err(at_game(issue))),
        };
        if let Some(slot) = prepared {
            slot.get_or_init(|| Walk {
                world,
                seed: record.seed,
                players: game.players.max,
                draws: guest.settings.get("vault_draws").cloned(),
                settings: original,
                map: map.clone(),
                scenario: scenario.clone(),
            });
        }
        (map, scenario)
    };
    if let Err(issues) = scenario.check(&guest.settings) {
        return Ok(Err(issues.into_iter().next().unwrap_or_else(|| {
            Issue::new("/scenario", "repair the scenario")
        })));
    }
    // A changed walk invalidates evidence even on the same revision. A
    // different world or rule can also change play without moving a waypoint.
    let scenario_digest = if stock {
        hash(&(
            SUITE_VERSION,
            record.template,
            world,
            &guest.settings,
            record.seed,
            &scenario,
        ))?
    } else {
        hash(&scenario)?
    };
    let candidate = Candidate {
        definition: definition_digest(rows)?,
        component,
        world,
        manifest: hash(&guest)?,
        scenario: scenario_digest,
        runtime: runtime.pin,
        runtime_version: runtime.version,
        suite: SUITE_VERSION.into(),
        seed: record.seed,
    };
    let trial_items = match TrialItems::collect(rows, &items) {
        Ok(items) => items,
        Err(issue) => return Ok(Err(issue)),
    };
    Ok(Ok(Definition {
        bot_map,
        source_map,
        trial_items,
        resources: game
            .dependencies
            .iter()
            .filter_map(|edge| rows.get(&edge.id).map(|row| (edge.id, row.digest)))
            .collect(),
        packed: !items.is_empty()
            || game
                .dependencies
                .iter()
                .filter_map(|edge| rows.get(&edge.id))
                .any(|row| in_pack(&row.schema, row.schema_version)),
        items,
        dynamic_light,
        digest: hash(&candidate)?,
        guest,
        suite,
        scenario,
        candidate,
        players: game.players,
        teams: game.teams,
        map: (map.world, map.release),
    }))
}

/// Refuse to publish a game without evidence for exactly this candidate.
pub(super) fn evidence(record: &Record, now: &Definition) -> Result<(), ApiError> {
    let error = match (record.report(now.digest), record.reports.first()) {
        (Some(report), _) if report.releasable() => return Ok(()),
        (Some(_), _) => conflict("The last test of this game failed"),
        (None, None) => conflict("This game has not been tested"),
        (None, Some(last))
            if last.candidate.as_ref().is_some_and(|tested| {
                *tested
                    == Candidate {
                        runtime: tested.runtime,
                        runtime_version: tested.runtime_version.clone(),
                        ..now.candidate.clone()
                    }
            }) =>
        {
            conflict("Another version of Atoll ran the last test of this game")
        }
        (None, Some(_)) => conflict("The game changed after its last test"),
    };
    Err(error.with_guidance("Run game.test for the game as it is now, then publish again. For a change in another draft, give it that draft_id."))
}

pub(super) fn definition_digest(rows: &Rows) -> Result<BlobId, ApiError> {
    let used: BTreeMap<_, _> = rows.values().map(|row| (&row.key, row.digest)).collect();
    hash(&used)
}

type Content = BTreeMap<ContentId, RevisionMetadata>;

/// Games of this network whose entry is part of a release.
fn released(
    tx: &impl ReadTransaction,
    network: NetworkId,
    content: &Content,
) -> Result<Vec<(String, ContentId, Record)>, ApiError> {
    let mut games = Vec::new();
    for (key, record) in records(tx, network)? {
        let id = content_id(&content_key(&key, "game")?);
        if content.get(&id).is_some_and(|row| !row.tombstone) {
            games.push((key, id, record));
        }
    }
    Ok(games)
}

/// The evidence rule of every release, where a game may be one part of many.
/// Entries that no scaffold made are not games to it. A game that the release
/// now active in the same environment has with the same entries needs no test.
pub(crate) fn gate(
    ctx: &crate::Context,
    tx: &impl ReadTransaction,
    cms: &Kraken,
    release: &ReleaseManifest,
) -> Result<(), ApiError> {
    let store = &ctx.service::<crate::WriteServices>()?.store;
    let active = cms
        .active_release(&release.environment)?
        .map(|active| active.content)
        .unwrap_or_default();
    for (key, id, record) in released(tx, super::network(ctx)?, &release.content)? {
        let record = record.effective(cms)?;
        let rows = collect(store, cms, id, &release.content)?;
        if active.get(&id).is_some_and(|row| !row.tombstone)
            && definition_digest(&collect(store, cms, id, &active)?)? == definition_digest(&rows)?
        {
            continue;
        }
        record.authorize(ctx, tx)?;
        let runtime = super::lab(ctx)?.runtime();
        let named = |mut error: ApiError| {
            error.message = format!("{key}: {}", error.message);
            error
        };
        let now = resolve(tx, ctx, cms, &record, &key, &rows, runtime)?
            .map_err(|issues| named(refuse(&issues)))?;
        evidence(&record, &now).map_err(named)?;
    }
    Ok(())
}

/// Remember in which release a game was published last, and with which build.
pub(crate) fn note_publication(
    ctx: &crate::Context,
    tx: &mut WriteTx,
    cms: &Kraken,
    release: &ReleaseManifest,
) -> Result<(), ApiError> {
    let network = super::network(ctx)?;
    let store = &ctx.service::<crate::WriteServices>()?.store;
    for (key, id, mut record) in released(tx, network, &release.content)? {
        let rows = collect(store, cms, id, &release.content)?;
        let definition = definition_digest(&rows)?;
        // A fresh publication can carry the same game as a withdrawn trial.
        // Keep its new identity so automatic launch can use it again.
        if let Some(last) = record.published.first()
            && last.definition == definition
            && cms.release_trial(tx, last.release_id)? != ReleaseTrial::Withdrawn
        {
            continue;
        }
        let Some(Ok(game)) = rows.get(&id).map(decode::<Game>) else {
            continue;
        };
        let component = blob(&game.component)?;
        let verified = record
            .reports
            .iter()
            .find(|report| {
                report.candidate.as_ref().is_some_and(|candidate| {
                    candidate.definition == definition && candidate.seed == record.seed
                })
            })
            .filter(|report| report.releasable())
            .map(|report| report.digest);
        let source_map = verified
            .and_then(|digest| record.candidate_sources.get(&digest.to_string()))
            .cloned();
        record.published.insert(
            0,
            Published {
                source_map,
                definition,
                release_id: release.release,
                component,
                pushed: record.author(component).cloned(),
                seed: Some(record.seed),
                verified,
            },
        );
        record.published.truncate(MAX_BUILDS);
        save(tx, network, &key, record)?;
    }
    Ok(())
}
