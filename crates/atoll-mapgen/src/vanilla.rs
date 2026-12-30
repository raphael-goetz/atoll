//! Private, operator-controlled client archive. The renderer never exposes a
//! client archive or accepts download URLs or file paths from a render request.

use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
    time::{Duration, Instant},
};

use atoll_store::{BlobError, BlobId, ReadTransaction, Storage, Store, Table, WriteTransaction};
use atoll_world::GAME_VERSION;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

const INDEX: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const MAX_MANIFEST: u64 = 4 * 1024 * 1024;
const MAX_JAR: u64 = 96 * 1024 * 1024;
const CLIENTS: Table<str, CachedClient> = Table::new("mapgen.vanilla_clients", 1);

/// Trusted installation configuration. The default makes no network requests.
/// A local archive is supplied by the operator and never uploaded to Mojang.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum VanillaSource {
    /// Use the original flat-color palette for missing vanilla resources.
    #[default]
    Disabled,
    /// Read an operator-provided client archive on this machine.
    Local {
        /// Local filesystem path, never a URL.
        path: PathBuf,
    },
    /// Validated installation choice. Reject a replacement until an operator
    /// reviews it again, including a different file for the same game version.
    Pinned {
        /// Local filesystem path.
        path: PathBuf,
        /// Bytes approved when saving the setting.
        digest: BlobId,
    },
    /// Obtain the pinned release via Mojang's official HTTPS version index.
    Mojang {
        /// Must explicitly be true before either network or cache access.
        #[serde(default)]
        accept_minecraft_eula: bool,
    },
}

/// Client acquisition failures. Diagnostics omit local paths and HTTP internals.
#[derive(Debug, thiserror::Error)]
pub enum VanillaError {
    /// No affirmative acceptance in the installation configuration.
    #[error("Mojang client downloads require explicit Minecraft EULA acceptance")]
    EulaRequired,
    /// The local client archive could not be read.
    #[error(
        "Choose a readable Minecraft Java Edition {GAME_VERSION} client JAR of at most 96 MiB."
    )]
    Local,
    /// Replaced after the operator chose the file.
    #[error("The Minecraft client file has changed. Choose it again in Settings.")]
    Replaced,
    /// Network, TLS, response status or deadline failure.
    #[error("cannot download the pinned client from Mojang")]
    Download,
    /// An unexpected host, missing release or malformed manifest.
    #[error("invalid Mojang release metadata or missing pinned version")]
    Manifest,
    /// Either the release document or the archive failed verification.
    #[error("Mojang resource length or SHA-1 mismatch")]
    Integrity,
    /// Bounded reads apply to metadata and the client, including local files.
    #[error("client archive or version manifest exceeds its limit")]
    TooLarge,
    /// The private cache is unavailable.
    #[error("cannot access the private client cache")]
    Cache,
}

type Result<T> = std::result::Result<T, VanillaError>;

#[derive(Deserialize)]
struct Index {
    versions: Vec<Release>,
}

#[derive(Deserialize)]
struct Release {
    id: String,
    sha1: String,
    url: String,
}

#[derive(Deserialize)]
struct Version {
    id: String,
    downloads: Downloads,
}

#[derive(Deserialize)]
struct Downloads {
    client: Client,
}

#[derive(Deserialize)]
struct Client {
    url: String,
    sha1: String,
    size: u64,
}

#[derive(Serialize, Deserialize)]
struct CachedClient {
    blob: BlobId,
    sha1: String,
    size: u64,
}

impl VanillaSource {
    /// Validate and identify the same bytes, so a change at an existing path
    /// can refresh the pictures. This never downloads or stores anything.
    pub fn check_local(path: &std::path::Path) -> Result<BlobId> {
        read_client(path).map(|bytes| BlobId::digest(&bytes))
    }

