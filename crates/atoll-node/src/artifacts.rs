//! Materialize the controller's immutable inputs without opening its database.

use std::{
    fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
};

use atoll_control::{JAVA_PROTOCOL, Work, WorldPolicy};
use atoll_store::{BlobError, BlobId, BlobStore};
use tempfile::NamedTempFile;
use toml::{Table, Value};

#[derive(Debug, thiserror::Error)]
pub(crate) enum PrepareError {
    #[error("incompatible Java protocol")]
    Protocol,
    #[error("runtime incompatible with node launch mode")]
    Runtime,
    #[error("artifact verification failed")]
    Blob(#[from] BlobError),
    #[error("instance staging failed")]
    Io(#[from] io::Error),
    #[error("invalid pinned server configuration")]
    Config,
    #[error("this node cannot materialize the requested map snapshot")]
    Map,
    #[error("pinned configuration names another distro than the manifest")]
    Distro,
}

impl PrepareError {
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Protocol => "protocol_mismatch",
            Self::Runtime => "incompatible_runtime",
            Self::Blob(BlobError::Corrupt) => "artifact_corrupt",
            Self::Blob(_) => "artifact_unavailable",
            Self::Io(_) => "staging_failed",
            Self::Config => "invalid_configuration",
            Self::Map => "unsupported_map_snapshot",
            Self::Distro => "distro_mismatch",
        }
    }
}

/// The cache handle that checks `pin`. A runtime pin is an executable and may
/// be far larger than the generic blob limit, so it is checked against
/// `RUNTIME_ARTIFACT_MAX_BYTES`. Every other pin keeps the generic limit.
pub(crate) fn for_pin(objects: &BlobStore, runtime: BlobId, pin: BlobId) -> BlobStore {
    if pin == runtime {
        objects.clone().for_runtime_artifacts()
    } else {
        objects.clone()
    }
}

pub(crate) fn prepare(
    cache: &Path,
    directory: &Path,
    work: &Work,
    grace_ms: u64,
    local_forwarding: Option<&Path>,
) -> Result<PathBuf, PrepareError> {
    let manifest = &work.manifest;
    if manifest.distro == "dev" && work.environment != "dev" {
        return Err(PrepareError::Distro);
    }
    if manifest.protocol != JAVA_PROTOCOL {
        return Err(PrepareError::Protocol);
    }
    if local_forwarding.is_some()
        != (manifest.runtime_digest == BlobId::digest(crate::LOCAL_RUNTIME))
    {
        return Err(PrepareError::Runtime);
    }
    let objects = BlobStore::open(cache)?;
    for pin in manifest.retained_blobs() {
        for_pin(&objects, manifest.runtime_digest, pin).verify(pin)?;
    }
    if manifest.map.is_some()
        && (!matches!(manifest.distro.as_str(), "lobby" | "arena" | "dev")
            || !crate::arena_map::staged(directory))
    {
        // A direct pin alone does not provide a complete world tree.
        return Err(PrepareError::Map);
    }
    stage_games(&objects, directory, manifest)?;
    let config = objects
        .with_max_bytes(1024 * 1024)
        .get(manifest.configuration)?;
    let rendered = render(&config, work, grace_ms, local_forwarding)?;
    let mut temporary = NamedTempFile::new_in(directory)?;
    temporary.write_all(rendered.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(directory.join("atoll.toml"))
        .map_err(|error| error.error)?;

    if local_forwarding.is_some() {
        // The authenticated monitor launches the same executable with its
        // existing server arguments and one-time runtime bootstrap on stdin.
        return Ok(std::env::current_exe()?);
    }

    // The local BlobStore documents the sharded layout in crates/atoll-store/src/blob.rs.
    let digest = manifest.runtime_digest.to_string();
    let executable = cache.join("blobs").join(&digest[..2]).join(&digest[2..]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o500))?;
    }
    Ok(fs::canonicalize(executable)?)
}

/// The instance data directory shared by its generations (`../data` from
/// the attempt directory, as rendered into `atoll.toml`).
pub(crate) fn data_dir(directory: &Path) -> PathBuf {
    directory.parent().unwrap_or(directory).join("data")
}

