//! Serialize durable cache updates with local checks. The HTTP wait never
//! holds the cache lock and neither redb commits nor delivery claims run on
//! the socket executor.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use atoll_moderation::{
    edge::{EdgeCache, Status},
    feed::{Page, Snapshot},
};
use atoll_ops::access::Door;
use atoll_store::Store;
use atoll_types::{
    ErrorCode, InstanceId, NetworkId, PlayerId, Timestamp,
    moderation::SanctionId,
    players::{PlayerRef, SessionEpoch},
};
use tokio::{
    sync::{Mutex, watch},
    task::{JoinSet, spawn_blocking},
    time::{self, MissedTickBehavior},
};
use uuid::Uuid;

use super::{
    EdgeStatus, Failure, Progress, Remote, Request,
    authority::Delivery,
    door::{self, Doorway},
};
use crate::{
    ProxyError,
    metrics::{Enforcement, Metrics},
};

pub(super) struct Local {
    repairing: bool,
    pub cache: EdgeCache,
    pub decisions: BTreeMap<SanctionId, Timestamp>,
    /// The last door this proxy heard of, also before a restart.
    pub door: Option<Door>,
    pub home: BTreeSet<SessionEpoch>,
    network: NetworkId,
    store: Store,
    // Index only the timestamps needed for latency observations. A privacy
    // snapshot discards the entire old index along with the old projections.
    by_subject: BTreeMap<PlayerRef, Vec<SanctionId>>,
    verified: Option<Timestamp>,
    head: Option<u64>,
    // Drop after the database, including when a final blocking commit
    // outlives cancellation of the listener.
    updates: watch::Sender<Progress>,
}

pub(super) struct Shared {
    pub local: Arc<Mutex<Local>>,
    pub remote: Remote,
    pub network: NetworkId,
    pub key: [u8; 32],
    pub channels: BTreeMap<String, String>,
    metrics: Enforcement,
    pub events: watch::Sender<()>,
    // Recent, verified UUID bindings are only for explaining an offline
    // refusal. They can never mint a session or authorize a new placement.
    pub known: Mutex<HashMap<Uuid, (PlayerRef, InstanceId, String)>>,
    freshness: Duration,
    progress: watch::Receiver<Progress>,
}

impl Shared {
    /// A successful ownership check also fences the pending admission at the
    /// observed head. Do not write an empty page or advance freshness locally.
    pub(super) async fn checkpoint(
        &self,
        player: PlayerId,
        epoch: SessionEpoch,
    ) -> Result<(), Failure> {
        let mut updates = self.progress.clone();
        let after = updates.borrow().cursor;
        let head: u64 = self
            .remote
            .request(Request::Checkpoint {
                player,
                epoch,
                after,
            })
            .await?;
        if head < after {
            return Err(Failure::Gap);
        }
        if head > after {
            let mut local = self.local.lock().await;
            local.head = Some(head.max(local.head.unwrap_or_default()));
            drop(local);
            self.report().await;
        }
        time::timeout(
            self.freshness.min(Duration::from_secs(2)),
            updates.wait_for(|p| p.cursor >= head),
        )
        .await
        .map_err(|_| Failure::Unavailable)?
        .map_err(|_| Failure::Unavailable)?;
        Ok(())
    }

    pub(super) async fn open(
        path: PathBuf,
        network: NetworkId,
        freshness: Duration,
        key: [u8; 32],
        channels: BTreeMap<String, String>,
        remote: Remote,
        metrics: &Metrics,
    ) -> Result<Arc<Self>, ProxyError> {
        let (cache, store, door) = spawn_blocking(move || {
            let store = Store::open(path.join("sanctions")).map_err(|_| ProxyError::Cache)?;
            let door = door::load(&store, network).map_err(|_| ProxyError::Cache)?;
            EdgeCache::open(store.clone(), network, freshness)
                .map(|cache| (cache, store, door))
                .map_err(|_| ProxyError::Cache)
        })
        .await
        .map_err(|_| ProxyError::Cache)??;
        let (updates, progress) = watch::channel(Progress {
            cursor: cache.cursor(),
            status: cache.status(Timestamp::now()),
            verified: None,
        });
        Ok(Arc::new(Self {
            local: Arc::new(Mutex::new(Local {
                cache,
                repairing: false,
                decisions: BTreeMap::new(),
                door,
                home: BTreeSet::new(),
                network,
                store,
                by_subject: BTreeMap::new(),
                verified: None,
                head: None,
                updates,
            })),
            remote,
            network,
            key,
            channels,
            freshness,
            metrics: metrics.sanctions.clone(),
            progress,
            events: watch::channel(()).0,
            known: Mutex::default(),
        }))
    }

