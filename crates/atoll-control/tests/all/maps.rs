//! Map selectors are frozen in template revisions and resolved once per start.
#![cfg(test)]

#[path = "../../../atoll-world/tests/support/managed.rs"]
mod fixture;

use atoll_control::{
    Boundary, Change, CreateEnvironment, CreateGroup, CreateNetwork, CreateTemplate, FetchArtifact,
    GroupKind, Heartbeat, JAVA_PROTOCOL, MapTemplateRef, Phase, Policy, Poll, PortRange,
    PublishMapTemplate, PublishTemplate, Query, RegisterNode, Report, Resources, RuntimeOutcome,
    RuntimePhase, RuntimeReport, ScaleGroup, affected_groups,
};
use atoll_store::{BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_types::{
    ApiError, ErrorCode, GroupId, Impact, NetworkId, NodeId, TemplateId, Timestamp, TokenId,
};
use atoll_world::{
    ChannelChange, Decision, MapId, MapRelease, MapReleaseId, MapSelector, MapSource, MapStore,
    MemoryRuntime, Roster, ValidationProfile,
};
use serde_json::json;

const LOCAL: Boundary = Boundary::Installation;

fn apply<C: Change>(store: &Store, scope: Boundary, change: C) -> Result<C::Output, ApiError> {
    change.prepare_apply(store, scope);
    Ok(store.write(|tx| {
        let prepared = change.preview(tx, store, scope, Timestamp::now())?;
        Ok(prepared.commit(tx)?)
    })?)
}

fn publish(store: &Store, map: MapId, revision: BlobId) -> MapReleaseId {
    let maps = MapStore::new(store.clone());
    store
        .write(|tx| {
            let candidate = maps
                .submit(tx, "local", "builder", map, "main", revision)?
                .commit(tx)?;
            let key = candidate.key();
            let evidence = maps
                .validate_candidate(tx, "local", "builder", key)?
                .commit(tx)?;
            maps.review(tx, "local", "reviewer", key, Decision::Approve)?
                .commit(tx)?;
            Ok(maps
                .publish(tx, "local", "publisher", key, evidence.digest)?
                .commit(tx)?
                .id)
        })
        .unwrap()
}

struct Scenario {
    store: Store,
    maps: MapStore,
    map: MapId,
    first: BlobId,
    second: BlobId,
    original: MapReleaseId,
    next: MapReleaseId,
    profile: ValidationProfile,
    profile_digest: BlobId,
    network_id: NetworkId,
    node_id: NodeId,
    token: TokenId,
    template_id: TemplateId,
    _temp: tempfile::TempDir,
}

impl Scenario {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open(temp.path()).unwrap();
        let maps = MapStore::new(store.clone());
        let (base, mut profile) = fixture::managed(&store);
        profile
            .target
            .dependencies
            .capabilities
            .insert("displays".into());
        let first = maps
            .stage_dependencies(base.id(), profile.target.dependencies.clone())
            .unwrap();
        let (map, profile_digest) = store
            .write(|tx| {
                let map = maps.create(tx, "local", "Arena", None, &first)?.id;
                let configured = maps
                    .configure(tx, "local", "builder", map, None, &profile)?
                    .commit(tx)?;
                Ok((map, configured.digest))
            })
            .unwrap();
        let original = publish(&store, map, first.id());
        let mut metadata = maps.metadata(first.id()).unwrap();
        metadata.spawns.get_mut("s1").unwrap().yaw = 120.0;
        let second = maps
            .update_metadata("local", map, "main", first.id(), &metadata)
            .unwrap();
        let next = publish(&store, map, second);
        let budget = Resources {
            cpu_millis: 4000,
            memory_mib: 4096,
        };
        let network_id = apply(
            &store,
            LOCAL,
            CreateNetwork {
                name: "test".into(),
                budget,
                headroom: Resources::default(),
            },
        )
        .unwrap()
        .id;
        apply(
            &store,
            LOCAL,
            CreateEnvironment {
                network_id,
                name: "production".into(),
                production: true,
            },
        )
        .unwrap();
        let token = TokenId::generate();
        let node_id = apply(
            &store,
            LOCAL,
            RegisterNode {
                network_id,
                name: "node".into(),
                credential_id: token,
                enrollment_id: None,
                environment: Some("production".into()),
                capacity: budget,
                headroom: Resources::default(),
                ports: vec![PortRange {
                    first: 30001,
                    last: 30004,
                }],
                monthly_cost_cents: None,
            },
        )
        .unwrap()
        .id;
        let template_id = apply(
            &store,
            LOCAL,
            CreateTemplate {
                network_id,
                name: "arena".into(),
            },
        )
        .unwrap()
        .id;

        let scenario = Self {
            store,
            maps,
            map,
            first: first.id(),
            second,
            original,
            next,
            profile,
            profile_digest,
            network_id,
            node_id,
            token,
            template_id,
            _temp: temp,
        };
        scenario.point("live", original, 0, false);
        scenario
    }

    fn point(
        &self,
        channel: &str,
        release: MapReleaseId,
        expected_generation: u64,
        rollback: bool,
    ) {
        let change = ChannelChange {
            map: self.map,
            channel: channel.into(),
            release,
            expected_generation,
        };
        self.store
            .write(|tx| {
                self.maps
                    .move_channel(tx, "local", "publisher", &change, rollback)?
                    .commit(tx)?;
                Ok(())
            })
            .unwrap();
    }

    fn template(&self, selector: MapSelector) -> PublishMapTemplate {
        PublishMapTemplate {
            template: PublishTemplate {
                network_id: self.network_id,
                template_id: self.template_id,
                manifest: serde_json::from_value(json!({
                    "distro": "arena", "protocol": JAVA_PROTOCOL,
                    "runtime_digest": self.profile.runtime_digest,
                    "configuration": self.store.blobs().put(b"[server]").unwrap(),
                    "capacity": {"players": 4},
                    "resources": {
                        "steady": {"cpu_millis": 200, "memory_mib": 128},
                        "startup": {"cpu_millis": 300, "memory_mib": 256}
                    }
                }))
                .unwrap(),
            },
            sources: vec![MapSource {
                map: self.map,
                selector,
            }],
            roster: Roster {
                players: 4,
                teams: Default::default(),
                capabilities: self.profile.target.dependencies.capabilities.clone(),
            },
        }
    }

    fn plan(&self, template: &impl Change) -> Result<Impact, ApiError> {
        self.store
            .read(|tx| {
                Ok(template
                    .preview(tx, &self.store, LOCAL, Timestamp::now())
                    .map(|prepared| prepared.impact))
            })
            .unwrap()
    }

    fn group(&self, name: &str, revision: u64, replicas: u32) -> GroupId {
        self.group_for(GroupKind::Arena, name, revision, replicas)
    }

    fn group_for(&self, kind: GroupKind, name: &str, revision: u64, replicas: u32) -> GroupId {
        apply(
            &self.store,
            LOCAL,
            CreateGroup {
                network_id: self.network_id,
                name: name.into(),
                environment: "production".into(),
                kind,
                template_id: self.template_id,
                revision,
                policy: Some(Policy::Fixed { replicas }),
                dev_idle_seconds: None,
                placement: None,
                capacity: None,
                follow: None,
            },
        )
        .unwrap()
        .id
    }
}

