//! Reviewed variants, per-generation restoration and collection barriers.
#![cfg(test)]

#[path = "../support/managed.rs"]
mod fixture;

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    time::Duration,
};

use atoll_store::{BlobId, Storage, Store};
use atoll_types::InstanceId;
use atoll_world::{
    ChannelChange, Cuboid, Decision, Generator, InstancePin, MapId, MapMetadata, MapRelease,
    MapRuntime, MapSelector, MapSource, MapStore, MemoryRuntime, Platform, Prepared, PrivateWorld,
    ReleaseRuntime, ResolvedMap, Result, Retention, Roster, Spawn, Team, ValidationProfile,
    WorldError,
};

struct TestWorld {
    store: Store,
    maps: MapStore,
    base: Prepared,
    profile: ValidationProfile,
    root: tempfile::TempDir,
}

impl TestWorld {
    fn new() -> Self {
        Self::with(fixture::arena)
    }

    /// A world that a managed server can take.
    fn managed() -> Self {
        Self::with(fixture::managed)
    }

    fn with(base: fn(&Store) -> (Prepared, ValidationProfile)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let (base, profile) = base(&store);
        Self {
            store,
            maps,
            base,
            profile,
            root,
        }
    }

    fn deploy(&self, metadata: &MapMetadata, capability: Option<&str>) -> MapRelease {
        let mut profile = self.profile.clone();
        let mut arena = self.maps.stage_metadata(self.base.id(), metadata).unwrap();
        if let Some(cap) = capability {
            profile.target.dependencies.capabilities.insert(cap.into());
            arena = self
                .maps
                .stage_dependencies(arena.id(), profile.target.dependencies.clone())
                .unwrap();
        }
        let map = self
            .store
            .write(|tx| {
                let map = self.maps.create(tx, "test", "Arena", None, &arena)?.id;
                self.maps
                    .configure(tx, "test", "admin", map, None, &profile)?
                    .commit(tx)?;
                Ok(map)
            })
            .unwrap();
        self.publish(map, arena.id(), 0)
    }

    fn publish(&self, map: MapId, revision: BlobId, expected_generation: u64) -> MapRelease {
        self.store
            .write(|tx| {
                let key = self
                    .maps
                    .submit(tx, "test", "builder", map, "main", revision)?
                    .commit(tx)?
                    .key();
                let evidence = self
                    .maps
                    .validate_candidate(tx, "test", "builder", key)?
                    .commit(tx)?;
                self.maps
                    .review(tx, "test", "reviewer", key, Decision::Approve)?
                    .commit(tx)?;
                let release = self
                    .maps
                    .publish(tx, "test", "publisher", key, evidence.digest)?
                    .commit(tx)?;
                self.maps
                    .move_channel(
                        tx,
                        "test",
                        "publisher",
                        &ChannelChange {
                            map,
                            release: release.id,
                            channel: "live".into(),
                            expected_generation,
                        },
                        false,
                    )?
                    .commit(tx)?;
                Ok(release)
            })
            .unwrap()
    }

    /// Publish a smaller arena with a floor of its own beside the base.
    fn deploy_smaller(&mut self) -> MapRelease {
        let mut metadata = self.maps.metadata(self.base.id()).unwrap();
        metadata.players.max -= 1;
        let platform = Platform {
            metadata: metadata.clone(),
            spawn: [2, 64, 2],
            blocks: vec![Cuboid {
                min: [0, 63, 0],
                max: [15, 63, 15],
                block: "minecraft:dirt",
            }],
        };
        self.base = self.maps.stage_platform(&platform).unwrap();
        self.deploy(&metadata, None)
    }

    fn runtime(&self) -> ReleaseRuntime {
        ReleaseRuntime {
            runtime_digest: self.profile.runtime_digest,
            game: None,
            pack: None,
            registry: None,
        }
    }

    fn resolve(&self, sources: &[MapSource], roster: &Roster) -> Result<ResolvedMap> {
        let runtime = self.runtime();
        self.store
            .read(|tx| Ok(self.maps.resolve_map(tx, "test", sources, roster, runtime)))
            .unwrap()
    }

    /// The selection for a managed server.
    fn resolve_arena(&self, sources: &[MapSource], roster: &Roster) -> Result<ResolvedMap> {
        let runtime = self.runtime();
        self.store
            .read(|tx| {
                Ok(self
                    .maps
                    .resolve_arena(tx, "test", sources, roster, runtime))
            })
            .unwrap()
    }