    pub(super) async fn start(self: &Arc<Self>, workers: &mut JoinSet<()>) -> EdgeStatus {
        let initial = self.refresh(0).await;
        if initial.is_err() {
            self.disconnected().await;
        }
        let edge = self.clone();
        workers.spawn(async move {
            let wait = (edge.freshness / 3).min(Duration::from_secs(1)).as_millis() as u64;
            loop {
                let ms = if edge.progress.borrow().status == Status::Synchronized {
                    wait
                } else {
                    0
                };
                if edge.refresh(ms).await.is_err() {
                    edge.disconnected().await;
                    time::sleep(Duration::from_millis(100)).await;
                }
            }
        });
        let edge = self.clone();
        workers.spawn(async move {
            // Inclusive starts, exclusive expiry and clock changes must also
            // take effect on a silent, disconnected session.
            let mut tick = time::interval(Duration::from_millis(250));
            tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                edge.report().await;
                edge.events.send_replace(());
            }
        });
        EdgeStatus {
            updates: self.progress.clone(),
            freshness: self.freshness,
        }
    }

    async fn disconnected(&self) {
        self.local.lock().await.cache.disconnect();
        self.report().await;
    }

    async fn report(&self) {
        let local = self.local.lock().await;
        let now = Timestamp::now();
        let cursor = local.cache.cursor();
        let status = if local.catching_up() {
            Status::CatchingUp
        } else {
            local.cache.status(now)
        };
        self.metrics.lag.set(
            local
                .head
                .map_or(f64::NAN, |head| head.saturating_sub(cursor) as f64),
        );
        self.metrics.age.set(
            local
                .verified
                .and_then(|at| now.duration_since(at))
                .map_or(f64::NAN, |age| age.as_secs_f64()),
        );
        self.metrics
            .synchronized
            .set(f64::from(status == Status::Synchronized));
        let previous = local.updates.send_replace(Progress {
            cursor,
            status,
            verified: local.verified,
        });
        if previous.status != status {
            tracing::info!(?status, cursor, "Sanctions synchronization changed");
        }
    }

    async fn refresh(&self, wait_ms: u64) -> Result<(), Failure> {
        let (after, repairing) = {
            let local = self.local.lock().await;
            (local.cache.cursor(), local.repairing)
        };
        let read = if repairing {
            Err(Failure::Gap)
        } else {
            self.remote
                .request::<Delivery<Page>>(Request::Read { after, wait_ms })
                .await
        };
        let result = match read {
            Ok(page) => self.commit(Update::Page(page)).await,
            Err(error) => Err(error),
        };
        if result == Err(Failure::Gap) {
            // Never advertise synchronization between observing a reset and
            // installing its replacement. Resume from the committed cut.
            self.local.lock().await.repairing = true;
            self.disconnected().await;
            let snapshot = self.remote.request(Request::Snapshot).await?;
            self.commit(Update::Snapshot(snapshot)).await?;
            // A reset can retire entire subjects, including their UUID binding.
            self.known.lock().await.clear();
        } else {
            result?;
        }
        self.report().await;
        Ok(())
    }

    async fn commit(&self, mut update: Update) -> Result<(), Failure> {
        let local = self.local.clone();
        let changed = spawn_blocking(move || {
            let mut local = local.blocking_lock();
            let door = match &mut update {
                Update::Page(delivery) => delivery.door.take(),
                Update::Snapshot(delivery) => delivery.door.take(),
            };
            let moved = local.set_door(door)?;
            Ok::<_, Failure>(local.install(update)? || moved)
        })
        .await
        .map_err(|_| Failure::Unavailable)??;
        if changed {
            self.events.send_replace(());
        }
        Ok(())
    }
}

enum Update {
    Page(Delivery<Page>),
    Snapshot(Delivery<Snapshot>),
}

impl Local {
    pub(super) fn catching_up(&self) -> bool {
        self.repairing || self.head.is_some_and(|head| head > self.cache.cursor())
    }

    fn set_door(&mut self, seen: Option<Doorway>) -> Result<bool, Failure> {
        let Some(Doorway { door, home }) = seen else {
            return Ok(false);
        };
        let moved = self.door.as_ref() != Some(&door);
        if moved {
            door::save(&self.store, self.network, &door).map_err(|_| Failure::Unavailable)?;
            self.door = Some(door);
        }
        let sent = self.home != home;
        self.home = home;
        Ok(moved || sent)
    }