#[test]
fn a_lobby_node_can_fetch_the_planned_lighting_copy_but_not_its_source() {
    let s = Scenario::new();
    let base = s
        .maps
        .stage_lobby(&atoll_world::Platform {
            spawn: [2, 64, 2],
            metadata: s.maps.metadata(s.first).unwrap(),
            blocks: vec![
                atoll_world::Cuboid {
                    min: [0, 63, 0],
                    max: [15, 63, 15],
                    block: "minecraft:stone",
                },
                atoll_world::Cuboid {
                    min: [-1, 64, 2],
                    max: [-1, 64, 2],
                    block: "minecraft:torch",
                },
            ],
        })
        .unwrap();
    // The west chunk has gone away but its torch still lights the floor.
    let mut snapshot = s.maps.manifest(base.id()).unwrap();
    snapshot
        .regions
        .retain(|name, _| name.ends_with("r.0.0.pump"));
    snapshot.dependencies = s.profile.target.dependencies.clone();
    let reviewed = s
        .store
        .blobs()
        .put(&serde_json::to_vec(&snapshot).unwrap())
        .unwrap();
    let world = s.maps.verify(reviewed).unwrap();
    let map = s
        .store
        .write(|tx| {
            let map = s.maps.create(tx, "local", "Lobby", None, &world)?.id;
            s.maps
                .configure(tx, "local", "builder", map, None, &s.profile)?
                .commit(tx)?;
            Ok(map)
        })
        .unwrap();
    let mut template = s.template(MapSelector::Release(publish(&s.store, map, reviewed)));
    template.sources[0].map = map;
    template.template.manifest.distro = "lobby".into();
    let impact = s.plan(&template).unwrap();
    let light = &impact.changes["lighting"];
    assert_eq!(light["reviewed"], json!(reviewed));
    assert!(light["action"].as_str().unwrap().contains("Bake"));
    let digest: BlobId = serde_json::from_value(light["delivery"].clone()).unwrap();
    assert_ne!(digest, reviewed);
    assert!(s.store.blobs().get(digest).is_err());
    let revision = apply(&s.store, LOCAL, template).unwrap().template.revision;
    s.group_for(GroupKind::Lobby, "entrance", revision, 1);
    let node = Boundary::Node(s.network_id, s.token);
    let work = s
        .store
        .read(|tx| {
            Ok(Poll {
                network_id: s.network_id,
                node_id: s.node_id,
                after: 0,
                world_recovery: true,
            }
            .query(tx, node)?
            .assignments)
        })
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(work.manifest.map, Some(digest));
    assert_eq!(work.reviewed_map, Some(reviewed));
    let live = s
        .store
        .read(|tx| Ok(atoll_control::live_instances(tx, node, s.network_id, s.node_id)?.0))
        .unwrap();
    // The control plane checks first visits against the same source the
    // scene scheduler sees, even when the delivered graph has a new digest.
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].map, Some(reviewed));
    let mut request = FetchArtifact {
        network_id: s.network_id,
        node_id: s.node_id,
        instance_id: work.assignment.id,
        generation: work.assignment.generation,
        digest,
    };
    let root = request.fetch(&s.store, node).unwrap();
    assert_eq!(BlobId::digest(&root), digest);
    let objects = request.arena_objects(&s.store, node).unwrap();
    assert!(objects.contains(&root));
    assert!(s.store.blobs().get(digest).is_err());
    request.digest = reviewed;
    assert_eq!(
        request.fetch(&s.store, node).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        request.arena_objects(&s.store, node).unwrap_err().code,
        ErrorCode::Forbidden
    );
}

