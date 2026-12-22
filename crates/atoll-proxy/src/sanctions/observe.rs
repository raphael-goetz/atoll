//! Carries out staff observations for the staff characters on this listener.
//! The control plane's state machine (`atoll_moderation::observe`) decides
//! each step and persists it. This worker asks for the outstanding steps,
//! runs them against the game servers and the staff character's own session,
//! and reports what happened. It keeps no state, so a restart resumes.
//! See `docs/architecture/staff-console.md`.

use std::{
    collections::{BTreeSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use atoll_auth::players::console::Work;
use atoll_control::handoff;
use atoll_moderation::observe::{Effect, HostCommand, HostReply, Notice, Outcome, Signal};
use atoll_types::{InstanceId, players::PlayerRef};
use tokio::{task::JoinSet, time::sleep};

use super::{Failure, Remote, Request};
use crate::{Backend, BackendDirectory, Proxy, SwitchError, SwitchHandle, chat::Hub};

/// Pause before a step that made no progress is asked for again.
const RETRY: Duration = Duration::from_millis(250);
/// Pause after a refused way home, which usually needs a server to recover.
const HOME_RETRY: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct Driver {
    remote: Remote,
    directory: Arc<dyn BackendDirectory>,
    switches: SwitchHandle,
    secret: Arc<str>,
    chat: Option<Arc<Hub>>,
}

pub(crate) async fn serve(proxy: &Proxy) {
    // Only managed servers answer staff requests. Without them every
    // observation would wait for its timeout.
    let Some(edge) = proxy.sanctions.as_ref() else {
        return std::future::pending().await;
    };
    let driver = Driver {
        remote: edge.shared.remote.clone(),
        directory: proxy.directory.clone(),
        switches: proxy.switches(),
        secret: proxy.secret.as_str().into(),
        chat: proxy.chat.clone(),
    };
    // A slow transfer of one staff character must not hold up another.
    let mut tasks = JoinSet::new();
    let mut busy = BTreeSet::new();
    let mut idle = true;
    loop {
        let found = driver
            .remote
            .request::<Vec<Work>>(Request::Observe {
                wait: idle && busy.is_empty(),
            })
            .await;
        let Ok(found) = found else {
            sleep(HOME_RETRY).await;
            continue;
        };
        idle = found.is_empty();
        for work in found {
            if busy.insert(work.staff) {
                let driver = driver.clone();
                tasks.spawn(async move {
                    let staff = work.staff;
                    driver.run(work).await;
                    staff
                });
            }
        }
        tokio::select! {
            Some(done) = tasks.join_next(), if !tasks.is_empty() => match done {
                Ok(staff) => { busy.remove(&staff); }
                Err(_) => {
                    // The panicked task cannot name its character. Ask again
                    // for everything once the others have finished.
                    tracing::error!("Observation worker failed");
                    while tasks.join_next().await.is_some() {}
                    busy.clear();
                }
            },
            () = sleep(RETRY), if !busy.is_empty() => {}
            else => {}
        }
    }
}

fn text(notice: Notice) -> &'static str {
    match notice {
        Notice::Started => "Observation started. Stop it in Studio to return.",
        Notice::Restored(Outcome::Ended) => "Observation ended. You are back where you were.",
        Notice::Restored(Outcome::TargetMoved) => {
            "The player changed servers or left. You are back where you were."
        }
        Notice::Restored(_) => "The observation did not complete. You are back where you were.",
        Notice::Cancelled(_) => "The observation was not started. Nothing changed.",
        Notice::HomeLost => {
            "Observation ended. Your previous server no longer exists, so you stay here."
        }
    }
}

impl Driver {
    fn backend(&self, server: InstanceId) -> Option<Backend> {
        self.directory
            .snapshot()
            .backends()
            .iter()
            .find(|b| b.instance == Some(server))
            .cloned()
    }

    // None if the server is unknown, unreachable or does not take requests.
    async fn ask(&self, server: InstanceId, command: HostCommand) -> Option<HostReply> {
        let backend = self.backend(server)?;
        let target = backend.candidate().target();
        handoff::staff(backend.endpoint, self.secret.as_bytes(), &target, &command)
            .await
            .ok()
    }

    async fn report(&self, work: &Work, report: Signal) -> Result<Vec<Effect>, Failure> {
        self.remote
            .request(Request::ObserveReport {
                staff: work.staff,
                started: work.started,
                report,
            })
            .await
    }

    async fn transfer(&self, work: &Work, server: InstanceId) -> Result<(), SwitchError> {
        let backend = self.backend(server).ok_or(SwitchError::Unavailable)?;
        self.switches.observe(work.player.0, &backend.replica).await
    }

    fn tell(&self, player: PlayerRef, notice: Notice) {
        if let Some(chat) = &self.chat {
            chat.tell(player, text(notice));
        }
    }

    async fn run(&self, mut work: Work) {
        let mut steps: VecDeque<_> = std::mem::take(&mut work.effects).into();
        while let Some(step) = steps.pop_front() {
            match self.step(&work, step).await {
                Ok(next) => steps.extend(next),
                Err(pause) => return sleep(pause).await,
            }
        }
    }

    // The next steps, or how long to wait before asking the authority again.
    async fn step(&self, work: &Work, step: Effect) -> Result<Vec<Effect>, Duration> {
        let staff = work.player;
        let target = work.target;
        let report = match step {
            Effect::CaptureSnapshot { server } => {
                match self.ask(server, HostCommand::Snapshot { staff }).await {
                    Some(HostReply::Snapshot(Some(taken))) => Signal::Snapshot(taken),
                    // Still loading its world.
                    Some(_) => return Err(RETRY),
                    None => Signal::TransferFailed,
                }
            }
            // The completed transfer reaches the authority with the session.
            Effect::Transfer { server } => match self.transfer(work, server).await {
                Ok(()) => return Ok(Vec::new()),
                Err(SwitchError::Busy) => return Err(RETRY),
                Err(_) => Signal::TransferFailed,
            },
            Effect::Prepare { server } => {
                match self.ask(server, HostCommand::Ready { staff, target }).await {
                    Some(HostReply::Done(true)) => {
                        let ready = Signal::Ready {
                            server,
                            target: work.epoch,
                        };
                        // An unanswered report may have been accepted. Never
                        // leave an observation active that was not applied.
                        return match self.report(work, ready).await {
                            Ok(next) => Ok(next),
                            Err(_) => self.reject(work).await,
                        };
                    }
                    _ => return Err(RETRY),
                }
            }
            Effect::Apply { server } => {
                let command = HostCommand::Apply {
                    staff,
                    target,
                    mode: work.mode,
                };
                return match self.ask(server, command).await {
                    Some(HostReply::Done(true)) => Ok(Vec::new()),
                    // Skip the queued success notice as well.
                    _ => self.reject(work).await,
                };
            }
            Effect::Restore(snapshot) => {
                let home = snapshot.server;
                // A restarting server keeps its place in the directory. Give
                // it time before leaving the character where it is.
                let lost = self.backend(home).is_none_or(|b| {
                    let open = b.ready && b.online && !b.failed && !b.draining;
                    work.stranded && work.server != home && !open
                });
                if !lost && work.server != home {
                    // The next pass restores there, once the session arrived.
                    self.ask(work.server, HostCommand::Release { staff }).await;
                    return match self.transfer(work, home).await {
                        Ok(()) => Err(Duration::ZERO),
                        Err(_) => Err(HOME_RETRY),
                    };
                }
                let command = HostCommand::Restore {
                    staff,
                    snapshot,
                    place: !lost,
                };
                match self.ask(work.server, command).await {
                    Some(HostReply::Done(true)) if lost => Signal::HomeLost,
                    Some(HostReply::Done(true)) => Signal::Restored,
                    _ => return Err(RETRY),
                }
            }
            Effect::Notify(notice) => {
                self.tell(work.staff, notice);
                return Ok(Vec::new());
            }
        };
        self.report(work, report).await.map_err(|_| RETRY)
    }

    // End an observation the destination did not apply. Ends the current run
    // so that nothing queued behind it, such as a notice, is carried out.
    async fn reject(&self, work: &Work) -> Result<Vec<Effect>, Duration> {
        for _ in 0..5 {
            if self.report(work, Signal::Rejected).await.is_ok() {
                return Err(Duration::ZERO);
            }
            sleep(RETRY).await;
        }
        tracing::warn!("Could not report a rejected observation");
        Err(RETRY)
    }
}