    fn damage(&self, blob: BlobId) {
        let id = blob.to_string();
        let file = self.root.path().join("blobs").join(&id[..2]).join(&id[2..]);
        fs::write(file, b"damaged").unwrap();
    }

    fn chunks(&self, release: &MapRelease) -> HashSet<BlobId> {
        let manifest = self.maps.manifest(release.candidate.revision).unwrap();
        let regions = manifest.regions.values();
        regions
            .flat_map(|id| self.maps.index(*id).unwrap().slots.into_values())
            .map(|slot| slot.blob)
            .collect()
    }

    /// Damage a chunk that only the first release has.
    fn damage_chunk(&self, release: &MapRelease, other: &MapRelease) {
        let chunks = self.chunks(release);
        self.damage(*chunks.difference(&self.chunks(other)).next().unwrap());
    }

    fn pin(&self, selection: &ResolvedMap) -> InstanceId {
        let id = InstanceId::generate();
        self.store
            .write(|tx| Ok(MapStore::pin_instance(tx, id, 1, selection)?))
            .unwrap();
        id
    }

    fn pinned(&self, id: InstanceId, generation: u64) -> Option<InstancePin> {
        self.store
            .read(|tx| Ok(MapStore::instance_pin(tx, id, generation)?))
            .unwrap()
    }
}

fn channel(release: &MapRelease) -> MapSource {
    MapSource {
        map: release.candidate.map,
        selector: MapSelector::Channel("live".into()),
    }
}

fn roster(players: u32) -> Roster {
    Roster {
        players,
        teams: BTreeMap::new(),
        capabilities: Default::default(),
    }
}

fn refused_in_lobby_only(field: &str, value: atoll_world::GameField) {
    let world = TestWorld::managed();
    let mut metadata = world.maps.metadata(world.base.id()).unwrap();
    metadata.fields.insert(field.into(), value);
    let sources = [channel(&world.deploy(&metadata, None))];
    let players = roster(1);
    world.resolve_arena(&sources, &players).unwrap();
    let config = world.store.blobs().put(b"[server]").unwrap();
    let refusal = world
        .store
        .read(|tx| {
            Ok(world
                .maps
                .resolve_lobby(tx, "test", &sources, &players, world.runtime(), config))
        })
        .unwrap()
        .unwrap_err();
    assert!(matches!(refusal, WorldError::Undeliverable { reason, .. } if reason.contains(field)));
}

#[test]
fn a_bad_clock_is_refused_when_selecting_a_lobby_but_has_no_meaning_in_an_arena() {
    refused_in_lobby_only("lobby_time", atoll_world::GameField::Integer(24_000));
}

#[test]
fn lobby_view_distance_is_checked_before_deployment() {
    use atoll_world::GameField;

    for bad in [
        GameField::Integer(1),
        GameField::Integer(9),
        GameField::Number(3.5),
    ] {
        refused_in_lobby_only("lobby_view_distance", bad);
    }
}

#[test]
fn a_writer_cannot_bake_a_cold_lobby_or_skip_it_for_a_warm_fallback() {
    let mut world = TestWorld::managed();
    let mut metadata = world.maps.metadata(world.base.id()).unwrap();
    let large = world.deploy(&metadata, None);

    // Simulate an imported revision that has never been prepared in this
    // process. Changing only a save timestamp keeps the terrain playable.
    let mut manifest = world.maps.manifest(world.base.id()).unwrap();
    let path = "dimensions/minecraft/overworld/region/r.0.0.pump";
    let mut index = world.maps.index(manifest.regions[path]).unwrap();
    index.slots.get_mut(&0).unwrap().timestamp = 17;
    let blobs = world.store.blobs();
    let index = blobs.put(&serde_json::to_vec(&index).unwrap()).unwrap();
    manifest.regions.insert(path.into(), index);
    let imported = blobs.put(&serde_json::to_vec(&manifest).unwrap()).unwrap();
    world.base = world.maps.verify(imported).unwrap();
    metadata.players.max -= 1;
    let small = world.deploy(&metadata, None);

    let sources = [channel(&large), channel(&small)];
    let players = roster(1);
    let config = world.store.blobs().put(b"[server]").unwrap();
    let write = |variants: &[MapSource]| {
        world
            .store
            .write(|tx| {
                Ok(world.maps.resolve_lobby(
                    tx,
                    "test",
                    variants,
                    &players,
                    world.runtime(),
                    config,
                ))
            })
            .unwrap()
    };
    assert_eq!(write(&sources[..1]).unwrap().release, large.id);
    assert!(matches!(write(&sources), Err(WorldError::LightingRequired)));
    let selected = world
        .store
        .read(|tx| {
            Ok(world
                .maps
                .resolve_lobby(tx, "test", &sources, &players, world.runtime(), config)?)
        })
        .unwrap();
    assert_eq!(selected.release, small.id);
    assert_eq!(write(&sources).unwrap(), selected);
}