#[test]
fn a_control_restart_prepares_the_lobby_map_before_replacing_a_crashed_server() {
    // A new process has neither the previous plan's lighting nor the fixture's
    // generated-world cache. Keep this independent of other tests in the suite.
    const ROOT: &str = "ATOLL_TEST_COLD_CONTROL_STORE";
    if let Some(root) = std::env::var_os(ROOT) {
        let root = std::path::Path::new(&root);
        let store = Store::open(root).unwrap();
        let (report, token, reviewed, template): (Report, TokenId, BlobId, PublishMapTemplate) =
            serde_json::from_slice(&std::fs::read(root.join("restart.json")).unwrap()).unwrap();
        let node = Boundary::Node(report.network_id, token);
        let poll = Poll {
            network_id: report.network_id,
            node_id: report.node_id,
            after: 0,
            world_recovery: true,
        };
        let generation = report.generation;
        let instance = report.instance_id;
        apply(&store, node, report).unwrap();
        let replacement = store
            .read(|tx| Ok(poll.query(tx, node)?.assignments))
            .unwrap()
            .into_iter()
            .find(|work| work.assignment.id == instance)
            .unwrap();
        assert_eq!(replacement.assignment.generation, generation + 1);
        assert_eq!(replacement.manifest.map, Some(reviewed));
        // A second source is still cold. Publishing it must also prepare
        // lighting without relying on the earlier process's plan.
        assert_eq!(apply(&store, LOCAL, template).unwrap().template.revision, 2);
        std::fs::write(root.join("restarted"), []).unwrap();
        return;
    }
    let s = Scenario::new();
    let mut template = s.template(MapSelector::Release(s.original));
    template.template.manifest.distro = "lobby".into();
    let revision = apply(&s.store, LOCAL, template).unwrap().template.revision;
    s.group_for(GroupKind::Lobby, "entrance", revision, 1);
    let node = Boundary::Node(s.network_id, s.token);
    let assignment = s
        .store
        .read(|tx| {
            Ok(Poll {
                network_id: s.network_id,
                node_id: s.node_id,
                after: 0,
                world_recovery: true,
            }
            .query(tx, node)?
            .assignments
            .remove(0)
            .assignment)
        })
        .unwrap();
    let report = |phase| Report {
        network_id: s.network_id,
        node_id: s.node_id,
        instance_id: assignment.id,
        generation: assignment.generation,
        phase,
        reason: "test".into(),
        capacity: None,
        map: None,
        outcome: (phase == Phase::Failed).then_some(RuntimeOutcome::EngineFailed),
        restart: phase == Phase::Failed,
    };
    apply(&s.store, node, report(Phase::Preparing)).unwrap();
    apply(&s.store, node, report(Phase::Starting)).unwrap();
    let mut next = s.template(MapSelector::Release(s.next));
    next.template.manifest.distro = "lobby".into();
    s.plan(&next).unwrap();
    let state = (report(Phase::Failed), s.token, s.first, next);
    let Scenario {
        store,
        maps,
        _temp: temp,
        ..
    } = s;
    drop((store, maps));
    std::fs::write(
        temp.path().join("restart.json"),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "maps::a_control_restart_prepares_the_lobby_map_before_replacing_a_crashed_server",
        ])
        .env(ROOT, temp.path())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(temp.path().join("restarted").is_file());
}

