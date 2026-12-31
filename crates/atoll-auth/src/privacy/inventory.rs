//! An independent check of storage declarations across domain crates. A new
//! table can be missing from both the owner's list and the handler registry.
//! File writers have no store catalog, so check both publication sites and
//! literal file kinds (including new uses of shared publication helpers).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use super::Registry;

// Only tables without subject records, or infrastructure with its own
// lifecycle. Do not exempt a namespace. A new declaration needs review.
const OTHER: &str = "
    __atoll.catalog __atoll.meta __atoll.migrations __atoll.outbox
    auth.audit_head auth.audit_pruned auth.audit_pruned_through
    auth.audit_changes auth.audit_changes_from
    auth.roles auth.role_names auth.agent_policy
    privacy.policy privacy.next_sweep privacy.holds privacy.erasure_sequence
    privacy.restore_review_until backup.review_pending
    backup.config backup.status backup.binding backup.suspended backup.unverified
    assistant.settings assistant.ledger moderation.assist.settings
    secrets.values discord.applications webhooks.cursor
    chat.configuration chat.filters chat.retired
    social.head moderation.head moderation.compaction
    moderation.edge.progress moderation.subject_count

    network.access network.bedrock network.calendar proxy.door
    control.admission_directory control.desired control.follow_retries
    control.health control.health_cursor control.health_latest control.health_partial control.idle
    control.lobby_maps control.lobby_settings
    control.map_bindings control.menu_operations control.networks control.observed
    control.queue_settings control.reservation_limits control.routing_head
    control.routing_revisions control.scale_demand control.scale_events
    control.seat_edge_seen control.secret_versions control.seat_losses control.seat_receipt_cursor
    control.seat_receipt_log control.seat_receipts control.transitions
    up.followed_lobbies up.local_resources up.local_ports

    assets.index parts.files parts.cursor parts.failures parts.missing parts.rights
    import.octopus.latest import.octopus.owners import.octopus.reports
    import.octopus.runs import.octopus.versions
    kraken.audit_tail kraken.blobs kraken.cache.active kraken.candidates
    kraken.collected_releases kraken.consumer_index kraken.consumers
    kraken.draft_edits kraken.environments kraken.generations kraken.heads
    kraken.inventory kraken.inventory_count kraken.keys kraken.members
    kraken.part_providers kraken.part_texts kraken.part_types
    kraken.proposals kraken.releases kraken.revisions kraken.schema_index
    kraken.schemas kraken.search_version
    packs.archives packs.builds packs.index packs.part_files packs.scopes
    mapgen.cache mapgen.observed mapgen.vanilla_clients
    ops.map_picture_settings ops.map_build_generation ops.map_attempt_generation
    ops.games ops.lobby_drafts ops.lobby_worlds ops.map_builds ops.map_preview_attempts ops.map_render_roots uploads.staged_worlds
    world.active_instances world.by_scope world.closing world.collection_epoch
    world.instance_pins world.maps world.retained world.scopes
    world.upload_batches world.upload_checks world.uploads world.writers
";

// These are read only by the migration which drops unverified links.
const RETIRED: &str = "discord.accounts discord.codes discord.links discord.player_codes";