    fn install(&mut self, update: Update) -> Result<bool, Failure> {
        let before = self.cache.cursor();
        let mut index = BTreeMap::new();
        let (head, as_of, decisions, replacement, result) = match update {
            Update::Page(Delivery {
                view, decisions, ..
            }) => {
                if view.head < before {
                    return Err(Failure::Gap);
                }
                for change in &view.changes {
                    index.insert(
                        change.subject,
                        change
                            .projection
                            .restrictions
                            .iter()
                            .filter_map(|r| decisions.contains_key(&r.id).then_some(r.id))
                            .collect::<Vec<_>>(),
                    );
                }
                (
                    view.head,
                    view.as_of,
                    decisions,
                    false,
                    self.cache.apply(view),
                )
            }
            Update::Snapshot(Delivery {
                view, decisions, ..
            }) => {
                for (subject, projection) in &view.policies {
                    index.insert(
                        *subject,
                        projection
                            .restrictions
                            .iter()
                            .filter_map(|r| decisions.contains_key(&r.id).then_some(r.id))
                            .collect(),
                    );
                }
                (
                    view.head,
                    view.as_of,
                    decisions,
                    true,
                    self.cache.install(view),
                )
            }
        };
        self.head = Some(head.max(self.head.unwrap_or_default()));
        result.map_err(|error| {
            if error.code == ErrorCode::Conflict {
                Failure::Gap
            } else {
                Failure::Unavailable
            }
        })?;
        if self.cache.cursor() == head {
            self.verified = self.verified.max(Some(as_of));
        }
        if replacement {
            self.repairing = false;
            self.by_subject.clear();
            self.decisions.clear();
        }
        for (subject, ids) in index {
            for id in self.by_subject.remove(&subject).unwrap_or_default() {
                self.decisions.remove(&id);
            }
            if !ids.is_empty() {
                for id in &ids {
                    self.decisions.insert(*id, decisions[id]);
                }
                self.by_subject.insert(subject, ids);
            }
        }
        Ok(replacement || self.cache.cursor() != before)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::Ipv4Addr,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use atoll_types::{
        GroupId, OperationId,
        moderation::{Check, CheckContext},
    };
    use axum::{Json, Router, http::StatusCode, routing::post};
    use tokio::net::TcpListener;

    use super::*;
    use crate::sanctions::gate::verify;

    #[tokio::test]
    async fn the_last_door_survives_a_restart_without_the_control_plane()
    -> Result<(), Box<dyn std::error::Error>> {
        let network = NetworkId::generate();
        let dir = tempfile::tempdir()?;
        let open = async || {
            // Nobody listens there.
            let remote = Remote::new("http://127.0.0.1:9", "unused".into(), network)?;
            Shared::open(
                dir.path().into(),
                network,
                Duration::from_secs(10),
                rand::random(),
                BTreeMap::new(),
                remote,
                &Metrics::new()?,
            )
            .await
            .map_err(Box::<dyn std::error::Error>::from)
        };
        let closed = Door {
            access: atoll_types::access::Access::Team,
            ..Door::default()
        };
        let edge = open().await?;
        assert_eq!(edge.local.lock().await.door, None);
        let update = Update::Page(Delivery {
            view: Page {
                network,
                head: 0,
                changes: vec![],
                as_of: Timestamp::now(),
            },
            decisions: BTreeMap::new(),
            door: Some(Doorway {
                door: closed.clone(),
                home: [SessionEpoch::generate()].into(),
            }),
        });
        assert!(edge.commit(update).await.is_ok());
        assert_eq!(edge.local.lock().await.home.len(), 1);
        drop(edge);
        let local = open().await?;
        let local = local.local.lock().await;
        assert_eq!(local.door, Some(closed));
        assert!(local.home.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_compaction_repair_fences_even_a_fresh_cache_and_retries_the_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let network = NetworkId::generate();
        let calls = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let url = format!("http://{}", listener.local_addr()?);
        let remote = Remote::new(&url, OperationId::generate().to_string(), network)?;
        let router = Router::new().route(
            "/sanctions",
            post(move |Json(request): Json<Request>| {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    match (call, request) {
                        (0, Request::Read { after: 0, .. }) => Err(StatusCode::CONFLICT),
                        (1, Request::Snapshot) => Err(StatusCode::SERVICE_UNAVAILABLE),
                        (2, Request::Snapshot) => Ok(Json(Delivery {
                            view: Snapshot {
                                network,
                                head: 1,
                                retired: 1,
                                as_of: Timestamp::now(),
                                policies: BTreeMap::new(),
                            },
                            decisions: BTreeMap::new(),
                            door: None,
                        })),
                        _ => Err(StatusCode::BAD_REQUEST),
                    }
                }
            }),
        );
        let service = tokio::spawn(async move { axum::serve(listener, router).await });
        let dir = tempfile::tempdir()?;
        let edge = Shared::open(
            dir.path().into(),
            network,
            Duration::from_secs(10),
            rand::random(),
            BTreeMap::new(),
            remote,
            &Metrics::new()?,
        )
        .await?;
        let mut login = CheckContext::new(PlayerRef::generate(), Check::Login);
        login.group = Some(GroupId::generate());
        login.server = Some(InstanceId::generate());
        assert!(
            edge.commit(Update::Page(Delivery {
                view: Page {
                    network,
                    head: 0,
                    changes: vec![],
                    as_of: Timestamp::now(),
                },
                decisions: BTreeMap::new(),
                door: None,
            }))
            .await
            .is_ok()
        );
        verify(&edge, &login).await?;
        assert!(edge.refresh(0).await.is_err());
        assert_eq!(edge.progress.borrow().status, Status::CatchingUp);
        assert!(verify(&edge, &login).await.is_err());
        assert!(edge.refresh(0).await.is_ok());
        assert_eq!(edge.progress.borrow().cursor, 1);
        assert_eq!(edge.progress.borrow().status, Status::Synchronized);
        verify(&edge, &login).await?;
        service.abort();
        Ok(())
    }
}
