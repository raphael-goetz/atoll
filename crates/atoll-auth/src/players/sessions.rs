//! The trusted proxy changes ownership. Presence reports can refresh a
//! confirmed location, but can never move a player or revive an old epoch.

use atoll_ops::Context;
use atoll_store::{ReadTransaction, Storage, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, GroupId, Timestamp,
    players::{Destination, Edition, Profile, Session, SessionEpoch, SessionTarget},
    social::{Activity, SessionEvent},
};

use super::{
    Arrival, LIVE, LiveSession, PENDING, SESSIONS, Subject, door, operations::network, record,
    resolve, upsert,
};
use crate::{Authenticator, conflict, invalid};

/// Proof held by the proxy after an authenticated login or transfer.
/// A staff-visible session epoch is insufficient to construct this handle.
#[derive(Clone)]
pub struct PlayerSession {
    subject: Subject,
    live: LiveSession,
}

/// One fresh epoch reserved for a proxy login. Only the issuer holds the
/// single-use value. The listener may refer to it by ID before registration.
pub struct LoginAttempt {
    epoch: SessionEpoch,
    edition: Edition,
}

impl LoginAttempt {
    /// Reserve an identifier without opening a session or claiming a seat.
    pub fn issue() -> Self {
        Self {
            epoch: SessionEpoch::generate(),
            edition: Edition::Java,
        }
    }

    /// The accepting proxy knows the connection's edition before admission.
    pub fn with_edition(mut self, edition: Edition) -> Self {
        self.edition = edition;
        self
    }

    /// Identifier of this attempt, also the first epoch if it commits.
    pub fn id(&self) -> SessionEpoch {
        self.epoch
    }
}

impl PlayerSession {
    /// Edition of the active connection, never taken from a name or account.
    pub fn edition(&self) -> Edition {
        self.live.edition
    }

    /// Player and network authenticated by the proxy.
    pub fn subject(&self) -> Subject {
        self.subject
    }

    /// Route and epoch confirmed when this handle was issued.
    pub fn session(&self) -> &Session {
        &self.live.session
    }

    /// Immediate predecessor of a move on this proxy. The coordinator can
    /// settle a lost transfer answer even after recovering the live handle.
    pub fn transferred_from(&self) -> Option<SessionEpoch> {
        self.live.transferred_from
    }
}

/// Restore a trusted coordinator's player handles at startup. Requires the
/// installation store itself. The caller must fence all restored handles
/// pending proof of their current socket and exact backend reservation.
pub fn recover_edge_sessions(
    store: &atoll_store::Store,
    network: atoll_types::NetworkId,
) -> Result<Vec<PlayerSession>, ApiError> {
    store
        .read(|tx| {
            let mut sessions = Vec::new();
            tx.visit(LIVE, |subject, row| {
                if subject.network == network {
                    sessions.push(PlayerSession {
                        subject,
                        live: row.value,
                    });
                }
                Ok(())
            })?;
            Ok(sessions)
        })
        .map_err(Into::into)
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
        sessions.push(live.value.session);
    }
    Ok(sessions)
}

pub(super) fn current(
    tx: &impl ReadTransaction,
    subject: Subject,
    epoch: SessionEpoch,
) -> Result<Session, ApiError> {
    Ok(live(tx, subject, epoch)?.session)
}

fn live(
    tx: &impl ReadTransaction,
    subject: Subject,
    epoch: SessionEpoch,
) -> Result<LiveSession, ApiError> {
    tx.get(LIVE, &subject)?
        .map(|row| row.value)
        .filter(|row| row.session.epoch == epoch)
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
    transferred_from: Option<SessionEpoch>,
    attempt: LoginAttempt,
    destination: Destination,
    now: Timestamp,
) -> Result<PlayerSession, ApiError> {
    let world = &destination.world;
    if world.trim().is_empty() || world.len() > 256 || world.contains(char::is_control) {
        return Err(invalid("Invalid world identifier"));
    }
    let session = Session {
        epoch: attempt.id(),
        destination,
        proxy_confirmed_at: now,
        backend_confirmed_at: now,
        world_confirmed_at: now,
        started_at: now,
        ended_at: None,
    };
    super::insights::transition(tx, subject, previous.as_ref(), Some(&session), now)?;
    if previous.is_none() {
        super::visits::opened(tx, subject, now)?;
    }
    if let Some(previous) = previous {
        archive(tx, subject, previous, now)?;
    }
    social(
        tx,
        subject,
        SessionEvent::Connected {
            epoch: session.epoch,
            server: session.destination.backend,
        },
        now,
    )?;
    let live = LiveSession {
        ban_offer: None,
        session,
        edition: attempt.edition,
        transferred_from,
    };
    tx.put(LIVE, &subject, &live, None)?;
    Ok(PlayerSession { subject, live })
}