// One entry per source file that can publish state, with the number of write
// sites. Counts include opening for creation and writing separately. An extra
// write in a previously reviewed function also needs classification.
const WRITERS: &[(&str, usize, &str)] = &[
    ("atoll/src/backup.rs", 1, "backup key"),
    ("atoll/src/games/mod.rs", 2, "isolated trial"),
    ("atoll/src/games/project.rs", 2, "guest starter"),
    ("atoll/src/picture.rs", 1, "private map picture"),
    ("atoll/src/session.rs", 3, "local login"),
    ("atoll/src/up/seed.rs", 1, "bootstrap"),
    ("atoll/src/up/status.rs", 1, "health"),
    ("atoll-build/src/journal.rs", 5, "edits"),
    (
        "atoll-content/src/rich_text/metrics/measure.rs",
        2,
        "offline font metrics",
    ),
    ("atoll-control/src/server_privacy.rs", 3, "world"),
    (
        "atoll-nethernet/src/identity.rs",
        1,
        "Bedrock listener identity key",
    ),
    ("atoll-node/src/access.rs", 2, "console"),
    ("atoll-node/src/artifacts.rs", 2, "instance configuration"),
    ("atoll-node/src/content.rs", 3, "published content"),
    ("atoll-node/src/game_reload.rs", 1, "verified game build"),
    ("atoll-node/src/live.rs", 1, "world"),
    ("atoll-node/src/local.rs", 4, "instance leases"),
    ("atoll-node/src/monitor.rs", 9, "instance leases"),
    ("atoll-node/src/monitor/limits.rs", 1, "resource limits"),
    ("atoll-node/src/monitor/logs.rs", 5, "diagnostics"),
    ("atoll-node/src/outbox.rs", 1, "world"),
    ("atoll-node/src/world.rs", 5, "world"),
    ("atoll-observe/src/logging.rs", 2, "diagnostics"),
    ("atoll-ops/src/sealing.rs", 1, "sealing keys"),
    ("atoll-proxy/src/main.rs", 2, "proxy configuration"),
    ("atoll-proxy/src/metrics.rs", 2, "proxy metrics"),
    ("atoll-pumpkin/src/blocks/store.rs", 1, "block state"),
    ("atoll-pumpkin/src/checkpoint.rs", 4, "world"),
    ("atoll-pumpkin/src/furniture/store.rs", 1, "world"),
    ("atoll-pumpkin/src/instance.rs", 2, "writer lease"),
    ("atoll-pumpkin/src/mobs/store.rs", 1, "mob state"),
    ("atoll-pumpkin/src/storage.rs", 3, "world"),
    ("atoll-server/src/console.rs", 1, "console"),
    ("atoll-server/src/games.rs", 1, "world"),
    ("atoll-server/src/lib.rs", 2, "metrics"),
    ("atoll-server/src/network.rs", 1, "world"),
    ("atoll-store/src/backup/erasures.rs", 1, "erasure key"),
    (
        "atoll-store/src/backup/repo/restore.rs",
        2,
        "private restore",
    ),
    ("atoll-store/src/dump.rs", 2, "private restore"),
    ("atoll-store/src/blob.rs", 1, "private and public blobs"),
    (
        "atoll-testkit/src/bin/atoll-bench/figures.rs",
        2,
        "benchmark",
    ),
    ("atoll-testkit/src/bin/atoll-bench/host.rs", 3, "benchmark"),
    ("atoll-testkit/src/bin/atoll-bench/main.rs", 3, "benchmark"),
    (
        "atoll-testkit/src/bin/atoll-bench/prepared.rs",
        2,
        "benchmark",
    ),
    // Saves a draft through an operation. The browser writes no file.
    ("atoll-studio/src/kraken/editor.rs", 1, "draft operations"),
    ("atoll-testkit/src/bin/atoll-bench/procs.rs", 1, "benchmark"),
    // Native previews written by look. Tide renders in memory. Voyage's
    // browser controls and guide search keep state only for the page.
    ("atoll-voyage/src/bin/look/mod.rs", 1, "PNG preview"),
    ("atoll-voyage/src/sound/wav.rs", 1, "WAV preview"),
    ("atoll-world/src/archive.rs", 1, "map import"),
    ("atoll-world/src/player_files.rs", 4, "world"),
    ("atoll-world/src/player_files/checkpoints.rs", 3, "world"),
    ("atoll-world/src/region.rs", 2, "block state"),
    ("atoll-world/src/region/privacy.rs", 1, "world"),
    ("atoll-world/src/tree.rs", 2, "map checkout"),
];

