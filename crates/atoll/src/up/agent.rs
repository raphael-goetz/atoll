//! The local agent has its own lifetime. Its parent holds the write end of
//! the bootstrap pipe until control has recorded all the game exits.

use std::{
    io::{self, BufRead, Read},
    net::SocketAddr,
    path::PathBuf,
    process::Stdio,
    time::Duration,
};

use atoll_node::Agent;
use atoll_types::{ApiError, ErrorCode};
use serde::{Deserialize, Serialize};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin, Command},
    sync::oneshot,
    time::{Instant, sleep, timeout},
};

use super::{seed::Seed, unavailable};

#[derive(Serialize, Deserialize)]
struct Local {
    api: SocketAddr,
    root: PathBuf,
    token: String,
}

fn failed(_: impl std::fmt::Display) -> ApiError {
    unavailable("Cannot start or communicate with the local node")
}

/// Never put a credential in argv, the ambient environment or the process log.
pub(super) struct Node {
    child: Child,
    pipe: ChildStdin,
    /// Its log goes to the same terminal and looks like the one of `up`.
    pub(super) calm: bool,
}

impl Node {
    pub(super) async fn start(seed: &Seed, api: SocketAddr, calm: bool) -> Result<Self, ApiError> {
        let mut command = Command::new(std::env::current_exe().map_err(failed)?);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .args(["node", "local"])
            .args(calm.then_some("--calm"))
            .env_clear()
            .env("TOKIO_WORKER_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(failed)?;
        let mut pipe = child
            .stdin
            .take()
            .ok_or_else(|| unavailable("Missing node pipe"))?;
        let mut bytes = serde_json::to_vec(&Local {
            api,
            root: seed.node_dir.clone(),
            token: seed.node_token.clone(),
        })
        .map_err(failed)?;
        bytes.push(b'\n');
        pipe.write_all(&bytes).await.map_err(failed)?;
        Ok(Self { child, pipe, calm })
    }

    pub(super) fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub(super) fn exited(&mut self) -> Result<bool, ApiError> {
        Ok(self.child.try_wait().map_err(failed)?.is_some())
    }

    pub(super) async fn wait(&mut self) -> Result<(), ApiError> {
        self.child.wait().await.map(|_| ()).map_err(failed)
    }

    pub(super) async fn stop(mut self) -> Result<(), ApiError> {
        drop(self.pipe);
        match timeout(Duration::from_secs(30), self.child.wait()).await {
            Ok(Ok(status)) if status.success() => Ok(()),
            Err(_) => {
                self.child.kill().await.map_err(failed)?;
                Err(unavailable("Node did not acknowledge shutdown"))
            }
            _ => Err(unavailable("Local node exited before confirming shutdown")),
        }
    }
}

pub(crate) async fn local() -> Result<(), ApiError> {
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(16384)
        .read_line(&mut line)
        .map_err(failed)?;
    let local: Local = serde_json::from_str(&line).map_err(failed)?;
    let node_error = |e: atoll_node::Error| ApiError::new(e.code(), e.to_string());
    let origin = format!("http://{}", local.api);
    // On rapid restart after host failure, the old agent can still be
    // finishing its bounded EOF cleanup under the exclusive node lease.
    let start = Instant::now();
    let mut agent = loop {
        match Agent::open_local(&origin, &local.root, local.token.clone()) {
            Err(atoll_node::Error::Busy) if start.elapsed() < Duration::from_secs(15) => {
                sleep(Duration::from_millis(250)).await;
            }
            result => break result.map_err(node_error)?,
        }
    };
    let (closed, shutdown) = oneshot::channel();
    // A blocking stdin read on the Tokio pool would prevent a failed agent
    // from exiting for restart while its parent still holds the pipe.
    std::thread::Builder::new()
        .spawn(move || {
            let _ = closed.send(io::stdin().read(&mut [0]));
        })
        .map_err(failed)?;
    tokio::select! {
        result = agent.run() => result.map_err(node_error),
        eof = shutdown => {
            agent.shutdown().await.map_err(node_error)?;
            if !matches!(eof, Ok(Ok(0))) {
                return Err(ApiError::new(ErrorCode::Unavailable, "Unexpected node control frame"));
            }
            Ok(())
        }
    }
}