const OPAQUE: &[u8] = b"\x08\0\x06opaque\0\x02\xc0\x80";

fn imported_lobby() -> (TestWorld, MapRelease, Vec<u8>) {
    let mut world = TestWorld::managed();
    let maps = &world.maps;
    let blobs = world.store.blobs();
    let metadata = maps.metadata(world.base.id()).unwrap();
    let mut manifest = maps.manifest(world.base.id()).unwrap();
    let region = manifest
        .regions
        .iter_mut()
        .find(|(path, _)| path.ends_with("r.0.0.pump"))
        .unwrap()
        .1;
    let mut index = maps.index(*region).unwrap();
    // A native frame with an older, short Java column. The flag claims
    // complete light, but no section contains any. Keep the opaque tag.
    let mut nbt = fixture::terrain(false);
    nbt.pop();
    nbt.extend(b"\x03\0\x0bDataVersion");
    nbt.extend(atoll_world::DATA_VERSION.to_be_bytes());
    nbt.extend(b"\x03\0\x04xPos\0\0\0\0\x03\0\x04zPos\0\0\0\0");
    nbt.extend(b"\x01\0\x09isLightOn\x01");
    nbt.extend(OPAQUE);
    nbt.push(0);
    let mut frame = (nbt.len() as u32).to_be_bytes().to_vec();
    frame.extend(xxhash_rust::xxh64::xxh64(&nbt, 0).to_be_bytes());
    frame.extend(zrip::compress(&nbt, 1).unwrap());
    index.slots.get_mut(&0).unwrap().blob = blobs.put(&frame).unwrap();
    *region = blobs.put(&serde_json::to_vec(&index).unwrap()).unwrap();
    world.base = maps
        .verify(blobs.put(&serde_json::to_vec(&manifest).unwrap()).unwrap())
        .unwrap();
    let release = world.deploy(&metadata, None);
    (world, release, nbt)
}

#[test]
fn a_lobby_pins_only_the_lit_copy_and_keeps_the_reviewed_world_intact() {
    let (world, release, nbt) = imported_lobby();
    let maps = &world.maps;
    let blobs = world.store.blobs();
    let metadata = maps.metadata(world.base.id()).unwrap();
    let original = release.candidate.revision;
    let sources = [channel(&release)];
    let players = roster(1);
    let config = world.store.blobs().put(b"[server]").unwrap();
    let resolve = || {
        world
            .store
            .read(|tx| {
                Ok(maps.resolve_lobby(tx, "test", &sources, &players, world.runtime(), config)?)
            })
            .unwrap()
    };
    let selected = resolve();
    let delivery = selected.delivery_revision();
    assert_ne!(delivery, original);
    assert_eq!(selected.revision, original);
    assert_eq!(delivery, resolve().delivery_revision());
    assert_eq!(
        world
            .resolve_arena(&sources, &players)
            .unwrap()
            .delivery_revision(),
        original
    );
    assert!(
        blobs.get(delivery).is_err(),
        "preview wrote to the editor store"
    );

    let instance = world.pin(&selected);
    let pin = world.pinned(instance, 1).unwrap();
    assert_eq!(pin.revision, delivery);
    assert_eq!(pin.source(), original);
    assert!(maps.arena_objects(instance, 1, original).is_err());
    let objects = maps.arena_objects(instance, 1, delivery).unwrap();
    let copy = world.root.path().join("lobby");
    let (_, restored) = MapStore::restore_arena_metadata(delivery, objects, &copy).unwrap();
    assert_eq!(restored, metadata);
    assert!(
        blobs.get(delivery).is_err(),
        "delivery changed the published store"
    );

    let mut runtime = MemoryRuntime::default();
    maps.prepare_instance(instance, 1, &mut runtime).unwrap();
    assert_eq!(runtime.revision, Some(delivery));
    let terrain = |revision| {
        maps.chunk(
            revision,
            "minecraft:overworld",
            atoll_world::chunk::ChunkKind::Terrain,
            0,
            0,
        )
        .unwrap()
        .into_data()
        .unwrap()
    };
    assert_eq!(terrain(original).nbt, nbt);
    let lit = terrain(delivery);
    assert!(lit.nbt.windows(OPAQUE.len()).any(|w| w == OPAQUE));
    assert!(lit.sections.contains_key(&19));
    assert!(lit.sections.values().any(|s| s.sky_light.is_some()));
    assert_eq!(
        lit.sections[&3].blocks,
        terrain(original).sections[&3].blocks
    );
}