    /// Blocking worker only. Do not initialize a TLS runtime on a cache hit.
    pub(crate) fn load(&self, store: &Store) -> Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + Duration::from_secs(18);
        self.load_with(store, |url, limit| {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(VanillaError::Download)?;
            let response = reqwest::blocking::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(remaining)
                .build()
                .and_then(|client| client.get(url).send())
                .map_err(|_| VanillaError::Download)?;
            if !response.status().is_success() {
                return Err(VanillaError::Download);
            }
            bounded(response, limit, VanillaError::Download)
        })
    }

    fn load_with(
        &self,
        store: &Store,
        mut fetch: impl FnMut(&str, u64) -> Result<Vec<u8>>,
    ) -> Result<Option<Vec<u8>>> {
        match self {
            Self::Disabled => return Ok(None),
            Self::Local { path } => return read_client(path).map(Some),
            Self::Pinned { path, digest } => {
                let bytes = read_client(path)?;
                if BlobId::digest(&bytes) != *digest {
                    return Err(VanillaError::Replaced);
                }
                return Ok(Some(bytes));
            }
            Self::Mojang {
                accept_minecraft_eula: false,
            } => return Err(VanillaError::EulaRequired),
            Self::Mojang { .. } => {}
        }

        let blobs = store.blobs().clone().with_max_bytes(MAX_JAR);
        if let Some(row) = store
            .read(|tx| tx.get(CLIENTS, GAME_VERSION))
            .map_err(|_| VanillaError::Cache)?
        {
            let cached = row.value;
            match blobs.get(cached.blob) {
                Ok(bytes) => {
                    verify(&bytes, cached.size, &cached.sha1)?;
                    return Ok(Some(bytes));
                }
                // Preview data can be collected independently of map revisions.
                Err(BlobError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {}
                Err(BlobError::Corrupt) => {}
                Err(_) => return Err(VanillaError::Cache),
            }
        }

        let index: Index = serde_json::from_slice(&fetch(INDEX, MAX_MANIFEST)?)
            .map_err(|_| VanillaError::Manifest)?;
        let release = index
            .versions
            .into_iter()
            .find(|version| version.id == GAME_VERSION)
            .ok_or(VanillaError::Manifest)?;
        if !release.url.starts_with("https://piston-meta.mojang.com/") {
            return Err(VanillaError::Manifest);
        }
        let metadata = fetch(&release.url, MAX_MANIFEST)?;
        if hex::encode(Sha1::digest(&metadata)) != release.sha1 {
            return Err(VanillaError::Integrity);
        }
        let version: Version =
            serde_json::from_slice(&metadata).map_err(|_| VanillaError::Manifest)?;
        let client = version.downloads.client;
        if version.id != GAME_VERSION
            || !client.url.starts_with("https://piston-data.mojang.com/")
            || client.size == 0
        {
            return Err(VanillaError::Manifest);
        }
        if client.size > MAX_JAR {
            return Err(VanillaError::TooLarge);
        }
        let bytes = fetch(&client.url, client.size)?;
        verify(&bytes, client.size, &client.sha1)?;
        let cached = CachedClient {
            blob: blobs.put(&bytes).map_err(|_| VanillaError::Cache)?,
            sha1: client.sha1,
            size: client.size,
        };
        store
            .write(|tx| tx.put(CLIENTS, GAME_VERSION, &cached, None))
            .map_err(|_| VanillaError::Cache)?;
        Ok(Some(bytes))
    }
}

fn read_client(path: &std::path::Path) -> Result<Vec<u8>> {
    // Follow launcher links, but inspect the handle we actually read. Opening
    // a pipe must not tie up the renderer waiting for a writer on Unix.
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        File::from(open(path, flags, Mode::empty()).map_err(|_| VanillaError::Local)?)
    };
    #[cfg(not(unix))]
    let file = File::open(path).map_err(|_| VanillaError::Local)?;
    let info = file.metadata().map_err(|_| VanillaError::Local)?;
    if !info.is_file() || info.len() > MAX_JAR {
        return Err(VanillaError::Local);
    }
    let bytes = bounded(file, info.len(), VanillaError::Local).map_err(|_| VanillaError::Local)?;
    if bytes.len() as u64 != info.len() || client_resources(&bytes).is_none() {
        return Err(VanillaError::Local);
    }
    Ok(bytes)
}