fn social(
    tx: &mut WriteTx,
    subject: Subject,
    event: SessionEvent,
    now: Timestamp,
) -> Result<(), ApiError> {
    let player = tx
        .get(super::PROFILES, &subject)?
        .ok_or_else(stale)?
        .value
        .reference;
    atoll_social::session(tx, subject.network, player, event, now)
}

impl Authenticator {
    /// Validate the profile of a proxy retry against the initial registration.
    pub fn check_login_attempt(&self, session: &PlayerSession, name: &str) -> Result<(), ApiError> {
        self.store
            .read(|tx| {
                let active = live(tx, session.subject, session.session().epoch)?;
                if active.transferred_from.is_some()
                    || active.session.destination.backend != active.session.destination.proxy
                    || tx
                        .get(super::PROFILES, &session.subject)?
                        .is_none_or(|row| row.value.profile.name != name)
                {
                    return Err(stale().into());
                }
                Ok(())
            })
            .map_err(Into::into)
    }

    /// Register a proxy-authenticated login at a confirmed destination.
    /// A reconnect supersedes any previous session in this network.
    pub fn player_login(
        &self,
        subject: Subject,
        profile: Profile,
        destination: Destination,
    ) -> Result<PlayerSession, ApiError> {
        self.player_login_attempt(
            subject,
            profile,
            destination,
            LoginAttempt::issue(),
            Arrival::New,
        )
    }