#[test]
fn a_sweep_during_local_restore_keeps_the_lit_copy_until_the_last_spawn() {
    struct Sweeper<'a> {
        maps: &'a MapStore,
        delivery: BlobId,
        fail: bool,
    }

    impl MapRuntime for Sweeper<'_> {
        fn restore(&mut self, world: PrivateWorld<'_>) -> Result<()> {
            assert_eq!(world.revision, self.delivery);
            world.maps.collect(Duration::ZERO, |_, _| Ok(()))?;
            world.maps.verify(self.delivery)?;
            Ok(())
        }

        fn load_spawn(&mut self, id: &str, _: &Spawn) -> Result<()> {
            if id == "s4" {
                self.maps.collect(Duration::ZERO, |_, _| Ok(()))?;
                self.maps.verify(self.delivery)?;
                if self.fail {
                    return Err(WorldError::Conflict);
                }
            }
            Ok(())
        }
    }

    let (world, release, _) = imported_lobby();
    let maps = &world.maps;
    let config = world.store.blobs().put(b"[server]").unwrap();
    let selected = world
        .store
        .read(|tx| {
            Ok(maps.resolve_lobby(
                tx,
                "test",
                &[channel(&release)],
                &roster(1),
                world.runtime(),
                config,
            )?)
        })
        .unwrap();
    let delivery = selected.delivery_revision();
    assert_ne!(delivery, selected.revision);
    let instance = world.pin(&selected);
    let mut runtime = Sweeper {
        maps,
        delivery,
        fail: true,
    };
    assert!(matches!(
        maps.prepare_instance(instance, 1, &mut runtime),
        Err(WorldError::Conflict)
    ));
    assert!(!world.pinned(instance, 1).unwrap().ready);
    maps.collect(Duration::ZERO, |_, _| Ok(())).unwrap();
    assert!(!world.store.blobs().contains(delivery));

    runtime.fail = false;
    assert!(
        maps.prepare_instance(instance, 1, &mut runtime)
            .unwrap()
            .ready
    );
    maps.collect(Duration::ZERO, |_, _| Ok(())).unwrap();
    assert!(!world.store.blobs().contains(delivery));
    maps.verify(selected.revision).unwrap();
}