// Include shared filename constants even when their writer lives in the
// engine. Content names, templates and read-only compatibility inputs are
// listed explicitly to keep new formats visible.
//
// The two recovery keys are downloads which the browser of an owner makes. The
// host never receives them. {name}-{n} is a free folder that the setup of
// backups suggests; the encrypted copies in it follow the rules of `backup`.
// bedrock.key identifies the proxy listener. The embedded test listener
// keeps its own test-nethernet.der inside its engine data directory.
const KINDS: &str = "
    atoll.redb backup.key atoll-backup.json assistant.key identity.key
    bedrock.key test-nethernet.der
    atoll-recovery.key atoll-recovery-{mark}.key {name}-{n}
    .backup-erasures.key erasures.json erasures.pending
    secrets.key webhook-urls.key webhooks.key forwarding.secret sessions.json
    atoll.toml node.toml proxy.toml pumpkin.toml capacity.toml lobby.toml
    Cargo.toml Cargo.lock rust-toolchain.toml {name}.toml {value}.toml part.toml
    pictures icon.svg banner.gif banner-slogan.png
    Roaming .minecraft versions {GAME_VERSION}.jar version.json
    up.json identity.json status.json launch.json diagnostics.log
    server.log stdout.log stderr.log instance-{instance_id}-generation-{generation}.log
    live.json item-deliveries-v1.json atoll-blocks.json atoll-furniture.json atoll-mobs.json
    usercache.json ops.json banned-ips.json banned-players.json whitelist.json
    level.dat chunk_tickets.dat forced_chunks.dat {prefix}level.dat
    {stem}.mca c.{x}.{z}.mcc r.{x}.{z}.pump entities edit.json cursor.json arena-map.json
    content.json manifest.json registry.json game.json job.json crate.json
    assets.json entries.json titles.json lobby.json
    data.json README.txt Thumbs.db ehthumbs.db default.json materials.json
    sounds.json furniture-v1-{page}.json ascii_columns.json unicode_columns.bin unifont.json
    results.jsonl {digest}.json {name}.log profile-{scenario}-{bots}-{}.{extension}
    {component}.json {id}.json {name}.json {}.json {sequence:020}.cmd {sequence:020}.json
    .atoll .atoll-base .atoll-matches .atoll-static .atoll.lock .lock
    agent.lock monitor.lock server.lock CURRENT checkpoints generations generation
    control profiles server proxy node engine edge instances instance
    players playerdata data world worlds dimensions DIM1 DIM-1 minecraft poi region
    commands console last limits_failed stop locks lock status
    backup build blobs private-exports uploads objects staging
    cache catalog content games items kraken-cache-v1 journal
    results refused clicks sanctions db store tmp dev lobby
    proxy.prom cpu.max memory.max .rustc_info.json README.md summary.md
    atoll-proxy atoll-server crates docs game-guests src target release
    player-data.zip game.wasm test_game.wasm test_game_next.wasm legacy.wasm play.wasm examples completions
    upload offline .atoll-privacy privacy-nodes
    beacon-quests lighthouse.json en.json
    arena.json space.json new.toml unifont.hex
    picture.json cube.json base published capture.wasm skirmish.wasm parkour.wasm ring.wasm
    {number}.batch {batches}.batch {}.batch {id}.0 {id}.{} {name}.1 {name}.base
    {name}.prom {name}.{extension} {name}-data .tmp-retired-{id} .tmp-atoll-map
    rollout-checkpoint rollout-checkpoint.json {prefix}{digest}
    kraken-live-v1 previous reload.json game-reload.wasm game-reload.json dev.json isolation_failed
    atoll-edit restored PENDING .backup-restore-incomplete
    atoll-{}-{} closed-{} probe-{} {scenario}-{bots}
    {scenario}-{label} atoll floor home host index.html studio server-data
    paper velocity server.prom server.properties velocity.toml
    control.log lobby.log paper.log velocity.log
";

#[derive(Default)]
struct Found {
    tables: BTreeSet<String>,
    kinds: BTreeSet<String>,
    writers: BTreeMap<String, usize>,
}

