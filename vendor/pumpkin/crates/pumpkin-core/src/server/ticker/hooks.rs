use crate::server::Server;
use std::{
    num::{NonZeroU16, NonZeroUsize},
    time::Duration,
};
use tokio::sync::mpsc;

type Command = Box<dyn FnOnce(&Server, u64) + Send>;

/// Host hooks owned exclusively by the ticker. Standalone servers need neither hook.
#[derive(Default)]
pub struct TickHooks {
    commands: Option<mpsc::Receiver<Command>>,
    observer: Option<Box<dyn FnMut(TickSample) + Send>>,
}

/// Cloneable producer for one server's bounded pre-tick queue.
#[derive(Clone)]
pub struct TickCommands(mpsc::Sender<Command>);

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum EnqueueError {
    #[error("tick command queue is full")]
    Full,
    #[error("ticker is closed")]
    Closed,
}

impl TickCommands {
    /// Submit without waiting for space. The command receives the number of the tick
    /// about to run, starting at one. Keep work short and synchronous.
    pub fn try_enqueue(
        &self,
        command: impl FnOnce(&Server, u64) + Send + 'static,
    ) -> Result<(), EnqueueError> {
        self.0
            .try_send(Box::new(command))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => EnqueueError::Full,
                mpsc::error::TrySendError::Closed(_) => EnqueueError::Closed,
            })
    }
}

/// One completed tick, measured through the final game callback, before the observer.
#[derive(Clone, Copy, Debug, Default)]
pub struct TickSample {
    pub tick_count: u64,
    pub duration: Duration,
    pub command_duration: Duration,
    pub simulation_duration: Duration,
    pub end_event_duration: Duration,
    pub scheduling_delay: Duration,
    pub missed_deadline: bool,
    pub commands_run: usize,
    pub queue_depth: usize,
    pub entities: usize,
    pub loaded_chunks: usize,
    pub players_online: usize,
}

impl TickHooks {
    #[must_use]
    pub fn with_command_queue(capacity: NonZeroU16) -> (Self, TickCommands) {
        let (sender, receiver) = mpsc::channel(NonZeroUsize::from(capacity).get());
        (
            Self {
                commands: Some(receiver),
                observer: None,
            },
            TickCommands(sender),
        )
    }

    /// Runs on the ticker. Publish a snapshot here and perform any I/O elsewhere.
    pub fn observe(&mut self, observer: impl FnMut(TickSample) + Send + 'static) {
        self.observer = Some(Box::new(observer));
    }

    pub(super) fn run_commands(&mut self, server: &Server, tick: u64) -> usize {
        let Some(queue) = &mut self.commands else {
            return 0;
        };
        // Freeze the batch size at the boundary. Producers (including a command
        // itself) cannot refill the queue fast enough to starve simulation.
        let mut count = 0;
        for _ in 0..queue.len() {
            let Ok(command) = queue.try_recv() else {
                break;
            };
            command(server, tick);
            count += 1;
        }
        count
    }

    pub(super) fn report(&mut self, server: &Server, mut sample: TickSample) {
        if let Some(observer) = &mut self.observer {
            sample.queue_depth = self.commands.as_ref().map_or(0, mpsc::Receiver::len);
            sample.players_online = server.get_player_count();
            for world in server.worlds.load().iter() {
                sample.entities += world.entities.load().len();
                sample.loaded_chunks += world.level.loaded_chunk_count();
            }
            observer(sample);
        }
    }
}