#[test]
fn variant_selection_uses_roster_team_layout_capabilities_and_stable_ties() {
    let world = TestWorld::new();
    let mut metadata = world.maps.metadata(world.base.id()).unwrap();
    let large = world.deploy(&metadata, None);
    let mut small = metadata.clone();
    small.players.max = 2;
    let first = world.deploy(&small, Some("displays"));
    let second = world.deploy(&small, Some("displays"));
    for (spawn, team) in metadata
        .spawns
        .values_mut()
        .zip(["red", "red", "blue", "blue"])
    {
        spawn.team = Some(team.into());
    }
    for team in ["red", "blue"] {
        metadata.teams.insert(
            team.into(),
            Team {
                label: team.into(),
                capacity: 2,
            },
        );
    }
    metadata.players.min = 2;
    let teams = world.deploy(&metadata, None);
    let mut sources = [
        channel(&large),
        channel(&second),
        channel(&teams),
        channel(&first),
    ];
    let select = |sources: &[MapSource], r: &Roster| world.resolve(sources, r).unwrap().map;
    // Both smaller arenas require a feature that this template does not supply.
    let mut pair = roster(2);
    assert_eq!(select(&sources, &pair), large.candidate.map);
    pair.capabilities.insert("displays".into());
    let expected = first.candidate.map.min(second.candidate.map);
    assert_eq!(select(&sources, &pair), expected);
    sources.reverse();
    assert_eq!(select(&sources, &pair), expected);
    pair.players = 3;
    assert_eq!(select(&sources, &pair), large.candidate.map);
    pair.teams = BTreeMap::from([("red".into(), 1), ("blue".into(), 2)]);
    assert_eq!(select(&sources, &pair), teams.candidate.map);
    pair.teams = BTreeMap::from([("red".into(), 1), ("green".into(), 2)]);
    assert!(
        matches!(world.resolve(&sources, &pair), Err(WorldError::Invalid { path, .. }) if path == "sources")
    );
    pair.players = 2;
    assert!(
        matches!(world.resolve(&sources, &pair), Err(WorldError::Invalid { path, .. }) if path == "roster")
    );
    assert!(world.resolve(&sources, &roster(5)).is_err());
}

#[test]
fn a_damaged_variant_does_not_keep_another_one_from_starting() {
    let mut world = TestWorld::managed();
    let metadata = world.maps.metadata(world.base.id()).unwrap();
    let large = world.deploy(&metadata, None);
    let small = world.deploy_smaller();
    let sources = [channel(&large), channel(&small)];
    let players = roster(metadata.players.min.max(1));
    world.damage_chunk(&small, &large);
    // Without a look at the chunks the smaller one would be the choice.
    assert_eq!(world.resolve(&sources, &players).unwrap().release, small.id);
    let chosen = world.resolve_arena(&sources, &players).unwrap();
    assert_eq!(chosen.release, large.id);
    // The control plane takes the refusal of the last one as "cannot start now".
    let manifest = world.maps.manifest(large.candidate.revision).unwrap();
    world.damage(manifest.metadata);
    let error = atoll_types::ApiError::from(world.resolve_arena(&sources, &players).unwrap_err());
    assert_eq!(error.code, atoll_types::ErrorCode::InvalidInput);
    assert!(
        error
            .message
            .contains("Map \"Arena\" cannot start from channel \"live\""),
        "{error}"
    );
}

/// A start does not read a revision again that was deliverable before. If its
/// files are damaged since, one delivery fails and the next start knows.
#[test]
fn a_failed_delivery_makes_the_next_start_choose_another_variant() {
    let mut world = TestWorld::managed();
    let metadata = world.maps.metadata(world.base.id()).unwrap();
    let large = world.deploy(&metadata, None);
    let small = world.deploy_smaller();
    let sources = [channel(&large), channel(&small)];
    let players = roster(metadata.players.min.max(1));
    let choose = || world.resolve_arena(&sources, &players).unwrap();
    let first = choose();
    assert_eq!(first.release, small.id);
    let instance = world.pin(&first);
    let deliver = || world.maps.arena_objects(instance, 1, first.revision);
    assert!(!deliver().unwrap().is_empty());
    assert_eq!(choose().release, small.id);
    world.damage_chunk(&small, &large);
    assert_eq!(choose().release, small.id);
    deliver().unwrap_err();
    assert_eq!(choose().release, large.id);
}

#[test]
fn arena_delivery_does_not_depend_on_an_editor_only_parent() {
    let world = TestWorld::managed();
    let metadata = world.maps.metadata(world.base.id()).unwrap();
    let release = world.deploy(&metadata, None);
    world.damage(world.base.id());
    let pick = world
        .resolve_arena(&[channel(&release)], &roster(2))
        .unwrap();
    let instance = world.pin(&pick);
    assert!(world.maps.verify(pick.revision).is_err());
    assert!(
        world
            .maps
            .validate_release(pick.revision, &world.profile)
            .is_err()
    );
    let objects = world
        .maps
        .arena_objects(instance, 1, pick.revision)
        .unwrap();
    let dest = world.root.path().join("copy");
    let (starts, _) = MapStore::restore_arena(pick.revision, objects, &dest).unwrap();
    assert_eq!(starts.len(), metadata.spawns.len());
}

