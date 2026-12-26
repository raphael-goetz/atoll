//! A single verified development build per process directory. The agent
//! delivers its command only after staging finishes. The server verifies both
//! pins again before activation, including after an interrupted transfer.
//! A content release for the same process has its own offer in [crate::reload],
//! with other file names, so neither replaces the other.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};

use atoll_client::Client;
use atoll_control::{DevAction, FetchArtifact, Intent, Work};
use atoll_ops::{control::NODE_ARTIFACT, games::COMPONENT_BYTES};
use atoll_store::BlobId;
use atoll_types::{InstanceId, NetworkId};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tempfile::NamedTempFile;
use tokio::{sync::Mutex, task::JoinHandle};
use tracing::warn;

use crate::{Error, access::regular_file, transfer::Control};

const COMPONENT: &str = "game-reload.wasm";
const MANIFEST: &str = "game-reload.json";
const MANIFEST_BYTES: usize = 1 << 20;

type Key = (InstanceId, u64, u64);

struct Job(JoinHandle<Result<(), Error>>);

impl Drop for Job {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default)]
pub(crate) struct Stager {
    tasks: HashMap<Key, Job>,
    filling: Arc<Mutex<()>>,
}

impl Stager {
    pub(crate) fn retain(&mut self, work: &[Work]) {
        self.tasks.retain(|&(id, generation, sequence), _| {
            work.iter().any(|w| {
                w.assignment.id == id
                    && w.assignment.generation == generation
                    && w.assignment.intent == Intent::Run
                    && w.dev_command
                        .as_ref()
                        .is_some_and(|c| c.sequence == sequence)
            })
        });
    }

    /// A failed transfer also releases the command. The server then refuses
    /// the missing pair and acknowledges the sequence, allowing a retry.
    pub(crate) async fn ready(
        &mut self,
        client: &Client,
        network_id: NetworkId,
        work: &Work,
        directory: &Path,
    ) -> bool {
        let Some(command) = &work.dev_command else {
            return true;
        };
        let DevAction::Reload {
            build, manifest, ..
        } = &command.action
        else {
            return true;
        };
        let key = (command.instance_id, command.generation, command.sequence);
        if let Some(job) = self.tasks.get(&key) {
            if !job.0.is_finished() {
                return false;
            }
            if let Some(mut job) = self.tasks.remove(&key)
                && !matches!((&mut job.0).await, Ok(Ok(())))
            {
                warn!(instance = %key.0, sequence = key.2, "could not stage game reload");
            }
            return true;
        }
        let directory = directory.to_owned();
        let filling = self.filling.clone();
        let client = client.clone();
        let node_id = work.assignment.node_id;
        let pins = [
            (*build, COMPONENT, COMPONENT_BYTES),
            (*manifest, MANIFEST, MANIFEST_BYTES),
        ];
        let task = tokio::spawn(async move {
            let _guard = filling.lock().await;
            let control = Control::new(client, Duration::from_secs(30));
            for (digest, name, limit) in pins {
                let request = FetchArtifact {
                    network_id,
                    node_id,
                    instance_id: key.0,
                    generation: key.1,
                    digest,
                };
                let encoded: String = control.read(NODE_ARTIFACT, &request).await?;
                let bytes = STANDARD.decode(encoded).map_err(|_| Error::Assignment)?;
                if bytes.len() > limit || BlobId::digest(&bytes) != digest {
                    return Err(Error::Assignment);
                }
                let mut file = NamedTempFile::new_in(&directory)?;
                file.write_all(&bytes)?;
                file.as_file().sync_all()?;
                file.persist(directory.join(name))
                    .map_err(|err| err.error)?;
            }
            Ok(())
        });
        self.tasks.insert(key, Job(task));
        false
    }
}

/// Read a replacement component and its JSON manifest in the managed server's
/// absolute generation directory. Only a complete pair matching the command is usable.
pub fn read_game_reload(
    directory: &Path,
    build: BlobId,
    manifest: BlobId,
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let read = |name: &str, digest: BlobId, limit: usize| {
        let mut bytes = Vec::new();
        regular_file(&directory.join(name))?
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit || BlobId::digest(&bytes) != digest {
            return Err(Error::Assignment);
        }
        Ok(bytes)
    };
    Ok((
        read(COMPONENT, build, COMPONENT_BYTES)?,
        read(MANIFEST, manifest, MANIFEST_BYTES)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reload;

    #[test]
    fn a_release_and_a_game_build_wait_side_by_side() -> Result<(), Error> {
        let root = tempfile::tempdir()?;
        let directory = root.path().canonicalize()?;
        let game = || read_game_reload(&directory, BlobId::digest(b"two"), BlobId::digest(b"v2"));
        let offer = reload::Reload {
            instance: InstanceId::generate(),
            generation: 1,
            expected: atoll_types::ReleaseId::generate(),
            release: atoll_types::ReleaseId::generate(),
            source: Err("Not staged.".into()),
        };
        let path = directory.join(reload::FILE);
        crate::local::publish(&path, &offer)?;
        std::fs::write(directory.join(COMPONENT), b"two")?;
        std::fs::write(directory.join(MANIFEST), b"v2")?;
        assert_eq!(reload::Reload::read(&path), Some(offer.clone()));
        assert_eq!(game()?, (b"two".to_vec(), b"v2".to_vec()));
        std::fs::remove_file(&path)?;
        assert!(game().is_ok());
        crate::local::publish(&path, &offer)?;
        assert!(game().is_ok());
        Ok(())
    }

    #[test]
    fn an_interrupted_replacement_never_mixes_two_builds() -> Result<(), Error> {
        let root = tempfile::tempdir()?;
        let directory = root.path().canonicalize()?;
        let read = || read_game_reload(&directory, BlobId::digest(b"two"), BlobId::digest(b"v2"));
        std::fs::write(root.path().join(COMPONENT), b"two")?;
        assert!(read().is_err());
        std::fs::write(root.path().join(MANIFEST), b"v1")?;
        assert!(read().is_err());
        std::fs::write(root.path().join(MANIFEST), b"v2")?;
        assert_eq!(read()?, (b"two".to_vec(), b"v2".to_vec()));
        std::fs::write(root.path().join(COMPONENT), b"one")?;
        assert!(read().is_err());
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir()?;
            let path = outside.path().join("another.wasm");
            std::fs::write(&path, b"two")?;
            std::fs::remove_file(root.path().join(COMPONENT))?;
            std::os::unix::fs::symlink(path, root.path().join(COMPONENT))?;
            assert!(read().is_err());
        }
        Ok(())
    }
}