    /// Commit the login under its reserved epoch. A delayed request cannot
    /// mint a second session from an ID supplied by the listener. Somebody whom
    /// the network does not let in is refused before anything is stored.
    pub fn player_login_attempt(
        &self,
        subject: Subject,
        profile: Profile,
        destination: Destination,
        attempt: LoginAttempt,
        arrival: Arrival,
    ) -> Result<PlayerSession, ApiError> {
        self.store
            .write(|tx| {
                let now = Timestamp::now();
                door::admit(tx, subject, &profile.name, arrival, now)?;
                upsert(tx, subject, profile, now)?;
                let previous = tx.get(LIVE, &subject)?.map(|row| row.value.session);
                let server = destination.backend;
                let session = start(tx, subject, previous, None, attempt, destination, now)?;
                super::console::arrived(tx, subject, server, true)?;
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
        self.transfer(previous, destination, None)
    }

    /// Commit a follow only while both sessions, reviewed party and destination
    /// are still eligible under the same writer that rotates the epoch.
    pub fn player_follow(
        &self,
        previous: &PlayerSession,
        destination: Destination,
        follow: atoll_types::social::FollowRequest,
    ) -> Result<PlayerSession, ApiError> {
        self.transfer(previous, destination, Some(follow))
    }

    fn transfer(
        &self,
        previous: &PlayerSession,
        destination: Destination,
        follow: Option<atoll_types::social::FollowRequest>,
    ) -> Result<PlayerSession, ApiError> {
        let subject = previous.subject;
        self.store
            .write(|tx| {
                let active = current(tx, subject, previous.session().epoch)?;
                if let Some(request) = follow {
                    super::game::check_follow(tx, previous, request, destination.backend)?;
                }
                let server = destination.backend;
                let from = (active.destination.proxy == destination.proxy).then_some(active.epoch);
                let session = start(
                    tx,
                    subject,
                    Some(active),
                    from,
                    LoginAttempt::issue().with_edition(previous.edition()),
                    destination,
                    Timestamp::now(),
                )?;
                super::console::arrived(tx, subject, server, false)?;
                record(tx, subject, "player.transfer")?;
                Ok(session)
            })
            .map_err(Into::into)
    }

    /// Close only the reporting proxy's epoch. A delayed disconnect cannot
    /// evict a player who has already reconnected or moved.
    pub fn player_disconnect(&self, subject: Subject, epoch: SessionEpoch) -> Result<(), ApiError> {
        self.disconnect(subject, epoch, false, |_, now| now)
    }

    /// Retire the authority's exact handle. Erasure may already have removed
    /// this visit. Never recreate erased history or close a replacement.
    pub fn retire_player_session(&self, session: &PlayerSession) -> Result<(), ApiError> {
        let epoch = session.session().epoch;
        self.disconnect(session.subject(), epoch, true, |_, now| now)
    }

    /// Close a session whose proxy stopped without a goodbye. It ended when
    /// that proxy was last known to be alive, not when somebody noticed.
    pub fn close_lost_session(
        &self,
        session: &PlayerSession,
        last_seen: Option<Timestamp>,
    ) -> Result<(), ApiError> {
        let epoch = session.session().epoch;
        self.disconnect(session.subject(), epoch, false, |session, now| {
            // The player can be newer than the last sign of life. Every
            // confirmation of this session proves that it was still open.
            session
                .started_at
                .max(session.proxy_confirmed_at)
                .max(session.backend_confirmed_at)
                .max(session.world_confirmed_at)
                .max(last_seen.unwrap_or(session.started_at))
                .min(now)
        })
    }

    fn disconnect(
        &self,
        subject: Subject,
        epoch: SessionEpoch,
        already_closed_ok: bool,
        ended: impl Fn(&Session, Timestamp) -> Timestamp,
    ) -> Result<(), ApiError> {
        self.store
            .write(|tx| {
                let Some(active) = tx
                    .get(LIVE, &subject)?
                    .map(|row| row.value.session)
                    .filter(|s| s.epoch == epoch)
                else {
                    return if already_closed_ok {
                        Ok(())
                    } else {
                        Err(stale().into())
                    };
                };
                let now = Timestamp::now();
                let end = ended(&active, now);
                super::insights::transition(tx, subject, Some(&active), None, end)?;
                archive(tx, subject, active, end)?;
                tx.delete(LIVE, &subject, None)?;
                door::left(tx, subject)?;
                super::visits::closed(tx, subject, end)?;
                social(tx, subject, SessionEvent::Disconnected { epoch }, now)?;
                super::console::disconnected(tx, subject)?;
                record(tx, subject, "player.disconnect")?;
                Ok(())
            })
            .map_err(Into::into)
    }

    /// Classify the destination from a trusted runtime observation. Start a
    /// new sequence at one after each login or transfer. Never infer activity
    /// from the world name or a player-supplied command.
    pub fn player_activity(
        &self,
        session: &PlayerSession,
        sequence: u64,
        activity: Activity,
        group: Option<GroupId>,
    ) -> Result<(), ApiError> {
        let subject = session.subject;
        let epoch = session.session().epoch;
        self.store
            .write(|tx| {
                current(tx, subject, epoch)?;
                let event = SessionEvent::Activity {
                    epoch,
                    sequence,
                    activity,
                    group,
                };
                social(tx, subject, event, Timestamp::now())?;
                super::audit_proxy(tx, subject, "player.activity")?;
                Ok(())
            })
            .map_err(Into::into)
    }

    /// Bind network-keyed moderation selectors to this exact verified epoch.
    /// Supply the complete set from the proxy's authenticated peer. A move
    /// requires a fresh binding. The social projection never exposes it.
    pub fn bind_social_peer(
        &self,
        session: &PlayerSession,
        selectors: std::collections::BTreeSet<atoll_types::moderation::AddressRange>,
    ) -> Result<(), ApiError> {
        let subject = session.subject;
        let epoch = session.session().epoch;
        self.store
            .write(|tx| {
                current(tx, subject, epoch)?;
                let player = tx
                    .get(super::PROFILES, &subject)?
                    .ok_or_else(stale)?
                    .value
                    .reference;
                atoll_social::bind_peer(tx, subject.network, player, epoch, selectors)?;
                super::audit_proxy(tx, subject, "player.social_peer")?;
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
                let mut live = live(tx, subject, epoch)?;
                let session = &mut live.session;
                if session.destination != *destination {
                    return Err(stale().into());
                }
                let confirmed_at = match component {
                    PresenceComponent::Proxy => &mut session.proxy_confirmed_at,
                    PresenceComponent::Backend => &mut session.backend_confirmed_at,
                    PresenceComponent::World => &mut session.world_confirmed_at,
                };
                *confirmed_at = Timestamp::now().max(*confirmed_at);
                tx.put(LIVE, &subject, &live, None)?;
                record(tx, subject, "player.presence")?;
                Ok(live.session)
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
    fn sharing_bans_needs_both_current_connections_and_never_uses_an_old_offer() {
        use crate::players::game::Command;
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let player = subject();
        let java = login(&auth, player);
        let phone = auth
            .player_login_attempt(
                Subject {
                    network: player.network,
                    player: "61746f6c-6c00-8001-8000-000000000001".parse().unwrap(),
                },
                Profile {
                    name: ".Mobile".into(),
                    skin: None,
                },
                java.session().destination.clone(),
                LoginAttempt::issue().with_edition(Edition::Bedrock),
                Arrival::New,
            )
            .unwrap();
        let offer = |from: &PlayerSession, to: &str| {
            auth.game_command(from, Command::ShareBans(to.into()))
                .unwrap()
        };
        assert!(offer(&java, ".Mobile").starts_with("Bans will"));
        let moved = auth
            .player_transfer(&phone, java.session().destination.clone())
            .unwrap();
        assert!(
            auth.game_command(&phone, Command::ShareBans("Synthetic".into()))
                .is_err()
        );
        assert!(offer(&moved, "Synthetic").starts_with("Bans will"));
        assert!(offer(&java, ".Mobile").starts_with("Accounts linked"));
        auth.game_command(&moved, Command::Separate).unwrap();
        assert!(offer(&moved, "Synthetic").starts_with("Bans will"));
    }

    #[test]
    fn edition_follows_a_connection_and_stays_out_of_visit_history() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let first = auth
            .player_login_attempt(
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
                LoginAttempt::issue().with_edition(Edition::Bedrock),
                Arrival::New,
            )
            .unwrap();
        let mut next = first.session().destination.clone();
        next.backend = InstanceId::generate();
        auth.player_transfer(&first, next).unwrap();
        let recovered = recover_edge_sessions(&auth.store, subject.network).unwrap();
        assert_eq!(recovered[0].edition(), Edition::Bedrock);
        assert_eq!(login(&auth, subject).edition(), Edition::Java);
        let visits = auth.store.read(|tx| Ok(history(tx, subject)?)).unwrap();
        assert_eq!(visits.len(), 3);
        for visit in visits {
            assert!(
                serde_json::to_value(visit)
                    .unwrap()
                    .get("edition")
                    .is_none()
            );
        }
    }

    #[test]
    fn only_a_same_proxy_move_leaves_a_recoverable_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let first = login(&auth, subject);
        let legacy = serde_json::to_value(first.session()).unwrap();
        let live: LiveSession = serde_json::from_value(legacy.clone()).unwrap();
        assert_eq!(live.transferred_from, None);
        assert_eq!(serde_json::to_value(live).unwrap(), legacy);

        let recover = || {
            let mut sessions = recover_edge_sessions(&auth.store, subject.network).unwrap();
            assert_eq!(sessions.len(), 1);
            sessions.remove(0)
        };
        let mut route = first.session().destination.clone();
        route.backend = route.proxy;
        let waiting = auth.player_transfer(&first, route.clone()).unwrap();
        auth.confirm_presence(
            subject,
            waiting.session().epoch,
            &route,
            PresenceComponent::Proxy,
        )
        .unwrap();
        let restored = recover();
        assert_eq!(restored.transferred_from(), Some(first.session().epoch));
        assert_eq!(restored.session().epoch, waiting.session().epoch);
        let next = auth.player_transfer(&restored, route.clone()).unwrap();
        assert_eq!(recover().transferred_from(), Some(waiting.session().epoch));
        let login = auth
            .player_login(
                subject,
                Profile {
                    name: "Synthetic".into(),
                    skin: None,
                },
                route.clone(),
            )
            .unwrap();
        assert_ne!(login.session().epoch, next.session().epoch);
        assert_eq!(recover().transferred_from(), None);
        route.proxy = InstanceId::generate();
        let other = auth.player_transfer(&login, route).unwrap();
        assert_eq!(recover().transferred_from(), None);
        auth.player_disconnect(subject, other.session().epoch)
            .unwrap();
        assert!(
            recover_edge_sessions(&auth.store, subject.network)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn insights_replay_does_not_count_a_move_or_reconnect_as_another_player() {
        use crate::players::privacy::PrivacyRegistry;
        use atoll_store::insights::activity;
        use atoll_types::insights::Range;

        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let first = login(&auth, subject);
        let mut next = first.session().destination.clone();
        next.backend = InstanceId::generate();
        let moved = auth.player_transfer(&first, next).unwrap();
        let current = login(&auth, subject);
        assert!(
            auth.player_disconnect(subject, moved.session().epoch)
                .is_err()
        );
        let now = current.session().started_at;
        let report = || {
            auth.store
                .read(|tx| activity(tx, subject.network, None, Range::Hours24, now))
                .unwrap()
        };
        let before = report();
        assert_eq!(
            (before.online, before.peak, before.unique[0].estimated),
            (1, 1, 1)
        );
        auth.store
            .write(|tx| {
                PrivacyRegistry::default().erase(tx, subject)?;
                Ok(())
            })
            .unwrap();
        let after = auth
            .store
            .read(|tx| activity(tx, subject.network, None, Range::Hours24, Timestamp::now()))
            .unwrap();
        assert_eq!((after.online, after.peak), (0, 1));
    }

    #[test]
    fn a_session_the_proxy_lost_ends_when_that_proxy_was_last_alive() {
        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let ended = |session: &PlayerSession, seen| {
            auth.close_lost_session(session, seen).unwrap();
            let sessions = auth.store.read(|tx| Ok(closed(tx, subject)?)).unwrap();
            sessions.last().unwrap().ended_at.unwrap()
        };
        let session = login(&auth, subject);
        let alive = Timestamp::now();
        assert_eq!(ended(&session, Some(alive)), alive);
        // The last sign of life can be older than the login, or be missing.
        for seen in [Some(alive), None] {
            let session = login(&auth, subject);
            assert_eq!(ended(&session, seen), session.session().started_at);
        }
        // A clock that ran ahead must not end a session in the future.
        let session = login(&auth, subject);
        let ahead = alive.checked_add(std::time::Duration::from_secs(3600));
        assert!(ended(&session, ahead) <= Timestamp::now());
    }

    #[test]
    fn a_kick_can_follow_one_change_of_server_and_no_new_connection() {
        use atoll_ops::social::PlayerReferences;

        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let first = login(&auth, subject);
        let player = auth.player_context(&first).unwrap().principal.id;
        let live = |epoch| {
            auth.live_session(subject.network, player.parse().unwrap(), epoch)
                .unwrap()
        };
        let before = first.session().epoch;
        assert_eq!(live(before), Some(before));
        let moved = auth
            .player_transfer(&first, first.session().destination.clone())
            .unwrap();
        let now = moved.session().epoch;
        assert_eq!(live(before), Some(now));
        assert_eq!(live(now), Some(now));
        auth.player_disconnect(subject, now).unwrap();
        assert_eq!(live(now), None);
        login(&auth, subject);
        assert_eq!(live(now), None);
    }

    #[test]
    fn social_activity_follows_only_the_confirmed_session() {
        use atoll_types::social::Category;

        let dir = tempfile::tempdir().unwrap();
        let auth = Authenticator::new(Store::open(dir.path()).unwrap());
        let subject = subject();
        let first = login(&auth, subject);
        let id = auth
            .player_context(&first)
            .unwrap()
            .principal
            .id
            .parse()
            .unwrap();
        let status = || {
            auth.store
                .read(|tx| {
                    Ok(atoll_social::overview(tx, subject.network, id, Timestamp::now())?.presence)
                })
                .unwrap()
        };
        assert!(status().online);
        assert_eq!(status().destination, None);
        auth.player_activity(&first, 1, Activity::Lobby, None)
            .unwrap();
        assert_eq!(status().destination, Some(Category::Lobby));
        let moved = auth
            .player_transfer(&first, first.session().destination.clone())
            .unwrap();
        assert!(
            auth.player_activity(&first, 2, Activity::Queue, None)
                .is_err()
        );
        assert_eq!(status().destination, None);
        auth.player_activity(&moved, 1, Activity::ActiveGame, None)
            .unwrap();
        assert_eq!(status().destination, Some(Category::Game));
        auth.player_disconnect(subject, moved.session().epoch)
            .unwrap();
        assert!(!status().online);
        assert!(
            auth.player_activity(&moved, 2, Activity::Lobby, None)
                .is_err()
        );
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