#[test]
fn failed_verification_restore_and_late_spawns_never_open_admission() {
    let world = TestWorld::new();
    let original = world.maps.metadata(world.base.id()).unwrap();
    let release = world.deploy(&original, None);
    let selection = world.resolve(&[channel(&release)], &roster(3)).unwrap();
    let id = world.pin(&selection);
    let ready = || world.pinned(id, 1).unwrap().ready;
    let manifest = world.maps.manifest(selection.revision).unwrap();
    let index = world
        .maps
        .index(manifest.regions["region/r.0.0.mca"])
        .unwrap();
    let blob = index.slots[&0].blob;
    let pristine = world.store.blobs().get(blob).unwrap();
    let hash = blob.to_string();
    let path = world
        .root
        .path()
        .join("blobs")
        .join(&hash[..2])
        .join(&hash[2..]);
    fs::write(&path, b"damaged").unwrap();
    let mut adapter = MemoryRuntime::default();
    assert!(matches!(
        world.maps.prepare_instance(id, 1, &mut adapter),
        Err(WorldError::Nbt { path, .. }) if path == "minecraft:overworld/region[0,0]"
    ));
    assert!(adapter.revision.is_none());
    assert!(!ready());
    fs::write(path, pristine).unwrap();
    adapter.fail_restore = true;
    assert!(world.maps.prepare_instance(id, 1, &mut adapter).is_err());
    assert!(!ready());
    adapter.fail_restore = false;
    adapter.delayed.insert("s4".into());
    assert!(world.maps.prepare_instance(id, 1, &mut adapter).is_err());
    assert_eq!(adapter.loaded.len(), 3);
    assert!(!ready());
    adapter.delayed.clear();
    let pin = world.maps.prepare_instance(id, 1, &mut adapter).unwrap();
    assert!(pin.ready && ready());
    assert_eq!(adapter.loaded.len(), 4);
    adapter.metadata.as_mut().unwrap().spawns.clear();
    assert_eq!(world.maps.metadata(pin.revision).unwrap(), original);
    assert!(world.maps.prepare_instance(id, 1, &mut adapter).is_err());
}

// Simulate the controller replacing this instance during the blocking restore.
struct Replacement<'a> {
    world: &'a TestWorld,
    id: InstanceId,
    selection: &'a ResolvedMap,
}

impl MapRuntime for Replacement<'_> {
    fn restore(&mut self, _: PrivateWorld<'_>) -> Result<()> {
        self.world.store.write(|tx| {
            MapStore::unpin_instance(tx, self.id, 1)?;
            Ok(MapStore::pin_instance(tx, self.id, 2, self.selection)?)
        })?;
        Ok(())
    }

    fn load_spawn(&mut self, _: &str, _: &Spawn) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_channel_that_did_not_fit_can_overtake_a_prepared_selection() {
    let world = TestWorld::new();
    let mut metadata = world.maps.metadata(world.base.id()).unwrap();
    let large = world.deploy(&metadata, None);
    metadata.players.max = 1;
    let small = world.deploy(&metadata, None);
    let sources = [
        MapSource {
            map: large.candidate.map,
            selector: MapSelector::Release(large.id),
        },
        channel(&small),
    ];
    let pair = roster(2);
    let prepared = world.resolve(&sources, &pair).unwrap();
    assert_eq!(prepared.release, large.id);
    assert!(prepared.channel.is_none());
    world.store.read(|tx| Ok(prepared.recheck(tx)?)).unwrap();

    metadata.players.max = 2;
    let next = world
        .maps
        .update_metadata(
            "test",
            small.candidate.map,
            "main",
            small.candidate.revision,
            &metadata,
        )
        .unwrap();
    let fitting = world.publish(small.candidate.map, next, 1);
    let instance = InstanceId::generate();
    world
        .store
        .write(|tx| {
            assert!(matches!(prepared.recheck(tx), Err(WorldError::Conflict)));
            assert!(matches!(
                MapStore::pin_instance(tx, instance, 1, &prepared),
                Err(WorldError::Conflict)
            ));
            Ok(())
        })
        .unwrap();
    assert!(world.pinned(instance, 1).is_none());
    let refreshed = world.resolve(&sources, &pair).unwrap();
    assert_eq!(refreshed.release, fitting.id);
    world.pin(&refreshed);
}

