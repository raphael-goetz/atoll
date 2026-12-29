//! A reply lost before registration leaves only an expiring proposal. Once
//! registered, the proposed ID is the durable first epoch, so no second
//! transaction or volatile receipt is needed to recover an answer.

use std::time::{Duration, Instant};

use atoll_auth::players::LoginAttempt;

use super::{BTreeMap, Host, InstanceId, PlayerId, SessionEpoch, StatusCode, UNAVAILABLE};

const VALIDITY: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(super) struct Attempts {
    pending: BTreeMap<(InstanceId, PlayerId), (LoginAttempt, Instant)>,
    sweep: Option<Instant>,
}

impl Attempts {
    fn issue(&mut self, proxy: InstanceId, player: PlayerId) -> Result<SessionEpoch, StatusCode> {
        let now = Instant::now();
        if self.sweep.is_none_or(|next| next <= now) {
            self.pending.retain(|_, (_, until)| *until > now);
            self.sweep = Some(now + Duration::from_secs(1));
        }
        let key = (proxy, player);
        if self.pending.len() >= 65_536 && !self.pending.contains_key(&key) {
            return Err(UNAVAILABLE);
        }
        let attempt = LoginAttempt::issue();
        let id = attempt.id();
        self.pending.insert(key, (attempt, now + VALIDITY));
        Ok(id)
    }

    fn check(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        id: SessionEpoch,
    ) -> Result<(), StatusCode> {
        if !self
            .pending
            .get(&(proxy, player))
            .is_some_and(|(attempt, until)| attempt.id() == id && *until > Instant::now())
        {
            return Err(StatusCode::CONFLICT);
        }
        Ok(())
    }
}

impl Host {
    pub(super) fn begin_login(
        &self,
        proxy: InstanceId,
        player: PlayerId,
    ) -> Result<SessionEpoch, StatusCode> {
        let _sessions = self.sessions.lock().map_err(|_| UNAVAILABLE)?;
        self.attempts
            .lock()
            .map_err(|_| UNAVAILABLE)?
            .issue(proxy, player)
    }

    pub(super) fn check_login(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        id: SessionEpoch,
    ) -> Result<(), StatusCode> {
        self.attempts
            .lock()
            .map_err(|_| UNAVAILABLE)?
            .check(proxy, player, id)
    }

    // Called with the session lock held. An early cancellation and the
    // registration it races can never both consume the proposal.
    pub(super) fn take_login(
        &self,
        proxy: InstanceId,
        player: PlayerId,
        id: SessionEpoch,
    ) -> Result<LoginAttempt, StatusCode> {
        let mut attempts = self.attempts.lock().map_err(|_| UNAVAILABLE)?;
        attempts.check(proxy, player, id)?;
        attempts
            .pending
            .remove(&(proxy, player))
            .map(|(attempt, _)| attempt)
            .ok_or(StatusCode::CONFLICT)
    }
}