/// Stage the pinned game component and its manifest into `data/games` as
/// `<digest>.wasm` and `<digest>.json`, replacing builds of earlier
/// generations. Both blobs were verified above. Without a pinned game the
/// directory is removed, so the arena starts no game host.
fn stage_games(
    objects: &BlobStore,
    directory: &Path,
    manifest: &atoll_control::Manifest,
) -> Result<(), PrepareError> {
    let games = data_dir(directory).join("games");
    match fs::remove_dir_all(&games) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let (Some(component), Some(game_manifest)) = (manifest.game, manifest.game_manifest) else {
        return Ok(());
    };
    fs::create_dir_all(&games)?;
    let name = component.to_string();
    for (pin, extension, limit) in [
        (component, "wasm", 64 << 20),
        (game_manifest, "json", 1 << 20),
    ] {
        let bytes = objects.clone().with_max_bytes(limit).get(pin)?;
        let mut temporary = NamedTempFile::new_in(&games)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(games.join(format!("{name}.{extension}")))
            .map_err(|error| error.error)?;
    }
    Ok(())
}

fn section<'a>(parent: &'a mut Table, name: &str) -> Result<&'a mut Table, PrepareError> {
    parent
        .entry(name)
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
        .ok_or(PrepareError::Config)
}

fn render(
    bytes: &[u8],
    work: &Work,
    grace_ms: u64,
    local_forwarding: Option<&Path>,
) -> Result<String, PrepareError> {
    let text = std::str::from_utf8(bytes).map_err(|_| PrepareError::Config)?;
    // Keep diagnostics independent of the pinned bytes. Parser errors can echo input.
    let mut config: Table = toml::from_str(text).map_err(|_| PrepareError::Config)?;
    let server = config
        .get_mut("server")
        .and_then(Value::as_table_mut)
        .ok_or(PrepareError::Config)?;
    server.insert(
        "bind_address".into(),
        Ipv4Addr::LOCALHOST.to_string().into(),
    );
    server.insert("port".into(), i64::from(work.assignment.port).into());
    // The manifest is the authority on the runtime profile. Server distros
    // are written as-is; roles without a server profile keep none.
    if matches!(
        work.manifest.distro.as_str(),
        "lobby" | "arena" | "build" | "survival" | "dev"
    ) {
        let distro = Value::String(work.manifest.distro.clone());
        match server.get("distro") {
            Some(configured) if *configured != distro => return Err(PrepareError::Distro),
            _ => {
                server.insert("distro".into(), distro);
            }
        }
    }
    server.insert("data_dir".into(), "../data".into());
    // Omitted player capacity means no advertised seats. The engine interprets
    // a literal zero as unlimited, so retain its configured limit in that case.
    let players = work.manifest.capacity.players;
    if players > 0 {
        server.insert("max_players".into(), players.into());
    }
    // Leave three seconds of the monitor deadline for saving when possible.
    let grace = (grace_ms / 1000).saturating_sub(3).min(u64::from(u32::MAX));
    server.insert("drain_grace_seconds".into(), (grace as u32).into());
    if server.contains_key("forwarding") {
        let secret = local_forwarding
            .unwrap_or_else(|| Path::new("../data/forwarding.secret"))
            .to_str()
            .ok_or(PrepareError::Config)?;
        section(server, "forwarding")?.insert("secret_file".into(), secret.into());
    } else if local_forwarding.is_some() {
        return Err(PrepareError::Config);
    }

    let cores = work.manifest.resources.steady.cpu_millis.div_ceil(1000);
    let host = std::thread::available_parallelism().map_or(1, |n| n.get());
    let limit = i64::from(cores).min(host as i64).max(1);
    let workers = section(server, "workers")?;
    for pool in ["simulation", "compute", "generation", "chunk_io"] {
        let configured = workers.entry(pool).or_insert(Value::Integer(1));
        let count = configured
            .as_integer()
            .filter(|&n| n > 0)
            .ok_or(PrepareError::Config)?;
        *configured = Value::Integer(count.min(limit));
    }

    // The engine requires an existing level.dat for immutable snapshot modes.
    // Without a map, generate disposable terrain in the attempt's private root.
    // Persistent instances use the engine's lock and monotonic writer generation.
    let storage = section(server, "storage")?;
    for field in ["directory", "source", "convert", "writer_generation"] {
        storage.remove(field);
    }
    storage.insert("mode".into(), "writable".into());
    let writable = work.manifest.world == WorldPolicy::Writable;
    if !writable {
        storage.insert("directory".into(), "world".into());
    }
    if work.manifest.distro == "dev" && !writable {
        server.insert("player_data".into(), false.into());
        let matches = work.manifest.capacity.matches;
        if matches > 0 {
            section(server, "arena")?.insert("matches".into(), matches.into());
            section(server, "storage")?.insert("missing_chunks".into(), "empty".into());
            server.insert("world".into(), "void".into());
        }
    }
    section(server, "capabilities")?.insert("chunk_saving".into(), writable.into());
    toml::to_string(&config).map_err(|_| PrepareError::Config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::{GroupId, InstanceId, NodeId, TemplateId, Timestamp};
    use serde_json::json;
    use std::io::Read as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn work(runtime: BlobId, configuration: BlobId) -> Result<Work, serde_json::Error> {
        serde_json::from_value(json!({
            "id": InstanceId::generate(), "group_id": GroupId::generate(),
            "node_id": NodeId::generate(), "generation": 1, "port": 26001,
            "intent": "run", "template_id": TemplateId::generate(), "revision": 1,
            "environment": "dev", "restarts": 0, "phase": "assigned",
            "observed_at": Timestamp::now(),
            "manifest": {
                "runtime_digest": runtime, "configuration": configuration,
                "protocol": JAVA_PROTOCOL, "distro": "lobby",
                "capacity": {"players": 16},
                "resources": {
                    "steady": {"cpu_millis": 200, "memory_mib": 128},
                    "startup": {"cpu_millis": 300, "memory_mib": 256}
                }
            }
        }))
    }

    #[test]
    fn refuses_dev_outside_its_environment_before_staging() -> TestResult {
        let cache = tempfile::tempdir()?;
        let mut request = work(BlobId::digest(b"runtime"), BlobId::digest(b"config"))?;
        request.manifest.distro = "dev".into();
        request.environment = "production".into();
        let attempt = cache.path().join("attempt");
        assert!(matches!(
            prepare(cache.path(), &attempt, &request, 5000, None),
            Err(PrepareError::Distro)
        ));
        assert!(!attempt.try_exists()?);
        Ok(())
    }

    #[test]
    fn reuses_verified_cache_and_refuses_damage_or_missing_pins() -> TestResult {
        let cache = tempfile::tempdir()?;
        let stage = BlobStore::open(cache.path())?;
        let mut job = work(stage.put(b"runtime")?, stage.put(b"[server]")?)?;
        let attempt = tempfile::tempdir()?;
        let run = |job: &Work| prepare(cache.path(), attempt.path(), job, 5000, None);
        let path = run(&job)?;
        assert_eq!(path, run(&job)?);

        job.manifest.pack = Some(BlobId::digest(b"absent"));
        assert!(matches!(
            run(&job),
            Err(PrepareError::Blob(BlobError::Io(_)))
        ));
        job.manifest.pack = None;
        fs::remove_file(&path)?;
        fs::write(&path, b"incomplete")?;
        assert!(matches!(
            run(&job),
            Err(PrepareError::Blob(BlobError::Corrupt))
        ));
        Ok(())
    }

    /// Put a sparse object of `len` zero bytes into the cache at `id`.
    fn sparse(cache: &Path, id: BlobId, len: u64) -> io::Result<()> {
        let hex = id.to_string();
        let dir = cache.join("blobs").join(&hex[..2]);
        fs::create_dir_all(&dir)?;
        fs::File::create(dir.join(&hex[2..]))?.set_len(len)
    }

    #[test]
    fn runtime_larger_than_the_generic_limit_is_verified_but_not_beyond_its_own() -> TestResult {
        let cache = tempfile::tempdir()?;
        let stage = BlobStore::open(cache.path())?;
        let config = stage.put(b"[server]")?;
        let attempt = tempfile::tempdir()?;

        let size = atoll_store::DEFAULT_BLOB_MAX_BYTES + 1;
        let runtime = BlobId::digest_reader(io::repeat(0).take(size))?;
        sparse(cache.path(), runtime, size)?;
        let job = work(runtime, config)?;
        let path = prepare(cache.path(), attempt.path(), &job, 5000, None)?;
        assert_eq!(fs::metadata(path)?.len(), size);

        // Only runtimes get the larger limit.
        let mut job = job;
        job.manifest.pack = Some(runtime);
        job.manifest.runtime_digest = stage.put(b"runtime")?;
        let error = prepare(cache.path(), attempt.path(), &job, 5000, None)
            .expect_err("a pack keeps the generic limit");
        assert!(matches!(
            error,
            PrepareError::Blob(BlobError::TooLarge { limit }) if limit == atoll_store::DEFAULT_BLOB_MAX_BYTES
        ));

        let huge = BlobId::digest(b"beyond the runtime limit");
        sparse(
            cache.path(),
            huge,
            atoll_store::RUNTIME_ARTIFACT_MAX_BYTES + 1,
        )?;
        let job = work(huge, config)?;
        let error = prepare(cache.path(), attempt.path(), &job, 5000, None)
            .expect_err("over the runtime limit");
        assert!(matches!(
            error,
            PrepareError::Blob(BlobError::TooLarge { limit }) if limit == atoll_store::RUNTIME_ARTIFACT_MAX_BYTES
        ));
        assert_eq!(error.reason(), "artifact_unavailable");
        Ok(())
    }

    #[test]
    fn the_manifest_distro_reaches_the_server_configuration() -> TestResult {
        let cache = tempfile::tempdir()?;
        let stage = BlobStore::open(cache.path())?;
        let mut job = work(stage.put(b"runtime")?, stage.put(b"[server]")?)?;
        let attempt = tempfile::tempdir()?;
        let run = |job: &Work| prepare(cache.path(), attempt.path(), job, 5000, None);
        run(&job)?;
        let rendered: Table =
            toml::from_str(&fs::read_to_string(attempt.path().join("atoll.toml"))?)?;
        assert_eq!(rendered["server"]["distro"].as_str(), Some("lobby"));
        job.manifest.configuration = stage.put(b"[server]\ndistro = 'lobby'")?;
        run(&job)?;
        job.manifest.configuration = stage.put(b"[server]\ndistro = 'survival'")?;
        assert!(matches!(run(&job), Err(PrepareError::Distro)));
        Ok(())
    }

    #[test]
    fn a_pinned_game_is_staged_and_replaced_per_generation() -> TestResult {
        let cache = tempfile::tempdir()?;
        let stage = BlobStore::open(cache.path())?;
        let mut job = work(stage.put(b"runtime")?, stage.put(b"[server]")?)?;
        let instance = tempfile::tempdir()?;
        let attempt = instance.path().join("1");
        fs::create_dir_all(&attempt)?;
        let component = stage.put(b"\0asm component")?;
        let manifest = stage.put(br#"{"game":"capture","version":"1"}"#)?;
        job.manifest.game = Some(component);
        job.manifest.game_manifest = Some(manifest);
        prepare(cache.path(), &attempt, &job, 5000, None)?;
        let games = instance.path().join("data/games");
        assert_eq!(
            fs::read(games.join(format!("{component}.wasm")))?,
            b"\0asm component"
        );
        assert_eq!(
            fs::read(games.join(format!("{component}.json")))?,
            br#"{"game":"capture","version":"1"}"#
        );
        job.manifest.game = None;
        job.manifest.game_manifest = None;
        prepare(cache.path(), &attempt, &job, 5000, None)?;
        assert!(!games.exists(), "a generation without a game stages none");
        Ok(())
    }

    #[test]
    fn bundled_runtime_requires_local_mode_and_forwarding() -> TestResult {
        let cache = tempfile::tempdir()?;
        let stage = BlobStore::open(cache.path())?;
        let mut job = work(stage.put(crate::LOCAL_RUNTIME)?, stage.put(b"[server]")?)?;
        let attempt = tempfile::tempdir()?;
        let secret = cache.path().join("forwarding.secret");
        let run = |job: &Work, forwarding: Option<&Path>| {
            prepare(cache.path(), attempt.path(), job, 5000, forwarding)
        };
        assert!(matches!(run(&job, None), Err(PrepareError::Runtime)));
        assert!(matches!(
            run(&job, Some(&secret)),
            Err(PrepareError::Config)
        ));
        job.manifest.configuration = stage.put(
            b"[server.forwarding]\nsecret_file = 'untrusted'\ntrusted_proxies = ['localhost']",
        )?;
        assert_eq!(run(&job, Some(&secret))?, std::env::current_exe()?);
        let rendered: Table =
            toml::from_str(&fs::read_to_string(attempt.path().join("atoll.toml"))?)?;
        assert_eq!(
            rendered["server"]["forwarding"]["secret_file"].as_str(),
            secret.to_str()
        );
        job.manifest.runtime_digest = stage.put(b"other runtime")?;
        assert!(matches!(
            run(&job, Some(&secret)),
            Err(PrepareError::Runtime)
        ));
        Ok(())
    }

    #[test]
    fn rejects_incompatible_inputs_before_config_publication() -> TestResult {
        let cache = tempfile::tempdir()?;
        let stage = BlobStore::open(cache.path())?;
        let attempt = tempfile::tempdir()?;
        let mut job = work(stage.put(b"runtime")?, stage.put(b"[server]")?)?;
        let run = |job: &Work| prepare(cache.path(), attempt.path(), job, 5000, None);
        job.manifest.map = Some(stage.put(b"snapshot")?);
        assert!(matches!(run(&job), Err(PrepareError::Map)));
        job.manifest.map = None;
        job.manifest.protocol = 0;
        assert!(matches!(run(&job), Err(PrepareError::Protocol)));
        assert!(!attempt.path().join("atoll.toml").try_exists()?);
        Ok(())
    }

    #[test]
    fn rendering_caps_workers_and_confines_paths() -> TestResult {
        let job = work(BlobId::digest(b"runtime"), BlobId::digest(b"config"))?;
        let config = br#"
            [server]
            motd = "fixture"
            data_dir = "../../elsewhere"
            [server.workers]
            generation = 9
            [server.storage]
            source = "../../elsewhere"
            directory = "../../elsewhere"
            [server.forwarding]
            secret_file = "../../elsewhere"
        "#;
        let table: Table = toml::from_str(&render(config, &job, 5500, None)?)?;
        let server = &table["server"];
        assert_eq!(server["port"].as_integer(), Some(26001));
        assert_eq!(server["max_players"].as_integer(), Some(16));
        assert_eq!(server["motd"].as_str(), Some("fixture"));
        assert_eq!(server["data_dir"].as_str(), Some("../data"));
        assert_eq!(server["drain_grace_seconds"].as_integer(), Some(2));
        assert!(server["storage"].get("source").is_none());
        assert_eq!(server["storage"]["directory"].as_str(), Some("world"));
        assert_eq!(
            server["capabilities"]["chunk_saving"].as_bool(),
            Some(false)
        );
        assert_eq!(
            server["forwarding"]["secret_file"].as_str(),
            Some("../data/forwarding.secret")
        );
        for pool in ["simulation", "compute", "generation", "chunk_io"] {
            assert_eq!(server["workers"][pool].as_integer(), Some(1));
        }
        assert!(render(b"[server.workers]\ncompute = 0", &job, 5000, None).is_err());
        Ok(())
    }

    #[test]
    fn persistent_world_uses_engine_writer_fence_and_default_instance_root() -> TestResult {
        let mut job = work(BlobId::digest(b"runtime"), BlobId::digest(b"config"))?;
        job.manifest.world = WorldPolicy::Writable;
        job.manifest.capacity.players = 0;
        let config = br#"
            [server]
            max_players = 12
            [server.storage]
            directory = "../../elsewhere"
            convert = true
            writer_generation = 1
            [server.capabilities]
            chunk_saving = false
        "#;
        let table: Table = toml::from_str(&render(config, &job, 5000, None)?)?;
        let server = &table["server"];
        assert_eq!(server["max_players"].as_integer(), Some(12));
        assert_eq!(server["capabilities"]["chunk_saving"].as_bool(), Some(true));
        let storage = &server["storage"];
        assert_eq!(storage["mode"].as_str(), Some("writable"));
        for field in ["directory", "convert", "writer_generation"] {
            assert!(storage.get(field).is_none());
        }
        Ok(())
    }
}