#[test]
fn stale_channel_or_restoration_cannot_overwrite_a_new_lifetime() {
    let world = TestWorld::new();
    let mut map = world.maps.metadata(world.base.id()).unwrap();
    let release = world.deploy(&map, None);
    let sources = [channel(&release)];
    let first = world.resolve(&sources, &roster(2)).unwrap();
    let id = world.pin(&first);
    map.spawns.get_mut("s1").unwrap().yaw = 180.0;
    let next = world
        .maps
        .update_metadata("test", first.map, "main", first.revision, &map)
        .unwrap();
    world.publish(first.map, next, 1);
    let second = world.resolve(&sources, &roster(2)).unwrap();
    assert_eq!(world.pinned(id, 1).unwrap().revision, first.revision);
    assert_eq!(second.revision, next);
    assert!(
        world
            .store
            .write(|tx| Ok(MapStore::pin_instance(
                tx,
                InstanceId::generate(),
                1,
                &first
            )?))
            .is_err()
    );
    let mut replacement = Replacement {
        world: &world,
        id,
        selection: &second,
    };
    assert!(matches!(
        world.maps.prepare_instance(id, 1, &mut replacement),
        Err(WorldError::Conflict)
    ));
    assert!(world.pinned(id, 1).is_none());
    let pin = world.pinned(id, 2).unwrap();
    assert_eq!(pin.revision, next);
    assert!(!pin.ready);
    assert!(
        world
            .maps
            .prepare_instance(id, 2, &mut MemoryRuntime::default())
            .unwrap()
            .ready
    );
}

#[test]
fn collection_keeps_pending_review_published_binaries_and_running_worlds() {
    let world = TestWorld::new();
    let mut map = world.maps.metadata(world.base.id()).unwrap();
    let published = world.deploy(&map, None);
    let resolved = world.resolve(&[channel(&published)], &roster(4)).unwrap();
    let id = world.pin(&resolved);
    map.players.max = 3;
    let draft = world
        .maps
        .update_metadata("test", resolved.map, "main", resolved.revision, &map)
        .unwrap();
    let mut newer = world.profile.clone();
    newer.runtime_digest = world.store.blobs().put(b"replacement").unwrap();
    let checkpoint = world.maps.stage_new(Generator::Void).unwrap();
    let round = world
        .store
        .write(|tx| {
            world
                .maps
                .retain(tx, Retention::Checkpoint, "backup", Some(&checkpoint))?;
            world
                .maps
                .configure(
                    tx,
                    "test",
                    "admin",
                    resolved.map,
                    Some(published.profile.digest),
                    &newer,
                )?
                .commit(tx)?;
            Ok(world
                .maps
                .submit(tx, "test", "builder", resolved.map, "main", draft)?
                .commit(tx)?
                .key())
        })
        .unwrap();
    map.players.max = 2;
    let head = world
        .maps
        .update_metadata("test", resolved.map, "main", draft, &map)
        .unwrap();
    let orphan = world.store.blobs().put(b"abandoned").unwrap();
    let collect = || world.maps.collect(Duration::ZERO, |_, _| Ok(())).unwrap();
    collect();
    assert!(world.store.blobs().get(orphan).is_err());
    for revision in [resolved.revision, draft, head, checkpoint.id()] {
        world.maps.verify(revision).unwrap();
    }
    world
        .store
        .blobs()
        .verify(world.profile.runtime_digest)
        .unwrap();
    world.store.blobs().verify(newer.runtime_digest).unwrap();
    world
        .maps
        .prepare_instance(id, 1, &mut MemoryRuntime::default())
        .unwrap();
    let mut playtest = MemoryRuntime::default();
    world
        .maps
        .playtest("test", "reviewer", round, &mut playtest)
        .unwrap();
    assert_eq!(playtest.revision, Some(draft));
    playtest.metadata.as_mut().unwrap().spawns.clear();
    assert_eq!(world.maps.metadata(head).unwrap(), map);
    world
        .store
        .write(|tx| {
            world
                .maps
                .retain(tx, Retention::Checkpoint, "backup", None)?;
            Ok(MapStore::unpin_instance(tx, id, 1)?)
        })
        .unwrap();
    collect();
    assert!(world.store.blobs().get(checkpoint.id()).is_err());
    assert!(world.pinned(id, 1).is_none());
    world.maps.verify(resolved.revision).unwrap();
}