// Check one ordinary block all the way from its state to a readable sprite.
// The client uses weighted variants, including a mirrored stone model.
fn client_resources(bytes: &[u8]) -> Option<()> {
    use crate::resources::archive;
    use serde_json::Value;

    let mut zip = archive::open(bytes).ok()?;
    let mut document = |name| -> Option<Value> {
        let file = zip.by_name(name).ok()?;
        serde_json::from_slice(&bounded(file, 64 << 10, VanillaError::Local).ok()?).ok()
    };
    let version = document("version.json")?;
    if version["id"] != GAME_VERSION {
        return None;
    }
    let state = document("assets/minecraft/blockstates/stone.json")?;
    let variant = &state["variants"][""];
    let models = variant
        .as_array()
        .map_or_else(|| std::slice::from_ref(variant), Vec::as_slice);
    if !models.iter().any(|entry| {
        matches!(
            entry["model"].as_str(),
            Some("minecraft:block/stone" | "block/stone")
        )
    }) {
        return None;
    }
    let model = document("assets/minecraft/models/block/stone.json")?;
    let texture = model["textures"]["all"].as_str()?;
    let block = texture
        .strip_prefix("minecraft:")
        .unwrap_or(texture)
        .strip_prefix("block/")?;
    let file = zip
        .by_name(&format!("assets/minecraft/textures/block/{block}.png"))
        .ok()?;
    archive::decode_sprite(&bounded(file, 2 << 20, VanillaError::Local).ok()?)?;
    Some(())
}

fn verify(bytes: &[u8], size: u64, sha1: &str) -> Result<()> {
    if bytes.len() as u64 != size || hex::encode(Sha1::digest(bytes)) != sha1 {
        return Err(VanillaError::Integrity);
    }
    Ok(())
}

