//! The trusted proxy changes ownership. Presence reports can refresh a
//! confirmed location, but can never move a player or revive an old epoch.

use atoll_ops::Context;
use atoll_store::{ReadTransaction, Storage, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, Timestamp,
    players::{Destination, Profile, Session, SessionEpoch, SessionTarget},
};

use super::{LIVE, PENDING, SESSIONS, Subject, operations::network, record, resolve, upsert};
use crate::{Authenticator, conflict, invalid};

/// Proof held by the proxy after an authenticated login or transfer.
/// A staff-visible session epoch is insufficient to construct this handle.
#[derive(Clone)]
pub struct PlayerSession {
    subject: Subject,
    session: Session,
}

impl PlayerSession {
    /// Player and network authenticated by the proxy.
    pub fn subject(&self) -> Subject {
        self.subject
    }

    /// Route and epoch confirmed when this handle was issued.
    pub fn session(&self) -> &Session {
        &self.session
    }
}

/// The part of the current route observed by a trusted presence reporter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresenceComponent {
    /// Connection to the proxy.
    Proxy,
    /// Connection to the backend instance.
    Backend,
    /// Presence in the world.
    World,
}

fn stale() -> ApiError {
    conflict("Player session or destination changed")
}

fn closed(tx: &impl ReadTransaction, subject: Subject) -> Result<Vec<Session>, ApiError> {
    Ok(tx
        .get(SESSIONS, &subject)?
        .map(|row| row.value)
        .unwrap_or_default())
}

pub(super) fn history(
    tx: &impl ReadTransaction,
    subject: Subject,
) -> Result<Vec<Session>, ApiError> {
    let mut sessions = closed(tx, subject)?;
    if let Some(live) = tx.get(LIVE, &subject)? {
        sessions.push(live.value);
    }
    Ok(sessions)
}

pub(super) fn current(
    tx: &impl ReadTransaction,
    subject: Subject,
    epoch: SessionEpoch,
) -> Result<Session, ApiError> {
    tx.get(LIVE, &subject)?
        .map(|row| row.value)
        .filter(|session| session.epoch == epoch)
        .ok_or_else(stale)
}

/// Stage an authorized staff action only if its exact session and route are
/// still live. Call inside the operation's apply transaction and propagate
/// failures. Queue any remote work in that transaction with the same epoch
/// and destination, and check them again at delivery.
pub fn with_current_session<T>(
    tx: &mut WriteTx,
    ctx: &Context,
    target: &SessionTarget,
    stage: impl FnOnce(&mut WriteTx) -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let subject = resolve(tx, network(ctx)?, target.reference)?;
    if current(tx, subject, target.epoch)?.destination != target.destination {
        return Err(stale());
    }
    stage(tx)
}

// Keep heartbeat and action checks independent of the amount of retained
// history. Only closing an epoch touches the archive.
fn archive(
    tx: &mut WriteTx,
    subject: Subject,
    mut session: Session,
    now: Timestamp,
) -> Result<(), ApiError> {
    session.ended_at = Some(now);
    let mut sessions = closed(tx, subject)?;
    sessions.push(session);
    tx.put(SESSIONS, &subject, &sessions, None)?;
    tx.delete(PENDING, &subject, None)?;
    Ok(())
}

fn start(
    tx: &mut WriteTx,
    subject: Subject,
    previous: Option<Session>,
    destination: Destination,
    now: Timestamp,
) -> Result<PlayerSession, ApiError> {
    let world = &destination.world;
    if world.trim().is_empty() || world.len() > 256 || world.contains(char::is_control) {
        return Err(invalid("Invalid world identifier"));
    }
    if let Some(previous) = previous {
        archive(tx, subject, previous, now)?;
    }
    let session = Session {
        epoch: SessionEpoch::generate(),
        destination,
        proxy_confirmed_at: now,
        backend_confirmed_at: now,
        world_confirmed_at: now,
        started_at: now,
        ended_at: None,
    };
    tx.put(LIVE, &subject, &session, None)?;
    Ok(PlayerSession { subject, session })
}

impl Authenticator {
    /// Register a proxy-authenticated login at a confirmed destination.
    /// A reconnect supersedes any previous session in this network.
    pub fn player_login(
        &self,
        subject: Subject,
        profile: Profile,
        destination: Destination,
    ) -> Result<PlayerSession, ApiError> {
        self.store
            .write(|tx| {
                let now = Timestamp::now();
                upsert(tx, subject, profile, now)?;
                let previous = tx.get(LIVE, &subject)?.map(|row| row.value);
                let session = start(tx, subject, previous, destination, now)?;
                record(tx, subject, "player.login")?;
                Ok(session)
            })
            .map_err(Into::into)
    }

    /// Complete a confirmed move, including a world or proxy change. Even
    /// returning to the same destination creates a fresh epoch.
    pub fn player_transfer(
        &self,
        previous: &PlayerSession,
        destination: Destination,
    ) -> Result<PlayerSession, ApiError> {
        let subject = previous.subject;
        self.store
            .write(|tx| {
                let active = current(tx, subject, previous.session.epoch)?;
                let session = start(tx, subject, Some(active), destination, Timestamp::now())?;
                record(tx, subject, "player.transfer")?;
                Ok(session)
            })
            .map_err(Into::into)
    }