fn production(text: &str) -> String {
    // Match the workspace's rustfmt layout. Skip test modules, including
    // feature-gated ones, without discarding production items after them.
    let mut in_tests = false;
    let mut test_only = false;
    let mut code = String::new();
    for line in text.lines() {
        if in_tests {
            in_tests = line != "}";
        } else if matches!(line, "mod tests {" | "pub(crate) mod tests {")
            || line.ends_with("_tests {") && line.starts_with("mod ")
            || test_only && line.starts_with("pub(crate) mod ") && line.ends_with(" {")
        {
            in_tests = true;
        } else if !line.trim_start().starts_with("//") {
            code.push_str(line);
            code.push('\n');
        }
        test_only = line == "#[cfg(test)]";
    }
    code
}

impl Found {
    fn scan(&mut self, file: &str, text: &str) {
        let code = production(text);
        let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            !compact.contains("Table::<") && !compact.contains("TableDefinition::<"),
            "use a typed declaration with a literal table name in {file}"
        );
        for marker in ["Table::new(", "TableDefinition::new("] {
            for rest in compact.split(marker).skip(1) {
                if let Some(literal) = rest.strip_prefix('"') {
                    self.tables
                        .insert(literal.split('"').next().unwrap().to_owned());
                } else if !rest.starts_with(')') {
                    // The player macro generates both the declarations and
                    // PLAYER_TABLES. Raw definitions open catalogued rows.
                    assert!(
                        (file == "atoll-auth/src/players/mod.rs"
                            && rest.starts_with("concat!(\"players.\""))
                            || (file == "atoll-store/src/dump.rs"
                                && (rest.starts_with("&name)") || rest.starts_with("&table)")))
                            || (file == "atoll-store/src/embedded.rs"
                                && rest.starts_with("self.name)")),
                        "unreviewed table declaration in {file}"
                    );
                }
            }
        }

        let writes = [
            "fs::write(",
            "fs::copy(",
            "fs::rename(",
            "File::create(",
            "File::create_new(",
            ".create(true)",
            ".create_new(true)",
            ".write(true)",
            ".append(true)",
            ".persist_noclobber(",
            ".persist(",
        ]
        .iter()
        .map(|op| compact.matches(op).count())
        .sum::<usize>()
            - compact.matches(".persist()").count();
        if writes != 0 {
            self.writers.insert(file.to_owned(), writes);
        }

        // A shared helper may get a new destination without introducing a
        // new writer. Include paths with a new extension or none at all.
        for arg in compact.split(".join(").skip(1) {
            if let Some(literal) = arg.strip_prefix("format!(").unwrap_or(arg).strip_prefix('"')
                && let Some((path, _)) = literal.split_once('"')
                // Separators in calls to slice::join.
                && !matches!(path, "and" | "or" | "%20" | "\\n" | "\\0")
                && let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str())
                && name.bytes().any(|b| b.is_ascii_alphanumeric())
            {
                self.kinds.insert(name.to_owned());
            }
        }
        // A folder without an extension is often a constant of its module.
        for rest in compact.split("const").skip(1) {
            if let Some((constant, rest)) = rest.split_once(":&str=\"")
                && constant
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                && compact.contains(&format!(".join({constant})"))
                && let Some((path, _)) = rest.split_once('"')
                && let Some(name) = Path::new(path).file_name().and_then(|s| s.to_str())
            {
                self.kinds.insert(name.to_owned());
            }
        }
        for name in code.split('"') {
            if name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"{}-_.:".contains(&b))
                && matches!(name.rsplit_once('.'), Some((stem, "json" | "jsonl" | "toml" | "dat" |
                    "nbt" | "cmd" | "log" | "mca" | "mcc" | "redb" | "db" | "txt" |
                    "zip" | "bin" | "key" | "secret")) if !stem.is_empty())
            {
                self.kinds.insert(name.to_owned());
            }
        }
    }

    fn walk(&mut self, root: &Path, path: &Path) {
        for entry in fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if name == "tests"
                || name == "tests.rs"
                || name.ends_with("_tests")
                || name.ends_with("_tests.rs")
            {
                continue;
            }
            if path.is_symlink() {
                continue;
            } else if path.is_dir() {
                self.walk(root, &path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let key = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace('\\', "/");
                if key != "atoll-auth/src/privacy/inventory.rs" {
                    self.scan(&key, &fs::read_to_string(path).unwrap());
                }
            }
        }
    }
}