#[test]
fn automatic_lobby_start_pins_the_map_current_when_the_override_expires() {
    use atoll_control::scaling::{SetScalingPolicy, run_once};

    let s = Scenario::new();
    let network_id = s.network_id;
    let mut template = s.template(MapSelector::Channel("live".into()));
    template.template.manifest.distro = "lobby".into();
    let revision = apply(&s.store, LOCAL, template).unwrap().template.revision;
    let group_id = s.group_for(GroupKind::Lobby, "entrance", revision, 0);
    let now = Timestamp::now();
    let expiry = now.checked_add(std::time::Duration::from_secs(1)).unwrap();
    let pause = ScaleGroup {
        network_id,
        group_id,
        replicas: 0,
        expires_at: Some(expiry),
    };
    let policy = SetScalingPolicy {
        network_id,
        group_id,
        policy: Policy::Fixed { replicas: 1 },
        counter: None,
        dev_idle_seconds: None,
    };
    s.store
        .write(|tx| {
            pause.preview(tx, &s.store, LOCAL, now)?.commit(tx)?;
            policy.preview(tx, &s.store, LOCAL, now)?.commit(tx)?;
            Ok(())
        })
        .unwrap();
    s.point("live", s.next, 1, false);
    assert!(run_once(&s.store, expiry).unwrap().is_empty());
    let work = s
        .store
        .read(|tx| {
            Ok(Poll {
                network_id,
                node_id: s.node_id,
                after: 0,
                world_recovery: true,
            }
            .query(tx, Boundary::Node(network_id, s.token))?
            .assignments)
        })
        .unwrap();
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].manifest.map, Some(s.second));
}

#[test]
fn dev_map_requires_a_match_slot_before_publication() {
    let s = Scenario::new();
    let mut template = s.template(MapSelector::Release(s.original));
    template.template.manifest.distro = "dev".into();
    assert_eq!(
        apply(&s.store, LOCAL, template).unwrap_err().field_paths(),
        ["manifest.capacity.matches"]
    );
    let mut valid = s.template(MapSelector::Release(s.original));
    valid.template.manifest.distro = "dev".into();
    valid.template.manifest.capacity.matches = 1;
    assert_eq!(apply(&s.store, LOCAL, valid).unwrap().template.revision, 1);
}

#[test]
fn a_lobby_selects_only_variants_that_fit_its_configured_border() {
    let s = Scenario::new();
    let mut template = s.template(MapSelector::Release(s.original));
    template.template.manifest.distro = "lobby".into();
    // The first and last starts are three blocks apart. The player also
    // needs room for their shoulders at the edge of the border.
    let configured = |diameter: &str| {
        let text = format!("[server.lobby]\nborder_diameter = {diameter}");
        s.store.blobs().put(text.as_bytes()).unwrap()
    };
    template.template.manifest.configuration = configured("'7'");
    assert!(s.plan(&template).is_err());
    template.template.manifest.configuration = configured("7");
    s.plan(&template).unwrap();
    template.template.manifest.configuration = configured("6");
    let refusal = s.plan(&template).unwrap_err();
    assert!(refusal.message.contains("border"), "{refusal}");

    let mut metadata = s.maps.metadata(s.second).unwrap();
    metadata.spawns.get_mut("s4").unwrap().position.xyz = [4.5, 64., 3.5];
    let fallback = s
        .maps
        .update_metadata("local", s.map, "main", s.second, &metadata)
        .unwrap();
    template.sources.push(MapSource {
        map: s.map,
        selector: MapSelector::Release(publish(&s.store, s.map, fallback)),
    });
    let impact = s.plan(&template).unwrap();
    assert_eq!(
        impact.changes["current_selection"]["revision"],
        json!(fallback)
    );
    apply(&s.store, LOCAL, template).unwrap();
}

