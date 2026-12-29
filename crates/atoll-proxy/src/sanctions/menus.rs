//! Moves the players of this proxy who clicked a `transfer` entry in a menu.
//! The control plane reads the destination from the server's release and hands
//! each move out once. See `docs/architecture/hud-menu-runtime.md`.

use std::{sync::Arc, time::Duration};

use atoll_auth::players::menus::MenuMove;
use atoll_routing::seats::RequestId;
use atoll_types::social::{MoveOutcome, MoveRequest, MoveTarget};
use tokio::{task::JoinSet, time::sleep};

use super::{Remote, Request};
use crate::{MoveResolver, Proxy, ResolvedPlayers, SwitchHandle};

/// Pause before the control plane is asked again after an empty answer.
const PAUSE: Duration = Duration::from_millis(50);
/// Pause after a failed exchange.
const RETRY: Duration = Duration::from_secs(2);

pub(crate) async fn serve(proxy: &Proxy) {
    // Without the control plane nobody hands out moves.
    let Some(edge) = proxy.sanctions.as_ref() else {
        return std::future::pending().await;
    };
    let remote = edge.shared.remote.clone();
    let mut tasks = JoinSet::new();
    loop {
        let found = remote
            .request::<Vec<MenuMove>>(Request::Moves { wait: true })
            .await;
        while tasks.try_join_next().is_some() {}
        match found {
            Ok(moves) if moves.is_empty() => sleep(PAUSE).await,
            Ok(moves) => {
                for task in moves {
                    tasks.spawn(carry_out(remote.clone(), proxy.switches(), task));
                }
            }
            Err(_) => sleep(RETRY).await,
        }
    }
}

async fn carry_out(remote: Remote, switches: SwitchHandle, task: MenuMove) {
    let request = MoveRequest {
        player: task.reference,
        epoch: task.epoch,
        target: MoveTarget::Group(task.group),
    };
    // The control plane checked the identity and the session. The switch
    // compares the epoch with the live connection again before it dials.
    let player = task.player.0;
    let resolve: Arc<MoveResolver> = Arc::new(move |asked| {
        (asked == request).then_some(ResolvedPlayers {
            player,
            leader: None,
        })
    });
    let outcome = switches
        .request_transfer(RequestId::generate(), request, resolve, task.transfer)
        .await;
    if !matches!(outcome, MoveOutcome::Arrived | MoveOutcome::Queued) {
        tracing::info!(group = %task.group, ?outcome, "menu transfer refused");
    }
    // Without this report the click ends as failed after a while. The move
    // itself is not repeated.
    for _ in 0..3 {
        let done = Request::Moved {
            done: task.clone(),
            outcome,
        };
        if remote.request::<()>(done).await.is_ok() {
            return;
        }
        sleep(PAUSE * 4).await;
    }
}