#[test]
fn storage_declarations_and_file_kinds_have_a_reviewed_owner() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = Found::default();
    for entry in fs::read_dir(root).unwrap() {
        let member = entry.unwrap().path();
        // The native site generator writes public pages and assets. Check
        // its dependencies here and scan each of their sources normally.
        if member.ends_with("atoll-site") {
            let manifest = fs::read_to_string(member.join("Cargo.toml")).unwrap();
            let ours = manifest.lines().filter(|line| line.starts_with("atoll-"));
            assert_eq!(
                ours.collect::<Vec<_>>(),
                [
                    "atoll-tide.workspace = true",
                    "atoll-ui.workspace = true",
                    "atoll-voyage.workspace = true",
                ]
            );
            continue;
        }
        let src = member.join("src");
        if src.is_dir() {
            found.walk(root, &src);
        }
    }
    let registry = Registry::default();
    registry.check().unwrap();
    for name in &registry.known {
        found.tables.remove(*name);
    }
    for name in OTHER.split_whitespace().chain(RETIRED.split_whitespace()) {
        assert!(
            !registry.known.contains(name),
            "remove the exemption for {name}"
        );
        found.tables.remove(name);
    }
    for name in KINDS.split_whitespace() {
        found.kinds.remove(name);
    }
    for &(path, count, owner) in WRITERS {
        assert!(!owner.is_empty());
        if matches!(owner, "world" | "console" | "edits") {
            assert!(registry.sources.iter().any(|source| source.name == owner));
        }
        if found.writers.get(path) == Some(&count) {
            found.writers.remove(path);
        }
    }
    assert!(
        found.tables.is_empty() && found.kinds.is_empty() && found.writers.is_empty(),
        "review unregistered storage and update the privacy inventory\ntables {:?}\nfile kinds {:?}\nwrite sites {:?}",
        found.tables,
        found.kinds,
        found.writers
    );
}

#[test]
fn shared_test_fixtures_do_not_register_temporary_world_paths() {
    let fixture = r#"pub(crate) mod fixture {
    fn setup(root: &Path) {
        fs::write(root.join("partial"), []).unwrap();
    }
}
fn save(root: &Path) {
    fs::write(root.join("world"), []).unwrap();
}"#;
    let mut found = Found::default();
    found.scan("lighting.rs", &format!("#[cfg(test)]\n{fixture}"));
    assert_eq!(found.writers["lighting.rs"], 1);
    assert!(found.kinds.contains("world"));
    assert!(!found.kinds.contains("partial"));

    // The same module in a production build must still be inspected.
    found.scan("published.rs", fixture);
    assert_eq!(found.writers["published.rs"], 2);
    assert!(found.kinds.contains("partial"));
}

#[test]
fn new_tables_files_and_writes_in_known_modules_are_detected() {
    let mut found = Found::default();
    found.scan(
        "atoll-server/src/network.rs",
        r#"
        const SECRET: Table<(), Data> = Table::new(
            "unregistered.contacts", 1);
        fs::write(path, bytes)?;
        file.persist(path)?;
        publish(dir.join("unregistered.json"), &contacts)?;
        publish(dir.join("other.unregistered"), &contacts)?;
        publish(dir.join("new_contacts"), &contacts)?;
        publish(dir.join(format!("{id}.contacts")), &contacts)?;
        const FOLDER: &str = "contact-folder-v1";
        fs::create_dir(dir.join(FOLDER))?;
    "#,
    );
    assert!(found.tables.contains("unregistered.contacts"));
    assert!(found.kinds.contains("unregistered.json"));
    assert!(found.kinds.contains("other.unregistered"));
    assert!(found.kinds.contains("new_contacts"));
    assert!(found.kinds.contains("{id}.contacts"));
    assert!(found.kinds.contains("contact-folder-v1"));
    assert_eq!(found.writers["atoll-server/src/network.rs"], 2);
}