#[test]
fn map_template_plans_explain_which_distro_accepts_a_map() {
    let s = Scenario::new();
    let mut template = s.template(MapSelector::Release(s.original));
    template.template.manifest.distro = "lobby".into();
    let impact = s.plan(&template).unwrap();
    let light = &impact.changes["lighting"];
    assert_eq!(light["reviewed"], json!(s.first));
    assert_eq!(light["delivery"], json!(s.first));
    assert!(light["action"].as_str().unwrap().contains("Reuse"));
    assert_eq!(
        apply(&s.store, LOCAL, template).unwrap().template.revision,
        1
    );
    let mut template = s.template(MapSelector::Release(s.original));
    template.template.manifest.distro = "limbo".into();
    let error = s.plan(&template).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.field_paths(), ["template.manifest.distro"]);
    assert!(error.message.contains("arena"), "{error}");
}

#[test]
fn map_template_plans_refuse_incompatible_anvil_and_keep_a_playable_fallback() {
    let s = Scenario::new();
    let (import, profile) = fixture::arena(&s.store);
    let map = s
        .store
        .write(|tx| {
            let map = s.maps.create(tx, "local", "Imported", None, &import)?.id;
            s.maps
                .configure(tx, "local", "builder", map, None, &profile)?
                .commit(tx)?;
            Ok(map)
        })
        .unwrap();
    let release = publish(&s.store, map, import.id());
    let mut template = s.template(MapSelector::Release(release));
    template.sources[0].map = map;
    let error = s.plan(&template).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let variant = format!("Map \"Imported\" cannot start from release {release}");
    for part in [&*variant, "Anvil", "1.21.11"] {
        assert!(error.message.contains(part), "{error}");
    }

    template.sources.push(MapSource {
        map: s.map,
        selector: MapSelector::Release(s.original),
    });
    let impact = s.plan(&template).unwrap();
    assert_eq!(
        impact.changes["current_selection"]["revision"],
        json!(s.first)
    );
}

#[test]
fn map_template_plans_check_the_node_spawn_limit_before_switching_a_channel() {
    let s = Scenario::new();
    let live = apply(
        &s.store,
        LOCAL,
        s.template(MapSelector::Channel("live".into())),
    )
    .unwrap();
    s.group("live", live.template.revision, 0);
    let mut metadata = s.maps.metadata(s.second).unwrap();
    let mut spectator = metadata.spawns["s1"].clone();
    spectator.purpose = "spectator".into();
    for i in metadata.spawns.len()..129 {
        metadata
            .spawns
            .insert(format!("spectator{i}"), spectator.clone());
    }
    let crowded = s
        .maps
        .update_metadata("local", s.map, "main", s.second, &metadata)
        .unwrap();
    // A new publication is refused before this point. Only a release from
    // before that check can still have too many starts.
    const RELEASES: Table<(String, MapId, MapReleaseId), MapRelease> =
        Table::new("world.releases", 1);
    s.store
        .write(|tx| {
            let key = ("local".to_owned(), s.map, s.next);
            let mut old = tx.get(RELEASES, &key)?.unwrap();
            old.value.candidate.revision = crowded;
            old.value.profile.profile.suite_version = "map-release-v1".into();
            tx.put(RELEASES, &key, &old.value, Some(old.version))
        })
        .unwrap();
    let change = ChannelChange {
        map: s.map,
        channel: "live".into(),
        release: s.next,
        expected_generation: 1,
    };
    let error = s
        .store
        .read(|tx| Ok(affected_groups(tx, &s.store, "local", &change)))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(error.message.contains("128"), "{error}");
}

#[test]
fn match_rosters_must_fit_the_runtime_participant_limit() {
    let s = Scenario::new();
    let mut template = s.template(MapSelector::Release(s.original));
    template
        .template
        .manifest
        .capacity
        .custom
        .insert("participants".into(), 3);
    assert_eq!(
        apply(&s.store, LOCAL, template).unwrap_err().field_paths(),
        ["roster.players"]
    );
}

