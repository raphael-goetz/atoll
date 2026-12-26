//! A bounded connection-local view of client reports. No account IDs, IPs,
//! URLs or gameplay data are retained. The proxy writer must never wait.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use atoll_types::{NetworkId, ReleaseId, Timestamp};
use schemars::JsonSchema;
use serde::Serialize;
use uuid::Uuid;

use crate::offer::{Action, Offer, Phase, Response};

const LIMIT: usize = 512;

/// One confirmed push, updated only by replies to that offer.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Application {
    /// Random connection identifier, replaced at reconnect.
    pub session: Uuid,
    /// Layer push ID, equal for the same content on every first push of a
    /// connection. Together with `session` it names one push.
    pub push: Uuid,
    /// Java protocol phase at push time.
    pub phase: String,
    /// Last effective client response or local expiry.
    pub outcome: String,
    /// Time of the last transition.
    pub updated: Timestamp,
}

/// Process-local observation window for one network's proxy.
#[derive(Clone)]
pub struct PackObservations {
    network: NetworkId,
    recent: Arc<Mutex<VecDeque<(ReleaseId, Application)>>>,
}

impl PackObservations {
    /// Bind the reader and writer to one trusted network at startup.
    pub fn new(network: NetworkId) -> Self {
        Self {
            network,
            recent: Arc::default(),
        }
    }

    /// Register only successfully delivered pushes. A pop cancels outstanding
    /// replies, including those from a previous stack on this connection.
    pub fn action(&self, offer: Offer, action: Action) {
        let Ok(mut rows) = self.recent.try_lock() else {
            return;
        };
        match action {
            Action::Push(push) => {
                if rows.len() == LIMIT {
                    rows.pop_back();
                }
                rows.push_front((
                    offer.release,
                    Application {
                        session: offer.session,
                        push,
                        phase: match offer.phase {
                            Phase::Play => "Play",
                            Phase::Configuration => "Configuration",
                        }
                        .into(),
                        outcome: "Offered".into(),
                        updated: Timestamp::now(),
                    },
                ));
            }
            Action::Pop(push) => {
                if let Some((_, row)) = rows
                    .iter_mut()
                    .find(|(_, row)| row.session == offer.session && row.push == push)
                    && pending(&row.outcome)
                {
                    row.outcome = "Withdrawn".into();
                    row.updated = Timestamp::now();
                }
            }
            _ => {}
        }
    }

    /// Ignore stale, unsolicited, duplicate and reordered progress messages.
    pub fn response(&self, offer: Offer, push: Uuid, response: Response) {
        let Ok(mut rows) = self.recent.try_lock() else {
            return;
        };
        let Some((_, row)) = rows.iter_mut().find(|(release, row)| {
            *release == offer.release && row.session == offer.session && row.push == push
        }) else {
            return;
        };
        if !pending(&row.outcome) {
            return;
        }
        let outcome = match response {
            Response::Accepted if row.outcome != "Offered" => return,
            Response::Accepted => "Accepted",
            Response::Downloaded => "Downloaded",
            Response::Loaded => "Loaded",
            Response::Declined => "Declined",
            Response::InvalidUrl => "Invalid URL",
            Response::FailedDownload => "Download failed",
            Response::FailedReload => "Application failed",
            Response::Discarded => "Discarded",
            Response::Unknown(_) => "Unknown response",
            Response::Timeout => "Timed out",
        };
        if row.outcome != outcome {
            row.outcome = outcome.into();
            row.updated = Timestamp::now();
        }
    }

    /// None means this network has no attached observer.
    pub fn for_release(&self, network: NetworkId, release: ReleaseId) -> Option<Vec<Application>> {
        if self.network != network {
            return None;
        }
        let rows = self.recent.lock().ok()?;
        Some(
            rows.iter()
                .filter(|(id, _)| *id == release)
                .map(|(_, row)| row.clone())
                .collect(),
        )
    }
}

fn pending(outcome: &str) -> bool {
    matches!(outcome, "Offered" | "Accepted" | "Downloaded")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn replies_match_the_network_release_connection_and_push() {
        let n = NetworkId::generate();
        let log = PackObservations::new(n);
        let release = ReleaseId::generate();
        let mut offer = Offer {
            release,
            session: Uuid::new_v4(),
            phase: Phase::Configuration,
            deadline: Duration::from_secs(5),
        };
        let a = Uuid::new_v4();
        log.action(offer, Action::Push(a));
        log.response(offer, a, Response::Downloaded);
        log.response(offer, a, Response::Accepted);
        log.response(
            Offer {
                release: ReleaseId::generate(),
                ..offer
            },
            a,
            Response::Declined,
        );
        assert_eq!(
            log.for_release(n, release).unwrap()[0].outcome,
            "Downloaded"
        );
        log.response(offer, a, Response::Loaded);
        log.response(offer, a, Response::Declined);
        offer.session = Uuid::new_v4();
        let b = Uuid::new_v4();
        log.action(offer, Action::Push(b));
        log.response(offer, a, Response::Loaded);
        log.response(offer, b, Response::Declined);
        let rows = log.for_release(n, release).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].outcome, "Declined");
        assert_eq!(rows[1].outcome, "Loaded");
        assert_ne!(rows[0].session, rows[1].session);
        assert!(log.for_release(NetworkId::generate(), release).is_none());
        assert!(
            log.for_release(n, ReleaseId::generate())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn retired_pushes_cannot_be_revived_and_the_window_is_bounded() {
        let n = NetworkId::generate();
        let log = PackObservations::new(n);
        let release = ReleaseId::generate();
        let offer = Offer {
            release,
            session: Uuid::new_v4(),
            phase: Phase::Play,
            deadline: Duration::from_secs(5),
        };
        let id = Uuid::new_v4();
        log.action(offer, Action::Push(id));
        log.action(offer, Action::Pop(id));
        log.response(offer, id, Response::Loaded);
        assert_eq!(log.for_release(n, release).unwrap()[0].outcome, "Withdrawn");
        for _ in 0..LIMIT {
            log.action(offer, Action::Push(Uuid::new_v4()));
        }
        let rows = log.for_release(n, release).unwrap();
        assert_eq!(rows.len(), LIMIT);
        assert!(rows.iter().all(|row| row.push != id));
    }
}
