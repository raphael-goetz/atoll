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
use atoll_moderation::observe::{
    Effect, HostCommand, HostReply, Notice, Outcome, Signal, Snapshot,
};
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
            "Observation ended. Your previous place is not available. You stay on this server, at your own place here or at the spawn."
        }
    }
}

/// What a restore needs from the network.
trait Way {
    fn known(&self, server: InstanceId) -> bool;
    async fn ask(&self, server: InstanceId, command: HostCommand) -> Option<HostReply>;
    async fn transfer(&self, work: &Work, server: InstanceId) -> Result<(), SwitchError>;
}

// Move the staff character to the target's server, which hides it from the
// first moment. Without that promise it does not go.
async fn depart(way: &impl Way, work: &Work, server: InstanceId) -> Result<(), SwitchError> {
    let staff = work.player;
    let expect = |expected| HostCommand::Expect { staff, expected };
    if way.ask(server, expect(true)).await != Some(HostReply::Done(true)) {
        return Err(SwitchError::Unavailable);
    }
    let moved = way.transfer(work, server).await;
    if moved.is_err() {
        // A later login of its own must not start as an observer.
        way.ask(server, expect(false)).await;
    }
    moved
}

async fn put(way: &impl Way, work: &Work, snapshot: &Snapshot, place: bool) -> bool {
    let command = HostCommand::Restore {
        staff: work.player,
        snapshot: snapshot.clone(),
        place,
    };
    matches!(
        way.ask(work.server, command).await,
        Some(HostReply::Done(true))
    )
}

// Ends at home, or after the time limit as a normal player on the current
// server, at its own place there or at the spawn. Two cases are asked again
// without a limit, and neither can last: `Busy` or `Offline`, because the
// session works off its queued move and a closed connection has no more work,
// and a server that cannot reset the character yet, because it is loading,
// moving to another world or on the death screen until it respawns or leaves.
async fn restore(way: &impl Way, work: &Work, snapshot: Snapshot) -> Result<Signal, Duration> {
    let home = snapshot.server;
    let away = work.server != home;
    if away && way.known(home) {
        let release = HostCommand::Release { staff: work.player };
        way.ask(work.server, release).await;
        match way.transfer(work, home).await {
            // The next pass restores there, once the session arrived.
            Ok(()) => return Err(Duration::ZERO),
            // Says nothing about the server at home: another move is queued,
            // or the connection just closed. Never a reason to give up.
            Err(SwitchError::Busy | SwitchError::Offline) => return Err(RETRY),
            // Full, restarting or draining. Give it time.
            Err(_) if !work.stranded => return Err(HOME_RETRY),
            Err(_) => {}
        }
    }
    if !away && put(way, work, &snapshot, true).await {
        return Ok(Signal::Restored);
    }
    if !away && !work.stranded {
        return Err(RETRY);
    }
    if !put(way, work, &snapshot, false).await {
        return Err(RETRY);
    }
    // The character may only just have finished loading.
    if !away && put(way, work, &snapshot, true).await {
        return Ok(Signal::Restored);
    }
    Ok(Signal::HomeLost)
}

impl Way for Driver {
    fn known(&self, server: InstanceId) -> bool {
        self.backend(server).is_some()
    }

    // None if the server is unknown, unreachable or does not take requests.
    async fn ask(&self, server: InstanceId, command: HostCommand) -> Option<HostReply> {
        let backend = self.backend(server)?;
        let target = backend.candidate().target();
        handoff::staff(backend.endpoint, self.secret.as_bytes(), &target, &command)
            .await
            .ok()
    }