#[test]
fn raw_digest_publication_cannot_bypass_review() {
    let s = Scenario::new();
    let mut raw = s.template(MapSelector::Release(s.original)).template;
    raw.manifest.map = Some(s.first);
    assert_eq!(
        apply(&s.store, LOCAL, raw).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn map_template_plans_refuse_opaque_pins_without_a_reviewed_world_to_fetch() {
    let s = Scenario::new();
    let mut raw = s.template(MapSelector::Release(s.original)).template;
    raw.manifest.map = Some(s.store.blobs().put(b"opaque snapshot").unwrap());
    let error = s.plan(&raw).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.field_paths(), ["manifest.map"]);
    assert!(error.message.contains("map.template.publish"), "{error}");
}

#[test]
fn channel_preflight_accepts_a_compatible_fallback_and_rejects_stranded_groups() {
    let s = Scenario::new();
    s.point("backup", s.original, 0, false);
    let Scenario {
        ref store,
        ref maps,
        map,
        profile_digest,
        ref profile,
        second,
        next,
        ..
    } = s;
    let live = apply(
        store,
        LOCAL,
        s.template(MapSelector::Channel("live".into())),
    )
    .unwrap();
    let group_id = s.group("live", live.template.revision, 1);
    let mut alternatives = s.template(MapSelector::Channel("backup".into()));
    alternatives.sources.push(MapSource {
        map,
        selector: MapSelector::Release(next),
    });
    let fallback = apply(store, LOCAL, alternatives).unwrap();
    let backup_id = s.group("backup", fallback.template.revision, 0);

    // A runtime change would strand the live group, but the backup group
    // has another compatible source. Check even groups scaled down to zero.
    let mut changed = profile.clone();
    changed.runtime_digest = store.blobs().put(b"other runtime").unwrap();
    store
        .write(|tx| {
            maps.configure(tx, "local", "builder", map, Some(profile_digest), &changed)?
                .commit(tx)?;
            Ok(())
        })
        .unwrap();
    let incompatible = publish(store, map, second);
    let preflight = |channel: &str, release| {
        store.read(|tx| {
            Ok(affected_groups(
                tx,
                store,
                "local",
                &ChannelChange {
                    map,
                    channel: channel.into(),
                    release,
                    expected_generation: 1,
                },
            )?)
        })
    };
    assert!(preflight("live", incompatible).is_err());
    assert_eq!(preflight("live", next).unwrap(), [(group_id, true)]);
    assert_eq!(
        preflight("backup", incompatible).unwrap(),
        [(backup_id, true)]
    );
}

#[test]
fn allocation_tracks_the_channel_but_poll_fetch_and_readiness_follow_the_instance_pin() {
    let s = Scenario::new();
    let Scenario {
        ref store,
        ref maps,
        original,
        next,
        first,
        second,
        network_id,
        node_id,
        template_id,
        token,
        ..
    } = s;
    let live = apply(
        store,
        LOCAL,
        s.template(MapSelector::Channel("live".into())),
    )
    .unwrap();
    let fixed = apply(store, LOCAL, s.template(MapSelector::Release(original))).unwrap();
    let lookup = MapTemplateRef {
        network_id,
        template_id,
        revision: live.template.revision,
    };
    let resolve = || {
        store
            .read(|tx| Ok(lookup.resolve(tx, store, LOCAL)?))
            .unwrap()
    };
    assert_eq!(resolve().release, original);
    assert_eq!(store.read(|tx| Ok(lookup.query(tx, LOCAL)?)).unwrap(), live);
    assert!(
        store
            .read(|tx| Ok(lookup.query(tx, Boundary::Network(network_id))?))
            .is_err()
    );

    let group_id = s.group("live", live.template.revision, 1);
    let node = Boundary::Node(network_id, token);
    let poll = || {
        store
            .read(|tx| {
                Ok(Poll {
                    network_id,
                    node_id,
                    after: 0,
                    world_recovery: true,
                }
                .query(tx, node)?
                .assignments)
            })
            .unwrap()
    };
    let first_work = poll().pop().unwrap();
    assert_eq!(first_work.map_id, Some(s.map));
    assert_eq!(first_work.reviewed_map, None);
    let instance_id = first_work.assignment.id;
    let generation = first_work.assignment.generation;
    assert!(
        first_work
            .manifest
            .required_capabilities
            .contains("displays")
    );
    let mut runtime = RuntimeReport {
        phase: RuntimePhase::Ready,
        map: Some(first),
        connection_limit: 4,
        participant_limit: 4,
        capabilities: first_work.manifest.required_capabilities.clone(),
        ..RuntimeReport::default()
    };
    runtime.metrics.tick_count = 2;
    let ready_sample = |report: Option<&RuntimeReport>| {
        let heartbeat: Heartbeat = serde_json::from_value(json!({
            "network_id": network_id, "node_id": node_id, "generation": 1,
            "labels": [], "architecture": "test", "logical_cpus": 1,
            "total_memory_bytes": 100, "available_memory_bytes": 50,
            "cpu_millis": 10, "cached_digests": [],
            "instances": [{
                "instance_id": instance_id, "generation": generation, "ready": true,
                "live": true, "cpu_millis": 10, "rss_bytes": 20, "attempts": 1,
                "limits_enforced": false, "runtime": report
            }]
        }))
        .unwrap();
        apply(store, node, heartbeat)
    };
    let report = |phase, restart| {
        apply(
            store,
            node,
            Report {
                network_id,
                node_id,
                instance_id,
                generation,
                phase,
                reason: "test".into(),
                map: None,
                capacity: None,
                outcome: (phase == Phase::Failed).then_some(RuntimeOutcome::EngineFailed),
                restart,
            },
        )
    };
    report(Phase::Preparing, false).unwrap();
    report(Phase::Starting, false).unwrap();
    assert_eq!(
        ready_sample(Some(&runtime)).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        report(Phase::Ready, false).unwrap_err().code,
        ErrorCode::Conflict
    );
    for (generation, map) in [(generation, second), (generation + 1, first)] {
        let request = FetchArtifact {
            network_id,
            node_id,
            instance_id,
            generation,
            digest: map,
        };
        assert_eq!(
            request.arena_objects(store, node).unwrap_err().code,
            ErrorCode::Forbidden
        );
        let receipt = Report {
            network_id,
            node_id,
            instance_id,
            generation,
            phase: Phase::Ready,
            reason: "runtime_ready".into(),
            capacity: None,
            outcome: None,
            map: Some(map),
            restart: false,
        };
        assert_eq!(
            apply(store, node, receipt).unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    let objects = FetchArtifact {
        network_id,
        node_id,
        instance_id,
        generation,
        digest: first,
    }
    .arena_objects(store, node)
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let (starts, _) = MapStore::restore_arena(first, objects, &root.path().join("arena")).unwrap();
    assert_eq!(starts.len(), 4);
    maps.prepare_instance(instance_id, generation, &mut MemoryRuntime::default())
        .unwrap();
    assert_eq!(
        ready_sample(None).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let mut incomplete = runtime.clone();
    incomplete.capabilities.clear();
    assert_eq!(
        ready_sample(Some(&incomplete)).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    ready_sample(Some(&runtime)).unwrap();
    report(Phase::Ready, false).unwrap();
    report(Phase::Allocated, false).unwrap();

    let scale = |replicas| {
        apply(
            store,
            LOCAL,
            ScaleGroup {
                network_id,
                group_id,
                replicas,
                expires_at: None,
            },
        )
        .unwrap()
    };
    s.point("live", next, 1, false);
    assert_eq!(resolve().release, next);
    scale(2);
    let fixed_group = s.group("fixed", fixed.template.revision, 1);
    let work = poll();
    let second_work = work
        .iter()
        .find(|w| w.assignment.id != instance_id && w.assignment.group_id == group_id)
        .unwrap();
    assert_eq!(second_work.manifest.map, Some(second));
    // Another revision of the same map.
    assert_eq!(second_work.map_id, Some(s.map));
    assert_eq!(
        work.iter()
            .find(|w| w.assignment.group_id == fixed_group)
            .unwrap()
            .manifest
            .map,
        Some(first)
    );
    let artifact = |digest| {
        FetchArtifact {
            network_id,
            node_id,
            instance_id,
            generation,
            digest,
        }
        .fetch(store, node)
    };
    assert_eq!(BlobId::digest(&artifact(first).unwrap()), first);
    assert_eq!(artifact(second).unwrap_err().code, ErrorCode::Forbidden);
    s.point("live", original, 2, true);
    assert_eq!(resolve().release, original);
    scale(3);
    let work = poll();
    assert_eq!(work.len(), 4);
    for w in work {
        let expected = if w.assignment.id == second_work.assignment.id {
            second
        } else {
            first
        };
        assert_eq!(w.manifest.map, Some(expected));
    }

    s.point("live", next, 3, false);
    report(Phase::Failed, true).unwrap();
    assert!(
        store
            .read(|tx| Ok(MapStore::instance_pin(tx, instance_id, generation)?))
            .unwrap()
            .is_none()
    );
    let restarted = poll()
        .into_iter()
        .find(|w| w.assignment.id == instance_id)
        .unwrap();
    assert_eq!(restarted.assignment.generation, generation + 1);
    assert_eq!(restarted.manifest.map, Some(second));
    assert!(artifact(first).is_err());
}

#[test]
fn matchmaking_keeps_the_rotated_assignment_pin_after_a_channel_rollback() {
    use atoll_control::{
        admission::Authority,
        queues::{MatchPhase, SetQueueSettings},
    };
    use atoll_routing::seats::Member;
    use atoll_types::{
        InstanceId,
        players::{PlayerRef, SessionEpoch},
        social::SessionEvent,
    };

    let s = Scenario::new();
    let store = &s.store;
    let network = s.network_id;
    let node = Boundary::Node(network, s.token);
    let mut template = s.template(MapSelector::Channel("live".into()));
    template.template.manifest.capacity.matches = 1;
    let published = apply(store, LOCAL, template).unwrap();
    s.point("live", s.next, 1, false);
    let revision = published.template.revision;
    let group = s.group("rotated", revision, 1);
    let poll = || {
        store
            .read(|tx| {
                Ok(Poll {
                    network_id: network,
                    node_id: s.node_id,
                    after: 0,
                    world_recovery: true,
                }
                .query(tx, node)?)
            })
            .unwrap()
    };
    let work = poll().assignments.remove(0);
    assert_eq!(work.manifest.map, Some(s.second));
    s.point("live", s.original, 2, true);
    let a = work.assignment;
    for phase in [Phase::Preparing, Phase::Starting, Phase::Ready] {
        apply(
            store,
            node,
            Report {
                network_id: network,
                node_id: s.node_id,
                instance_id: a.id,
                generation: a.generation,
                phase,
                reason: "test".into(),
                capacity: None,
                outcome: None,
                restart: false,
                map: (phase == Phase::Ready).then_some(s.second),
            },
        )
        .unwrap();
    }
    let report = |matches: serde_json::Value, ack: serde_json::Value| {
        let mut runtime = RuntimeReport {
            phase: RuntimePhase::Ready,
            map: Some(s.second),
            connection_limit: 4,
            participant_limit: 4,
            connections: Some(0),
            participants: Some(0),
            capabilities: work.manifest.required_capabilities.clone(),
            arena: Some(
                serde_json::from_value(json!({"capacity":1,"matches":matches,"last_command":ack}))
                    .unwrap(),
            ),
            ..Default::default()
        };
        runtime
            .capabilities
            .extend(["java", "velocity", atoll_control::ARENA_CAPABILITY].map(str::to_owned));
        runtime.metrics.tick_count = 2;
        let heartbeat:Heartbeat=serde_json::from_value(json!({
            "network_id":network,"node_id":s.node_id,"generation":poll().generation,
            "labels":[],"architecture":"test","logical_cpus":1,"total_memory_bytes":100,
            "available_memory_bytes":50,"cpu_millis":10,"cached_digests":[],
            "instances":[{"instance_id":a.id,"generation":a.generation,"ready":true,"live":true,
                "cpu_millis":10,"rss_bytes":20,"attempts":1,"limits_enforced":false,"runtime":runtime}]
        })).unwrap();
        apply(store, node, heartbeat).unwrap();
    };
    report(json!([]), json!(null));
    let settings:SetQueueSettings=serde_json::from_value(json!({
        "network_id":network,"expected_revision":0,"policy":{"rooms":[{
            "host":"play.example","group":group,"minimum":1,"shorten_at":4,"capacity":4,
            "countdown_seconds":0,"short_seconds":0,
            "matchmaking":{"revision":1,"teams":1,"team_size":4,"prepare_seconds":20,"round_seconds":120}
        }]}
    })).unwrap();
    apply(store, LOCAL, settings).unwrap();
    let reference = PlayerRef::generate();
    let epoch = SessionEpoch::generate();
    store
        .write(|tx| {
            Ok(atoll_social::session(
                tx,
                network,
                reference,
                SessionEvent::Connected {
                    epoch,
                    server: InstanceId::generate(),
                },
                Timestamp::now(),
            )?)
        })
        .unwrap();
    let seats = Authority::managed(store.clone(), network);
    let member = Member {
        player: "00000000000000000000000000000001".parse().unwrap(),
        epoch,
        reference: Some(reference),
    };
    let ticket = seats.enqueue(member, "play.example", &[]).unwrap();
    seats.queue_position(ticket, true).unwrap();
    seats.refresh().unwrap();
    let create = poll().assignments[0].arena_command.unwrap();
    report(
        json!([{"id":7,"revision":revision,"map":s.second,"resets":0,"state":"ready","players":0}]),
        json!({"sequence":create.sequence,"match_id":7}),
    );
    seats.refresh().unwrap();
    assert_eq!(
        seats.inspect_queues().unwrap().matches[0].phase,
        MatchPhase::Transferring
    );
    assert_eq!(seats.inspect_queues().unwrap().matches[0].players, 1);
    assert!(seats.queue_position(ticket, true).unwrap().offer.is_some());
}
