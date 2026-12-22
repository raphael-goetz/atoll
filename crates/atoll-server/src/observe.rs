//! Staff observation on a managed server. The proxy sends each step over the
//! authenticated preface of the Java port; this module runs it at the tick
//! boundary and answers. The control plane decides which step is allowed, see
//! `docs/architecture/staff-console.md`.

use std::{
    io,
    sync::{Arc, OnceLock},
};

use atoll_control::handoff::{self, Arrival, Pending};
use atoll_moderation::observe::HostCommand;
use atoll_pumpkin::{CommandQueue, RunningEngine};
use atoll_types::InstanceId;
use tokio::net::TcpStream;

/// Tick queue for staff requests, filled once the engine runs. Requests that
/// arrive earlier are refused.
#[derive(Clone, Default)]
pub(crate) struct Staff(Arc<OnceLock<CommandQueue>>);

fn refused() -> io::Error {
    io::ErrorKind::ConnectionAborted.into()
}

impl Staff {
    pub(crate) fn serve(&self, engine: &RunningEngine) {
        let _ = self.0.set(engine.commands());
    }

    /// Accept a player's seat, or answer a staff request and end the
    /// connection with an error so that no login follows on it.
    pub(crate) async fn accept(
        &self,
        socket: &mut TcpStream,
        key: &[u8],
        assignment: (InstanceId, u64),
    ) -> io::Result<Pending> {
        let request = match handoff::receive(socket, key, assignment).await? {
            Arrival::Seat(pending) => return Ok(*pending),
            Arrival::Staff(request) => request,
        };
        let command: HostCommand = request.read()?;
        let (_, answer) = self
            .0
            .get()
            .ok_or_else(refused)?
            .try_enqueue(move |ctx| ctx.observe(command, assignment.0))
            .map_err(|_| refused())?
            .wait()
            .await
            .map_err(|_| refused())?;
        request.reply(socket, key, &answer).await?;
        Err(refused())
    }
}