    async fn transfer(&self, work: &Work, server: InstanceId) -> Result<(), SwitchError> {
        let backend = self.backend(server).ok_or(SwitchError::Unavailable)?;
        self.switches.observe(work.player.0, &backend.replica).await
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

    async fn report(&self, work: &Work, report: Signal) -> Result<Vec<Effect>, Failure> {
        self.remote
            .request(Request::ObserveReport {
                staff: work.staff,
                started: work.started,
                report,
            })
            .await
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
            Effect::Transfer { server } => match depart(self, work, server).await {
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
            Effect::Restore(snapshot) => restore(self, work, snapshot).await?,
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use atoll_moderation::observe::{GameMode, Mode};
    use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};

    use super::*;

    /// A network with one server the character is on and one it came from.
    struct Fake {
        known: bool,
        transfer: Result<(), SwitchError>,
        /// Whether the current server can put the character at its place.
        place: bool,
        asked: Mutex<Vec<HostCommand>>,
    }

    impl Way for Fake {
        fn known(&self, _: InstanceId) -> bool {
            self.known
        }

        async fn ask(&self, _: InstanceId, command: HostCommand) -> Option<HostReply> {
            self.asked.lock().unwrap().push(command.clone());
            Some(HostReply::Done(match command {
                HostCommand::Restore { place: true, .. } => self.place,
                _ => true,
            }))
        }

        async fn transfer(&self, _: &Work, _: InstanceId) -> Result<(), SwitchError> {
            self.transfer
        }
    }

    fn player() -> PlayerId {
        "00000000-0000-4000-8000-0000000000a1".parse().unwrap()
    }

    fn work(server: InstanceId, stranded: bool) -> Work {
        Work {
            staff: PlayerRef::generate(),
            player: player(),
            server,
            target: player(),
            epoch: SessionEpoch::generate(),
            mode: Mode::Spectate,
            started: Timestamp::now(),
            stranded,
            effects: Vec::new(),
        }
    }

    fn snapshot(server: InstanceId) -> Snapshot {
        Snapshot {
            server,
            world: "minecraft:overworld".into(),
            position: [0.0; 3],
            rotation: [0.0; 2],
            game_mode: GameMode::Survival,
            own_camera: true,
            visible: true,
        }
    }

    #[tokio::test]
    async fn a_full_home_server_is_given_up_after_the_limit_and_the_character_is_reset() {
        let (here, home) = (InstanceId::generate(), InstanceId::generate());
        for reason in [SwitchError::Full, SwitchError::Unavailable] {
            let network = Fake {
                known: true,
                transfer: Err(reason),
                place: false,
                asked: Mutex::default(),
            };
            let found = restore(&network, &work(here, false), snapshot(home)).await;
            assert_eq!(found, Err(HOME_RETRY));
            let found = restore(&network, &work(here, true), snapshot(home)).await;
            assert_eq!(found, Ok(Signal::HomeLost));
            assert!(matches!(
                network.asked.lock().unwrap().last(),
                Some(HostCommand::Restore { place: false, .. })
            ));
        }
        // A queued move or a closing connection is no refusal by the server.
        for reason in [SwitchError::Busy, SwitchError::Offline] {
            let network = Fake {
                known: true,
                transfer: Err(reason),
                place: false,
                asked: Mutex::default(),
            };
            let found = restore(&network, &work(here, true), snapshot(home)).await;
            assert_eq!(found, Err(RETRY));
            assert!(matches!(
                network.asked.lock().unwrap()[..],
                [HostCommand::Release { .. }]
            ));
        }
        // A long absence does not matter when the server takes the character.
        let network = Fake {
            known: true,
            transfer: Ok(()),
            place: false,
            asked: Mutex::default(),
        };
        let found = restore(&network, &work(here, true), snapshot(home)).await;
        assert_eq!(found, Err(Duration::ZERO));
    }

    #[tokio::test]
    async fn the_target_server_is_told_before_the_character_moves() {
        let (here, there) = (InstanceId::generate(), InstanceId::generate());
        let staff = player();
        let expect = |expected| HostCommand::Expect { staff, expected };
        let mut network = Fake {
            known: true,
            transfer: Ok(()),
            place: true,
            asked: Mutex::default(),
        };
        let moved = depart(&network, &work(here, false), there).await;
        assert_eq!(moved, Ok(()));
        assert_eq!(*network.asked.lock().unwrap(), [expect(true)]);

        network.asked = Mutex::default();
        network.transfer = Err(SwitchError::Full);
        let moved = depart(&network, &work(here, false), there).await;
        assert_eq!(moved, Err(SwitchError::Full));
        assert_eq!(
            *network.asked.lock().unwrap(),
            [expect(true), expect(false)]
        );
    }

    #[tokio::test]
    async fn a_place_that_never_comes_back_on_the_same_server_ends_as_well() {
        let here = InstanceId::generate();
        let mut network = Fake {
            known: true,
            transfer: Ok(()),
            place: false,
            asked: Mutex::default(),
        };
        let found = restore(&network, &work(here, false), snapshot(here)).await;
        assert_eq!(found, Err(RETRY));
        let found = restore(&network, &work(here, true), snapshot(here)).await;
        assert_eq!(found, Ok(Signal::HomeLost));
        network.place = true;
        let found = restore(&network, &work(here, true), snapshot(here)).await;
        assert_eq!(found, Ok(Signal::Restored));
    }
}