fn bounded(reader: impl Read, limit: u64, error: VanillaError) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(limit as usize + 1);
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| error)?;
    if bytes.len() as u64 > limit {
        return Err(VanillaError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    const SOURCE: VanillaSource = VanillaSource::Mojang {
        accept_minecraft_eula: true,
    };
    const VERSION_URL: &str = "https://piston-meta.mojang.com/v1/packages/test/release.json";
    const CLIENT_URL: &str = "https://piston-data.mojang.com/v1/objects/test/client.jar";
    const ARCHIVE: &[u8] = b"original offline fixture";

    fn offline(_: &str, _: u64) -> Result<Vec<u8>> {
        panic!("no download should be attempted");
    }

    fn fixture(url: &str, _: u64) -> Result<Vec<u8>> {
        let metadata = serde_json::to_vec(&json!({
            "id": GAME_VERSION, "downloads": {"client": {
                "sha1": hex::encode(Sha1::digest(ARCHIVE)),
                "size": ARCHIVE.len(), "url": CLIENT_URL
            }}
        }))
        .unwrap();
        Ok(match url {
            INDEX => serde_json::to_vec(&json!({"versions": [
                {"id": "unrelated", "url": "ignored", "sha1": "ignored"},
                {"id": GAME_VERSION, "url": VERSION_URL,
                 "sha1": hex::encode(Sha1::digest(&metadata))}
            ]}))
            .unwrap(),
            VERSION_URL => metadata,
            CLIENT_URL => ARCHIVE.to_vec(),
            _ => panic!("unexpected URL"),
        })
    }

    #[test]
    fn picture_source_rejects_metadata_only_and_conceals_why_a_file_is_unusable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("client.jar");
        let message = || VanillaSource::check_local(&path).unwrap_err().to_string();
        let missing = message();
        let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
        writer
            .start_file("version.json", zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        serde_json::to_writer(&mut writer, &json!({"id":GAME_VERSION})).unwrap();
        drop(writer.finish().unwrap());
        assert_eq!(message(), missing);
        std::fs::write(&path, b"not a zip").unwrap();
        assert_eq!(message(), missing);
        File::create(&path).unwrap().set_len(MAX_JAR + 1).unwrap();
        assert_eq!(message(), missing);
        assert_eq!(
            VanillaSource::check_local(dir.path())
                .unwrap_err()
                .to_string(),
            missing
        );
        assert!(missing.contains(GAME_VERSION));
    }

    #[test]
    fn disabled_local_and_unaccepted_sources_stay_offline() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let disabled = VanillaSource::default();
        assert!(disabled.load_with(&store, offline).unwrap().is_none());
        let source: VanillaSource = serde_json::from_value(json!({"source": "mojang"})).unwrap();
        assert!(matches!(
            source.load_with(&store, offline),
            Err(VanillaError::EulaRequired)
        ));
        let path = dir.path().join("test.jar");
        assert!(matches!(
            VanillaSource::check_local(&path),
            Err(VanillaError::Local)
        ));
        let archive = |version: &str, with_sprite: bool| {
            let mut writer = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            writer
                .start_file("version.json", zip::write::SimpleFileOptions::DEFAULT)
                .unwrap();
            serde_json::to_writer(&mut writer, &json!({"id":version})).unwrap();
            for (name, value) in [
                (
                    "assets/minecraft/blockstates/stone.json",
                    json!({"variants":{"":[{"model":"minecraft:block/stone"}]}}),
                ),
                (
                    "assets/minecraft/models/block/stone.json",
                    json!({"textures":{"all":"minecraft:block/stone"}}),
                ),
            ] {
                writer
                    .start_file(name, zip::write::SimpleFileOptions::DEFAULT)
                    .unwrap();
                serde_json::to_writer(&mut writer, &value).unwrap();
            }
            if !with_sprite {
                return writer.finish().unwrap().into_inner();
            }
            writer
                .start_file(
                    "assets/minecraft/textures/block/stone.png",
                    zip::write::SimpleFileOptions::DEFAULT,
                )
                .unwrap();
            let mut png = png::Encoder::new(&mut writer, 1, 1).write_header().unwrap();
            png.write_image_data(&[127]).unwrap();
            png.finish().unwrap();
            writer.finish().unwrap().into_inner()
        };
        std::fs::write(&path, archive("unrelated", true)).unwrap();
        assert!(matches!(
            VanillaSource::check_local(&path),
            Err(VanillaError::Local)
        ));
        std::fs::write(&path, archive(GAME_VERSION, false)).unwrap();
        assert!(matches!(
            VanillaSource::check_local(&path),
            Err(VanillaError::Local)
        ));
        let client = archive(GAME_VERSION, true);
        std::fs::write(&path, &client).unwrap();
        #[cfg(unix)]
        {
            let link = dir.path().join("moved.jar");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert_eq!(
                VanillaSource::check_local(&link).unwrap(),
                BlobId::digest(&client)
            );
            let pipe = dir.path().join("pipe");
            rustix::fs::mkfifoat(rustix::fs::CWD, &pipe, rustix::fs::Mode::RUSR).unwrap();
            assert!(matches!(
                VanillaSource::check_local(&pipe),
                Err(VanillaError::Local)
            ));
        }
        let changed = VanillaSource::Pinned {
            path: path.clone(),
            digest: BlobId::digest(b"previous"),
        };
        assert!(matches!(
            changed.load_with(&store, offline),
            Err(VanillaError::Replaced)
        ));
        assert_eq!(
            VanillaSource::check_local(&path).unwrap(),
            BlobId::digest(&client)
        );
        assert_eq!(
            VanillaSource::Local { path }
                .load_with(&store, offline)
                .unwrap()
                .as_deref(),
            Some(client.as_slice())
        );
        assert!(matches!(
            bounded(ARCHIVE, 3, VanillaError::Local),
            Err(VanillaError::TooLarge)
        ));
    }

    #[test]
    fn both_hashes_must_match_before_private_cache_publication() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for damaged in [VERSION_URL, CLIENT_URL] {
            let result = SOURCE.load_with(&store, |url, limit| {
                let mut bytes = fixture(url, limit)?;
                if url == damaged {
                    bytes[0] ^= 1;
                }
                Ok(bytes)
            });
            assert!(matches!(result, Err(VanillaError::Integrity)));
            assert!(
                store
                    .read(|tx| tx.get(CLIENTS, GAME_VERSION))
                    .unwrap()
                    .is_none()
            );
        }
        assert_eq!(
            SOURCE.load_with(&store, fixture).unwrap().as_deref(),
            Some(ARCHIVE)
        );
        let cached = store
            .read(|tx| tx.get(CLIENTS, GAME_VERSION))
            .unwrap()
            .unwrap()
            .value;
        assert_eq!(cached.blob, BlobId::digest(ARCHIVE));
        assert_eq!(
            SOURCE.load_with(&store, offline).unwrap().as_deref(),
            Some(ARCHIVE)
        );
        let refused = VanillaSource::Mojang {
            accept_minecraft_eula: false,
        };
        assert!(matches!(
            refused.load_with(&store, offline),
            Err(VanillaError::EulaRequired)
        ));
    }

    #[test]
    fn refuses_untrusted_release_urls_before_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for url in [
            "http://piston-meta.mojang.com/release",
            "https://example.invalid/release",
        ] {
            let result = SOURCE.load_with(&store, |request, _| {
                assert_eq!(request, INDEX);
                Ok(serde_json::to_vec(&json!({"versions": [
                    {"id": GAME_VERSION, "url": url, "sha1": "unused"}
                ]}))
                .unwrap())
            });
            assert!(matches!(result, Err(VanillaError::Manifest)));
        }
    }
}
