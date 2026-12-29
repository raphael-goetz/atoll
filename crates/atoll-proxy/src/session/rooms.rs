//! A menu moves its player to the same limbo as a login. The room gets
//! the new session epoch only after the client has entered that world.

use atoll_control::queues::Entrance;
use atoll_routing::{Purpose, seats::SeatError};
use atoll_wire::limbo;
use tokio::time::{Instant, sleep};

use super::{AUTHORITY_PATIENCE, Play, Session};
use crate::{
    ProxyError, SwitchError,
    control::{Registration, Request},
    placement::PAUSE,
    waiting::{QueueEnd, Waiting},
};

impl Session<'_> {
    pub(super) async fn join_room(
        &mut self,
        request: Request,
        started: Instant,
    ) -> Result<(), ProxyError> {
        let proxy = self.play.proxy;
        if let Err(failure) = request.check(&proxy.switches, None) {
            Self::report(Some(request), Err(failure));
            return Ok(());
        }
        let mut route = proxy.route_request(self.profile.id, &self.host, Purpose::QuickJoin);
        let action = request.apply(&mut route);
        let prepare =
            proxy.waiting_room(&self.profile, self.registration.identity.as_ref(), action);
        let target = match self.play.relay(prepare).await {
            Ok(Ok(target)) => target,
            Ok(Err(error)) => return self.reject_move(Some(request), error).await,
            Err(error) => {
                Self::report(Some(request), Err(SwitchError::Unavailable));
                return match error {
                    ProxyError::Backend => self.recover(false).await,
                    other => Err(other),
                };
            }
        };
        // The live backend and the original epoch must still own the click.
        if let Err(failure) = request.check(&proxy.switches, None) {
            Self::report(Some(request), Err(failure));
            return Ok(());
        }
        self.registration.moving();
        self.cut_over(target, Some(request), started).await
    }
}

impl Play<'_> {
    pub(super) async fn leave_game(&mut self, reason: QueueEnd) -> Result<QueueEnd, ProxyError> {
        let reason = if self.waiting.as_ref().is_some_and(Waiting::cancelled) {
            QueueEnd::Cancelled
        } else {
            reason
        };
        // A lost reply can mean the withdrawal already succeeded. Repeating
        // it with this attachment cannot remove a new ticket.
        let deadline = Instant::now() + AUTHORITY_PATIENCE;
        loop {
            let waiting = self.waiting.as_mut().ok_or(ProxyError::Denied)?;
            match waiting.leave_game(reason).await {
                Ok(()) => break,
                Err(SeatError::Unavailable) if Instant::now() < deadline => {
                    self.apart(sleep(PAUSE)).await?;
                }
                Err(SeatError::Unavailable) => return Err(ProxyError::Backend),
                Err(_) => return Err(ProxyError::Denied),
            }
        }
        Ok(reason)
    }

    pub(super) async fn return_to_lobby(
        &mut self,
        registration: &Registration,
        reason: QueueEnd,
    ) -> Result<(), ProxyError> {
        let reason = self.leave_game(reason).await?;
        // A replacement may be the only lobby by now. Keep the client's
        // connection alive while normal admission waits for a free seat.
        self.enqueue(registration.member()?, Entrance::Address(String::new()))
            .await?;
        let line = limbo::status(reason.message(self.german()))?;
        self.client.link.send(line).await
    }
}