    /// Close only the reporting proxy's epoch. A delayed disconnect cannot
    /// evict a player who has already reconnected or moved.
    pub fn player_disconnect(&self, subject: Subject, epoch: SessionEpoch) -> Result<(), ApiError> {
        self.store
            .write(|tx| {
                let active = current(tx, subject, epoch)?;
                archive(tx, subject, active, Timestamp::now())?;
                tx.delete(LIVE, &subject, None)?;
                record(tx, subject, "player.disconnect")?;
                Ok(())
            })
            .map_err(Into::into)
    }

    /// Refresh a single observation using the control process's receipt
    /// time. A heartbeat must match the entire authoritative destination.
    pub fn confirm_presence(
        &self,
        subject: Subject,
        epoch: SessionEpoch,
        destination: &Destination,
        component: PresenceComponent,
    ) -> Result<Session, ApiError> {
        self.store
            .write(|tx| {
                let mut session = current(tx, subject, epoch)?;
                if session.destination != *destination {
                    return Err(stale().into());
                }
                let confirmed_at = match component {
                    PresenceComponent::Proxy => &mut session.proxy_confirmed_at,
                    PresenceComponent::Backend => &mut session.backend_confirmed_at,
                    PresenceComponent::World => &mut session.world_confirmed_at,
                };
                *confirmed_at = Timestamp::now().max(*confirmed_at);
                tx.put(LIVE, &subject, &session, None)?;
                record(tx, subject, "player.presence")?;
                Ok(session)
            })
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_ops::PrincipalKind;
    use atoll_store::Store;
    use atoll_types::{ErrorCode, InstanceId, NetworkId, OperationId};

    fn subject() -> Subject {
        Subject {
            network: NetworkId::generate(),
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        }
    }

    fn login(auth: &Authenticator, subject: Subject) -> PlayerSession {
        auth.player_login(
            subject,
            Profile {
                name: "Synthetic".into(),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
        .unwrap()
    }

    #[test]
    fn delayed_reports_and_staff_actions_cannot_cross_a_transfer() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let login = login(&auth, subject);
        let player = auth.player_context(&login).unwrap();
        let reference = player.principal.id.parse().unwrap();
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let token = auth.login("owner", &password, "fixture").unwrap();
        let staff = |network| {
            auth.context(
                auth.authenticate(
                    &token.token,
                    PrincipalKind::Staff,
                    Some(crate::Scope::Network(network)),
                )
                .unwrap(),
            )
        };
        let actor = staff(subject.network);
        let elsewhere = staff(NetworkId::generate());
        let old = login.session();
        let mut destination = old.destination.clone();
        destination.world = "arena".into();
        let moved = auth.player_transfer(&login, destination.clone()).unwrap();
        let new = moved.session();
        assert_ne!(old.epoch, new.epoch);
        assert!(auth.player_transfer(&login, destination.clone()).is_err());
        assert!(auth.player_disconnect(subject, old.epoch).is_err());
        for (epoch, route) in [
            (old.epoch, &old.destination),
            (new.epoch, &old.destination),
            (old.epoch, &destination),
        ] {
            let report = auth.confirm_presence(subject, epoch, route, PresenceComponent::Backend);
            assert!(matches!(report, Err(e) if e.code == ErrorCode::Conflict));
            auth.store
                .write(|tx| {
                    let result = with_current_session(
                        tx,
                        &actor,
                        &SessionTarget {
                            reference,
                            epoch,
                            destination: route.clone(),
                        },
                        |_| -> Result<(), ApiError> { panic!("stale staff action executed") },
                    );
                    assert!(matches!(result, Err(e) if e.code == ErrorCode::Conflict));
                    Ok(())
                })
                .unwrap();
        }
        auth.store
            .write(|tx| {
                let sessions = history(tx, subject)?;
                assert_eq!(sessions.len(), 2);
                assert_eq!(sessions[0].ended_at, Some(new.started_at));
                assert!(sessions[1] == *new);
                let target = SessionTarget {
                    reference,
                    epoch: new.epoch,
                    destination: destination.clone(),
                };
                for ctx in [&player, &elsewhere] {
                    let result =
                        with_current_session(tx, ctx, &target, |_| -> Result<(), ApiError> {
                            panic!("action crossed identity or network scope")
                        });
                    assert!(result.is_err());
                }
                with_current_session(tx, &actor, &target, |tx| {
                    tx.append("test.action", ())?;
                    Ok(())
                })?;
                Ok(())
            })
            .unwrap();
        let refreshed = auth
            .confirm_presence(subject, new.epoch, &destination, PresenceComponent::World)
            .unwrap();
        assert!(refreshed.world_confirmed_at >= new.world_confirmed_at);
        assert_eq!(refreshed.proxy_confirmed_at, new.proxy_confirmed_at);
        assert_eq!(refreshed.backend_confirmed_at, new.backend_confirmed_at);
    }

    #[test]
    fn reconnect_and_disconnect_invalidate_handles_only_in_their_network() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let other = Subject {
            network: NetworkId::generate(),
            ..subject
        };
        let initial = login(&auth, subject);
        let separate = login(&auth, other);
        let replacement = login(&auth, subject);
        assert!(
            auth.player_disconnect(subject, initial.session().epoch)
                .is_err()
        );
        assert!(
            auth.player_disconnect(other, replacement.session().epoch)
                .is_err()
        );
        auth.player_disconnect(subject, replacement.session().epoch)
            .unwrap();
        assert!(
            auth.player_transfer(&replacement, replacement.session().destination.clone())
                .is_err()
        );
        auth.player_disconnect(other, separate.session().epoch)
            .unwrap();
    }
}
