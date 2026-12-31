//! Listener-local control for trusted embedders. A request is tied to the
//! socket that owned the UUID when it was submitted, even across reconnects.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use atoll_control::MenuTransfer;
use atoll_routing::{
    Purpose, RouteRequest,
    seats::{Claim, Member, RequestId},
};
use atoll_types::{
    GroupId, InstanceId, PlayerId,
    moderation::Check,
    players::{PlayerRef, SessionEpoch},
    social::{MoveOutcome, MoveRequest, MoveTarget},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::timeout,
};
use uuid::Uuid;

use crate::{
    Backend, Profile, ProxyError,
    sanctions::social::{Notification, Recipient},
};
use atoll_auth::players::{game::Follow, play::OpenGames};

mod drain;

/// Outcome of an attempt to move an authenticated session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SwitchError {
    /// The player is offline or the owning connection closed during the move.
    #[error("session closed")]
    Offline,
    /// Another move is already queued.
    #[error("switch queue full")]
    Busy,
    /// This replica is unavailable, already current or failed to admit the player.
    #[error("destination unavailable")]
    Unavailable,
    /// Otherwise eligible destinations cannot fit this request.
    #[error("destination full")]
    Full,
    /// The visible destination or verified session changed during the request.
    #[error("destination changed")]
    Stale,
    /// The destination policy declined access.
    #[error("access denied")]
    Denied,
}

/// Network identities verified by a trusted runtime for this move only.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct ResolvedPlayers {
    /// The authenticated player whose session and epoch were verified.
    pub player: Uuid,
    /// A visible, eligible party leader for follow requests only.
    pub leader: Option<Uuid>,
}

/// Non-blocking, trusted session and social-policy lookup. Revalidate
/// authorization, both epochs, party revision and visibility on each call.
/// Return `None` if any fact is missing, denied or stale.
pub type MoveResolver = dyn Fn(MoveRequest) -> Option<ResolvedPlayers> + Send + Sync;

struct Guard {
    request: MoveRequest,
    players: ResolvedPlayers,
    resolve: Arc<MoveResolver>,
    destination: Option<Arc<Claim>>,
    room: Option<GroupId>,
}

#[derive(Clone, Copy)]
pub(crate) struct Migration {
    pub(crate) destination: InstanceId,
    pub(crate) epoch: SessionEpoch,
    pub(crate) capable: bool,
}

pub(crate) struct Request {
    drain_source: Option<Arc<Claim>>,
    pub(crate) migration: Option<Migration>,
    pub(crate) follow: Option<Follow>,
    pub(crate) id: RequestId,
    action: Check,
    instance: Option<String>,
    group: Option<String>,
    /// Replicas that would soon move the player again.
    avoid: Vec<String>,
    guard: Option<Guard>,
    pub(crate) reply: oneshot::Sender<Result<(), SwitchError>>,
}

impl Request {
    /// Only a menu move authorized for this exact group can select a room.
    pub(crate) fn room(&self) -> Option<GroupId> {
        self.guard.as_ref()?.room
    }

    /// Keep the routing purpose and the sanction check tied to the same move.
    pub(crate) fn apply(&self, route: &mut RouteRequest) -> Check {
        route.instance.clone_from(&self.instance);
        route.group.clone_from(&self.group);
        route.excluded.extend_from_slice(&self.avoid);
        let action =
            if self.guard.is_some() && self.action == Check::QuickJoin && route.party_size > 1 {
                Check::PartyMove
            } else {
                self.action.clone()
            };
        route.purpose = match action {
            Check::Follow => Purpose::Follow,
            Check::PartyMove => Purpose::PartyMove,
            Check::QuickJoin => Purpose::QuickJoin,
            Check::Fallback => {
                // The same choice as for a player whose server closed.
                *route = route.fallback();
                Purpose::Fallback
            }
            _ => Purpose::StaffMove,
        };
        action
    }

    /// Whether this is the player's own `/lobby`.
    pub(crate) fn seeks_lobby(&self) -> bool {
        self.action == Check::Fallback
    }

    /// Whether the player asked for this move and still waits for an answer.
    pub(crate) fn asked(&self) -> bool {
        self.room().is_some() || self.seeks_lobby()
    }

    /// Whether the player moves only because their server is being replaced.
    pub(crate) fn evacuates(&self) -> bool {
        self.drain_source.is_some()
    }

    /// Allow the avoided replicas after a refusal that waiting may not change.
    /// Returns whether another attempt makes sense. An unavailable destination
    /// is worth waiting for. `Unverified` means that access cannot be
    /// verified now. If that ends between the two attempts, the player may go
    /// to an old lobby and move once more.
    pub(crate) fn widen(&mut self, refusal: &ProxyError) -> bool {
        if self.avoid.is_empty()
            || !matches!(
                refusal,
                ProxyError::Full
                    | ProxyError::Denied
                    | ProxyError::Restricted(_)
                    | ProxyError::Unverified
            )
        {
            return false;
        }
        self.avoid.clear();
        self.id = RequestId::generate();
        true
    }

    pub(crate) fn check(
        &self,
        handle: &SwitchHandle,
        backend: Option<&Backend>,
    ) -> Result<(), SwitchError> {
        // Check a queued evacuation as the socket begins handling it. The
        // relay clears its source claim while preparing the destination.
        if backend.is_none()
            && let Some(source) = &self.drain_source
            && handle
                .destination(source.member.player.0)
                .is_none_or(|current| !Arc::ptr_eq(&current, source))
        {
            return Err(SwitchError::Stale);
        }
        if let Some(follow) = self.follow
            && backend.is_some_and(|b| b.instance != Some(follow.server))
        {
            return Err(SwitchError::Stale);
        }
        let Some(guard) = &self.guard else {
            return Ok(());
        };
        let players = (guard.resolve)(guard.request).ok_or(SwitchError::Unavailable)?;
        // Read both epochs and the confirmed destination under one listener
        // lock. The resolver runs outside the lock and can consult the handle.
        let sessions = handle.sessions();
        let source = sessions
            .active
            .get(&players.player)
            .ok_or(SwitchError::Offline)?;
        if guard.room.is_some()
            && (!source.confirmed || source.destination.is_none() || source.identity.is_none())
        {
            return Err(SwitchError::Stale);
        }
        if players != guard.players
            || source
                .identity
                .is_some_and(|identity| identity != (guard.request.player, guard.request.epoch))
        {
            return Err(SwitchError::Stale);
        }
        if let MoveTarget::Instance(expected) = guard.request.target
            && let Some(actual) = backend.and_then(|candidate| candidate.instance)
            && actual != expected
        {
            return Err(SwitchError::Unavailable);
        }
        if let (Some(leader), Some(expected)) = (players.leader, &guard.destination) {
            let MoveTarget::PartyLeader(follow) = guard.request.target else {
                return Err(SwitchError::Unavailable);
            };
            let entry = sessions
                .active
                .get(&leader)
                .ok_or(SwitchError::Unavailable)?;
            let current = entry.destination.as_ref().ok_or(SwitchError::Unavailable)?;
            if !Arc::ptr_eq(current, expected)
                || entry
                    .identity
                    .is_some_and(|identity| identity != (follow.leader, follow.leader_epoch))
                || backend.is_some_and(|b| {
                    b.replica != expected.target.replica
                        || b.generation != expected.target.generation
                })
            {
                return Err(SwitchError::Stale);
            }
        }
        Ok(())
    }
}

/// A system line for one session. The session picks the language.
pub(crate) enum Mail {
    Text(crate::Words),
    /// A staff reply. The session answers once it wrote the line.
    Reply {
        ticket: atoll_types::TicketId,
        message: atoll_moderation::support::PlayerMessage,
        shown: oneshot::Sender<()>,
    },
    /// The player may have missed a staff reply.
    Unread,
    /// Games to name to a player who reached a lobby.
    Games(OpenGames),
}

struct Entry {
    fence: tokio::sync::watch::Sender<bool>,
    inbox: mpsc::Sender<Notification>,
    confirmed: bool,
    identity: Option<(PlayerRef, SessionEpoch)>,
    name: String,
    send: mpsc::Sender<Request>,
    mail: mpsc::Sender<Mail>,
    destination: Option<Arc<Claim>>,
    /// The destination's seat belongs to the hosted authority.
    hosted: bool,
}

#[derive(Default)]
struct Sessions {
    draining: bool,
    drain_start: usize,
    active: HashMap<Uuid, Entry>,
    // Classification only. A recent disconnect never grants a seat or access.
    disconnected: VecDeque<(Uuid, Instant)>,
    // What the game servers answer, for clients whose commands end here.
    commands: Arc<BTreeSet<String>>,
}

/// Trusted runtime hook for moves to a named replica on this listener.
/// Callers authorize the requester. The proxy checks the player's admission
/// policy and destination readiness again for every move.
#[derive(Clone, Default)]
pub struct SwitchHandle(Arc<Mutex<Sessions>>);

impl SwitchHandle {
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Name the chat commands of installed parts, without the slash. The game
    /// servers answer them. A Bedrock client finds them in its command list
    /// from its next server on, a Java client learns them from the server.
    pub fn offer_commands(&self, names: BTreeSet<String>) {
        let mut sessions = self.sessions();
        if *sessions.commands != names {
            sessions.commands = Arc::new(names);
        }
    }

    pub(crate) fn commands(&self) -> Arc<BTreeSet<String>> {
        self.sessions().commands.clone()
    }

    pub(crate) fn draining(&self) -> bool {
        self.sessions().draining
    }

    pub(crate) fn confirmed_count(&self) -> u32 {
        self.sessions()
            .active
            .values()
            .filter(|entry| entry.confirmed)
            .count() as u32
    }

    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn fence(&self, player: PlayerId, epoch: SessionEpoch) {
        // A reply to a confirmed inventory can race the move that
        // superseded it. The listener still has the old epoch until the
        // transfer answer arrives. Let the move settle under its own checks.
        if let Some(entry) = self.sessions().active.get(&player.0)
            && entry.confirmed
            && entry.identity.is_some_and(|(_, current)| current == epoch)
        {
            entry.fence.send_replace(true);
        }
    }

    pub(crate) fn social_sessions(&self) -> Vec<Recipient> {
        self.sessions()
            .active
            .iter()
            .filter_map(|(&id, entry)| {
                let (_, epoch) = entry.identity?;
                Some(Recipient {
                    confirmed: entry.confirmed,
                    player: PlayerId(id),
                    epoch,
                    claim: entry.destination.clone(),
                    inbox: entry.inbox.clone(),
                })
            })
            .collect()
    }

    /// Enqueue against the socket and confirmed epoch observed for this offer.
    /// The caller is the same relay that will receive it. Do not await it.
    pub(crate) fn follow_offer(&self, player: Uuid, replica: &str, follow: Follow) -> bool {
        let sessions = self.sessions();
        let Some(entry) = sessions.active.get(&player) else {
            return false;
        };
        if !entry.confirmed
            || entry.destination.is_none()
            || entry
                .identity
                .is_none_or(|(_, epoch)| epoch != follow.request.follower_epoch)
        {
            return false;
        }
        entry
            .send
            .try_send(Request {
                drain_source: None,
                avoid: Vec::new(),
                migration: None,
                follow: Some(follow),
                id: RequestId::generate(),
                action: Check::Follow,
                instance: Some(replica.into()),
                group: None,
                guard: None,
                reply: oneshot::channel().0,
            })
            .is_ok()
    }

    fn destination(&self, player: Uuid) -> Option<Arc<Claim>> {
        self.sessions().active.get(&player)?.destination.clone()
    }

    /// Trusted local recovery inventory for the admission authority. Claims
    /// contain private session bindings and must never be logged or published.
    /// A session in transit is omitted until the destination confirms it.
    /// Seats on engines that this process hosts are not the authority's and
    /// are left out.
    pub fn occupied(&self) -> Vec<Claim> {
        self.occupied_in(false)
    }

    pub(crate) fn occupied_in(&self, hosted: bool) -> Vec<Claim> {
        self.sessions()
            .active
            .values()
            .filter(|entry| entry.hosted == hosted)
            .filter_map(|entry| entry.destination.as_deref().cloned())
            .collect()
    }

    /// Show a player on this listener a system message, also while they
    /// change servers. Several languages leave the choice to their client.
    /// False if they are offline or have too many unread ones.
    pub fn tell(&self, player: Uuid, text: impl Into<crate::Words>) -> bool {
        self.sessions()
            .active
            .get(&player)
            .is_some_and(|entry| entry.mail.try_send(Mail::Text(text.into())).is_ok())
    }

    /// Show a staff reply in this exact session. The receiver resolves when
    /// the line was written. Drop it to withdraw a line not shown yet.
    pub(crate) fn answer(
        &self,
        player: PlayerId,
        epoch: SessionEpoch,
        ticket: atoll_types::TicketId,
        message: atoll_moderation::support::PlayerMessage,
    ) -> Option<oneshot::Receiver<()>> {
        let sessions = self.sessions();
        let entry = sessions.active.get(&player.0)?;
        if !entry.confirmed || entry.identity.is_none_or(|(_, current)| current != epoch) {
            return None;
        }
        let (shown, receipt) = oneshot::channel();
        let mail = Mail::Reply {
            ticket,
            message,
            shown,
        };
        entry.mail.try_send(mail).ok()?;
        Some(receipt)
    }

    /// Point a player who just logged in to a reply they may have missed.
    pub(crate) fn unread(&self, player: PlayerId) {
        if let Some(entry) = self.sessions().active.get(&player.0) {
            // A full inbox drops the hint. The next login repeats it.
            let _ = entry.mail.try_send(Mail::Unread);
        }
    }

    /// Name the open games in this exact session, in a lobby.
    pub(crate) fn games(&self, player: PlayerId, epoch: SessionEpoch, open: OpenGames) {
        if let Some(entry) = self.sessions().active.get(&player.0)
            && entry.identity.is_some_and(|(_, current)| current == epoch)
        {
            // Not worth a retry. The player still has `/play`.
            let _ = entry.mail.try_send(Mail::Games(open));
        }
    }

    /// Move a player into the waiting room of a group, as a menu does. The
    /// caller is the relay that carries it out, so it must not await this.
    pub(crate) fn enter_room(
        &self,
        player: Uuid,
        group: GroupId,
    ) -> Result<oneshot::Receiver<Result<(), SwitchError>>, SwitchError> {
        let (reference, epoch) = self.identity(player).ok_or(SwitchError::Offline)?;
        let request = MoveRequest {
            player: reference,
            epoch,
            target: MoveTarget::Group(group),
        };
        let players = ResolvedPlayers {
            player,
            leader: None,
        };
        let guard = Guard {
            request,
            players,
            // The relay compares the epoch with the live connection again.
            resolve: Arc::new(move |asked| (asked == request).then_some(players)),
            destination: None,
            room: Some(group),
        };
        self.enqueue(
            RequestId::generate(),
            player,
            None,
            Some(group.to_string()),
            Check::QuickJoin,
            Some(guard),
        )
    }

    /// Move a player to a lobby, chosen as for one whose server closed. They
    /// stay where they are if no lobby takes them. The caller must not await
    /// this either.
    pub(crate) fn enter_lobby(
        &self,
        player: Uuid,
    ) -> Result<oneshot::Receiver<Result<(), SwitchError>>, SwitchError> {
        let id = RequestId::generate();
        self.enqueue(id, player, None, None, Check::Fallback, None)
    }

    /// Whether the player plays on a server, with no move in progress.
    pub(crate) fn settled(&self, player: Uuid) -> bool {
        let sessions = self.sessions();
        let entry = sessions.active.get(&player);
        entry.is_some_and(|entry| entry.confirmed && entry.destination.is_some())
    }

    /// Request a directed runtime move after authorization. Hidden and absent
    /// leaders are indistinguishable. A leader in transit has no confirmed
    /// destination. The same guard runs again before dialing and cutover.
    pub async fn request_move(
        &self,
        request: MoveRequest,
        resolve: Arc<MoveResolver>,
    ) -> MoveOutcome {
        self.request_move_with_id(RequestId::generate(), request, resolve)
            .await
    }

    /// Submit or retry one logical move. Reuse the same ID when the outcome
    /// of an earlier submission was lost. A replay cannot initiate another
    /// switch, even when the player has since left that destination.
    pub async fn request_move_with_id(
        &self,
        id: RequestId,
        request: MoveRequest,
        resolve: Arc<MoveResolver>,
    ) -> MoveOutcome {
        self.request_transfer(id, request, resolve, MenuTransfer::Direct)
            .await
    }

    pub(crate) async fn request_transfer(
        &self,
        id: RequestId,
        request: MoveRequest,
        resolve: Arc<MoveResolver>,
        transfer: MenuTransfer,
    ) -> MoveOutcome {
        let room = match (transfer, request.target) {
            (MenuTransfer::Direct, _) => None,
            (MenuTransfer::WaitingRoom, MoveTarget::Group(group)) => Some(group),
            _ => return MoveOutcome::Unavailable,
        };
        let Some(players) = resolve(request) else {
            return MoveOutcome::Unavailable;
        };
        let (instance, group, destination) = match (request.target, players.leader) {
            (MoveTarget::Instance(id), None) => (Some(id.to_string()), None, None),
            (MoveTarget::Group(id), None) => (None, Some(id.to_string()), None),
            (MoveTarget::PartyLeader(follow), Some(leader))
                if follow.follower_epoch == request.epoch && leader != players.player =>
            {
                let Some(destination) = self.destination(leader) else {
                    return MoveOutcome::Unavailable;
                };
                (
                    Some(destination.target.replica.clone()),
                    None,
                    Some(destination),
                )
            }
            _ => return MoveOutcome::Unavailable,
        };
        let action = if destination.is_some() {
            Check::Follow
        } else {
            Check::QuickJoin
        };
        let guard = Guard {
            request,
            players,
            resolve,
            destination,
            room,
        };
        let Ok(result) = self.enqueue(id, players.player, instance, group, action, Some(guard))
        else {
            return MoveOutcome::Unavailable;
        };
        match result.await {
            Ok(Ok(())) if room.is_some() => MoveOutcome::Queued,
            Ok(Ok(())) => MoveOutcome::Arrived,
            Ok(Err(SwitchError::Full)) => MoveOutcome::Full,
            Ok(Err(SwitchError::Stale)) | Err(_) => MoveOutcome::Stale,
            Ok(Err(_)) => MoveOutcome::Unavailable,
        }
    }

    /// Stop new registrations and return the players still on this listener.
    /// Call again to cover any sessions that were preparing during the first
    /// pass. Unconfirmed or busy players may finish before a migration retry.
    pub fn start_drain(&self) -> Vec<Uuid> {
        let mut sessions = self.sessions();
        sessions.draining = true;
        sessions.active.keys().copied().collect()
    }

    /// Request a planned move of this exact confirmed session. Only use
    /// `capable` for native clients known to support Transfer. Others receive
    /// a reconnect notice. Success means sent, never proof of arrival.
    pub async fn migrate(
        &self,
        player: Uuid,
        destination: InstanceId,
        capable: bool,
    ) -> Result<(), SwitchError> {
        let (reply, result) = oneshot::channel();
        {
            let sessions = self.sessions();
            let entry = sessions.active.get(&player).ok_or(SwitchError::Offline)?;
            if !entry.confirmed {
                return Err(SwitchError::Busy);
            }
            let (_, epoch) = entry.identity.ok_or(SwitchError::Denied)?;
            entry
                .send
                .try_send(Request {
                    drain_source: None,
                    avoid: Vec::new(),
                    migration: Some(Migration {
                        destination,
                        epoch,
                        capable,
                    }),
                    follow: None,
                    id: RequestId::generate(),
                    action: Check::Transfer,
                    instance: None,
                    group: None,
                    guard: None,
                    reply,
                })
                .map_err(|error| match error {
                    mpsc::error::TrySendError::Full(_) => SwitchError::Busy,
                    mpsc::error::TrySendError::Closed(_) => SwitchError::Offline,
                })?;
        }
        result.await.map_err(|_| SwitchError::Offline)?
    }

    /// Wait until the target sends its play login, or until the move fails.
    /// Dropping the caller does not cancel an already submitted move.
    pub async fn switch(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        self.request(player, replica, Check::Transfer).await
    }

    /// Move a staff character for an observation the control plane approved.
    pub(crate) async fn observe(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        self.request(player, replica, Check::StaffTransfer).await
    }

    /// Direct join from the player's current server or the waiting room.
    pub async fn quick_join(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        self.request(player, replica, Check::QuickJoin).await
    }

    /// Move an individual party member after the host authorizes the party move.
    pub async fn party_move(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        self.request(player, replica, Check::PartyMove).await
    }

    /// Move a follower after the host resolves and authorizes the destination.
    pub async fn follow(&self, player: Uuid, replica: &str) -> Result<(), SwitchError> {
        self.request(player, replica, Check::Follow).await
    }

    async fn request(&self, player: Uuid, replica: &str, action: Check) -> Result<(), SwitchError> {
        self.submit(player, replica, action)?
            .await
            .map_err(|_| SwitchError::Offline)?
    }

    /// Last confirmed registry reference and epoch on this listener.
    /// Callers must authorize access to session data separately.
    pub fn identity(&self, player: Uuid) -> Option<(PlayerRef, SessionEpoch)> {
        self.sessions().active.get(&player)?.identity
    }

    fn submit(
        &self,
        player: Uuid,
        replica: &str,
        action: Check,
    ) -> Result<oneshot::Receiver<Result<(), SwitchError>>, SwitchError> {
        if replica.is_empty() || replica.len() > 128 {
            return Err(SwitchError::Unavailable);
        }
        self.enqueue(
            RequestId::generate(),
            player,
            Some(replica.into()),
            None,
            action,
            None,
        )
    }

    fn enqueue(
        &self,
        id: RequestId,
        player: Uuid,
        instance: Option<String>,
        group: Option<String>,
        action: Check,
        guard: Option<Guard>,
    ) -> Result<oneshot::Receiver<Result<(), SwitchError>>, SwitchError> {
        let (reply, result) = oneshot::channel();
        let sessions = self.sessions();
        let entry = sessions.active.get(&player).ok_or(SwitchError::Offline)?;
        if guard.as_ref().is_some_and(|g| g.room.is_some()) && !entry.confirmed {
            return Err(SwitchError::Busy);
        }
        entry
            .send
            .try_send(Request {
                drain_source: None,
                avoid: Vec::new(),
                migration: None,
                follow: None,
                id,
                action,
                instance,
                group,
                guard,
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => SwitchError::Busy,
                mpsc::error::TrySendError::Closed(_) => SwitchError::Offline,
            })?;
        Ok(result)
    }

    /// Consume only the proxy's own unsigned commands. Never block the
    /// caller's relay waiting for a request addressed to that same relay.
    pub(crate) fn command(&self, player: Uuid, staff: bool, command: &str) -> Option<&'static str> {
        let mut words = command.split_ascii_whitespace();
        let verb = words.next()?;
        if !matches!(verb, "server" | "send") {
            return None;
        }
        if !staff {
            return Some("Access denied");
        }
        let target = if verb == "send" {
            let Some(name) = words.next() else {
                return Some("Use /send <player> <replica>");
            };
            let target = self
                .sessions()
                .active
                .iter()
                .find_map(|(&id, entry)| entry.name.eq_ignore_ascii_case(name).then_some(id));
            let Some(id) = target else {
                return Some("Player unavailable");
            };
            id
        } else {
            player
        };
        let (Some(replica), None) = (words.next(), words.next()) else {
            return Some("Use /server <replica> or /send <player> <replica>");
        };
        Some(
            if self.submit(target, replica, Check::StaffTransfer).is_ok() {
                "Switch requested"
            } else {
                "Switch unavailable"
            },
        )
    }

    /// Register a new login. A player whose client reconnects at once can be
    /// faster than the end of their own old session, so wait `patience` for
    /// it. One profile never has two sessions. The time spent here is added to
    /// `deadline`, because the later steps of a login count on theirs.
    pub(crate) async fn admit(
        &self,
        profile: &Profile,
        patience: Duration,
        deadline: &watch::Sender<tokio::time::Instant>,
    ) -> Result<Registration, ProxyError> {
        let (started, planned) = (Instant::now(), *deadline.borrow());
        deadline.send_replace(planned + patience);
        let admitted = async {
            loop {
                let ending = self
                    .sessions()
                    .active
                    .get(&profile.id)
                    .map(|entry| entry.fence.subscribe());
                if let Some(mut ending) = ending {
                    // The channel closes when the old session unregisters.
                    while ending.changed().await.is_ok() {}
                }
                match self.register(profile) {
                    // Another login of this profile was faster.
                    Err(_) if !self.sessions().draining => {}
                    result => return result,
                }
            }
        };
        let result = timeout(patience, admitted).await.unwrap_or_else(|_| {
            Err(ProxyError::Refused(
                "Your previous connection is still open. Wait a moment and reconnect.".into(),
            ))
        });
        deadline.send_replace(planned + started.elapsed());
        result
    }

    pub(crate) fn register(&self, profile: &Profile) -> Result<Registration, ProxyError> {
        let (fence, stale) = tokio::sync::watch::channel(false);
        let (send, requests) = mpsc::channel(1);
        let (inbox, notifications) = mpsc::channel(1);
        let (mail, messages) = mpsc::channel(8);
        let mut sessions = self.sessions();
        if sessions.draining || sessions.active.contains_key(&profile.id) {
            return Err(ProxyError::Denied);
        }
        let mut reconnect = false;
        sessions.disconnected.retain(|(id, at)| {
            if at.elapsed() >= Duration::from_secs(30) {
                return false;
            }
            if *id == profile.id {
                reconnect = true;
                return false;
            }
            true
        });
        sessions.active.insert(
            profile.id,
            Entry {
                fence,
                inbox,
                confirmed: false,
                identity: None,
                name: profile.name.clone(),
                send,
                mail,
                destination: None,
                hosted: false,
            },
        );
        Ok(Registration {
            stale,
            bedrock: None,
            notifications: Some(notifications),
            messages: Some(messages),
            identity: None,
            standalone_epoch: SessionEpoch::generate(),
            owner: self.clone(),
            id: profile.id,
            requests,
            reconnect,
            confirmed: false,
        })
    }
}

pub(crate) struct Registration {
    pub(crate) bedrock: Option<Arc<crate::bedrock::Passport>>,
    pub(crate) stale: tokio::sync::watch::Receiver<bool>,
    pub(crate) notifications: Option<mpsc::Receiver<Notification>>,
    pub(crate) messages: Option<mpsc::Receiver<Mail>>,
    pub(crate) identity: Option<crate::sanctions::Identity>,
    standalone_epoch: SessionEpoch,
    owner: SwitchHandle,
    id: Uuid,
    pub(crate) requests: mpsc::Receiver<Request>,
    pub(crate) reconnect: bool,
    confirmed: bool,
}

impl Registration {
    pub(crate) fn member(&self) -> Result<Member, ProxyError> {
        match &self.identity {
            Some(identity) => identity.member(),
            None => Ok(Member {
                player: PlayerId(self.id),
                epoch: self.standalone_epoch,
                reference: None,
            }),
        }
    }

    pub(crate) fn moving(&self) {
        if let Some(entry) = self.owner.sessions().active.get_mut(&self.id) {
            entry.confirmed = false;
            entry.destination = None;
        }
    }

    /// Say whose seat the next confirmed destination holds. Call it before
    /// [`Self::confirm`], so that no inventory shows it to the wrong authority.
    pub(crate) fn located_in(&self, hosted: bool) {
        if let Some(entry) = self.owner.sessions().active.get_mut(&self.id) {
            if entry.hosted != hosted {
                entry.destination = None;
            }
            entry.hosted = hosted;
        }
    }

    pub(crate) fn confirm(&mut self, claim: Option<&Claim>) {
        self.confirmed = true;
        if let Some(entry) = self.owner.sessions().active.get_mut(&self.id) {
            entry.confirmed = true;
            entry.destination = claim.cloned().map(Arc::new);
        }
    }

    pub(crate) fn publish(&self, subject: PlayerRef, epoch: SessionEpoch) {
        if let Some(entry) = self.owner.sessions().active.get_mut(&self.id) {
            entry.identity = Some((subject, epoch));
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut sessions = self.owner.sessions();
        sessions.active.remove(&self.id);
        if self.confirmed {
            if sessions.disconnected.len() >= 4096 {
                sessions.disconnected.pop_front();
            }
            sessions.disconnected.push_back((self.id, Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::InstanceId;
    use atoll_types::social::{FollowRequest, PartyId};

    #[test]
    fn a_late_inventory_reply_cannot_end_a_move_waiting_for_its_epoch() -> anyhow::Result<()> {
        let switches = SwitchHandle::default();
        let mut session = switches.register(&Profile::offline("Visitor"))?;
        let player = PlayerId(session.id);
        let reference = PlayerRef::generate();
        let before = SessionEpoch::generate();
        let after = SessionEpoch::generate();
        session.publish(reference, before);
        session.confirm(None);
        // A report left while still confirmed. The authority then committed
        // the move and rejected that report before answering the transfer.
        session.moving();
        switches.fence(player, before);
        assert!(!*session.stale.borrow());
        session.publish(reference, after);
        session.confirm(None);
        switches.fence(player, before);
        assert!(!*session.stale.borrow());
        switches.fence(player, after);
        assert!(*session.stale.borrow());
        Ok(())
    }

    #[tokio::test]
    async fn a_menu_room_move_requires_the_confirmed_source_epoch_even_after_waiting_in_the_inbox()
    -> anyhow::Result<()> {
        let switches = SwitchHandle::default();
        let mut session = switches.register(&Profile::offline("Visitor"))?;
        let group = GroupId::generate();
        let request = MoveRequest {
            player: PlayerRef::generate(),
            epoch: SessionEpoch::generate(),
            target: MoveTarget::Group(group),
        };
        let player = session.id;
        let resolve: Arc<MoveResolver> = Arc::new(move |_| {
            Some(ResolvedPlayers {
                player,
                leader: None,
            })
        });
        let click = || {
            switches.request_transfer(
                RequestId::generate(),
                request,
                resolve.clone(),
                MenuTransfer::WaitingRoom,
            )
        };
        let source = Claim {
            placement: None,
            reservation: atoll_routing::seats::ReservationId::generate(),
            target: atoll_routing::Target {
                replica: "lobby".into(),
                generation: 1,
            },
            member: session.member()?,
            role: atoll_routing::seats::Role::Participant,
            expires_at: atoll_types::Timestamp::now(),
        };
        session.confirm(Some(&source));
        session.publish(request.player, request.epoch);
        let (outcome, ()) = tokio::join!(click(), async {
            let directed = session.requests.recv().await.unwrap();
            assert_eq!(directed.room(), Some(group));
            assert_eq!(directed.check(&switches, None), Ok(()));
            // A second move has taken the socket. A new click must not
            // wait for it to finish and then act on the replacement.
            session.moving();
            assert_eq!(click().await, MoveOutcome::Unavailable);
            assert!(session.requests.try_recv().is_err());
            session.publish(request.player, SessionEpoch::generate());
            session.confirm(Some(&source));
            let result = directed.check(&switches, None);
            assert_eq!(result, Err(SwitchError::Stale));
            let _ = directed.reply.send(result);
        });
        assert_eq!(outcome, MoveOutcome::Stale);
        Ok(())
    }

    #[tokio::test]
    async fn the_way_to_the_lobby_is_that_of_a_closed_server() -> anyhow::Result<()> {
        let switches = SwitchHandle::default();
        assert!(matches!(
            switches.enter_lobby(Uuid::nil()),
            Err(SwitchError::Offline)
        ));
        let mut session = switches.register(&Profile::offline("Visitor"))?;
        assert!(!switches.settled(session.id));
        let _answer = switches.enter_lobby(session.id)?;
        // A second one waits for the first.
        assert!(matches!(
            switches.enter_lobby(session.id),
            Err(SwitchError::Busy)
        ));
        let request = session.requests.recv().await.unwrap();
        assert!(request.asked() && request.room().is_none());
        let start = RouteRequest {
            host: "play.example".into(),
            purpose: Purpose::StaffMove,
            permissions: vec!["vip".into()],
            ..RouteRequest::default()
        };
        let mut route = start.clone();
        assert_eq!(request.apply(&mut route), Check::Fallback);
        assert_eq!(route, start.fallback());
        Ok(())
    }

    #[tokio::test]
    async fn a_replica_name_cannot_impersonate_a_different_managed_instance()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let mut session = handle.register(&Profile::offline("Visitor"))?;
        let players = ResolvedPlayers {
            player: session.id,
            leader: None,
        };
        let expected = InstanceId::generate();
        let request = MoveRequest {
            player: PlayerRef::generate(),
            epoch: SessionEpoch::generate(),
            target: MoveTarget::Instance(expected),
        };
        let mut backend = Backend::ready(
            &expected.to_string(),
            1,
            (std::net::Ipv4Addr::LOCALHOST, 25566).into(),
            5,
        );
        let (outcome, check) = tokio::join!(
            handle.request_move(request, Arc::new(move |_| Some(players))),
            async {
                let directed = session.requests.recv().await.ok_or("move missing")?;
                directed.check(&handle, Some(&backend))?;
                backend.instance = Some(expected);
                directed.check(&handle, Some(&backend))?;
                backend.instance = Some(InstanceId::generate());
                let result = directed.check(&handle, Some(&backend));
                assert_eq!(result, Err(SwitchError::Unavailable));
                let _ = directed.reply.send(result);
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        );
        check?;
        assert_eq!(outcome, MoveOutcome::Unavailable);
        Ok(())
    }

    #[tokio::test]
    async fn hidden_or_moving_leaders_never_expose_a_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let mut follower = handle.register(&Profile::offline("Follower"))?;
        let mut leader = handle.register(&Profile::offline("Leader"))?;
        let players = ResolvedPlayers {
            player: follower.id,
            leader: Some(leader.id),
        };
        let epoch = SessionEpoch::generate();
        let request = MoveRequest {
            player: PlayerRef::generate(),
            epoch,
            target: MoveTarget::PartyLeader(FollowRequest {
                follower_epoch: epoch,
                leader: PlayerRef::generate(),
                party: PartyId::generate(),
                membership_revision: 1,
                leader_epoch: SessionEpoch::generate(),
            }),
        };
        let backend = Backend::ready("lobby", 1, (std::net::Ipv4Addr::LOCALHOST, 25566).into(), 5);
        let claim = Claim {
            placement: None,
            reservation: atoll_routing::seats::ReservationId::generate(),
            target: backend.candidate().target(),
            member: leader.member()?,
            role: atoll_routing::seats::Role::Participant,
            expires_at: atoll_types::Timestamp::now(),
        };
        leader.confirm(Some(&claim));
        assert_eq!(
            handle.request_move(request, Arc::new(|_| None)).await,
            MoveOutcome::Unavailable
        );
        assert!(follower.requests.try_recv().is_err());
        let (outcome, check) = tokio::join!(
            handle.request_move(request, Arc::new(move |_| Some(players))),
            async {
                let directed = follower.requests.recv().await.ok_or("move missing")?;
                let mut route = RouteRequest::default();
                assert_eq!(directed.apply(&mut route), Check::Follow);
                assert_eq!(route.instance.as_deref(), Some("lobby"));
                assert_eq!(route.purpose, Purpose::Follow);
                directed.check(&handle, Some(&backend))?;
                follower.publish(request.player, SessionEpoch::generate());
                assert_eq!(
                    directed.check(&handle, Some(&backend)),
                    Err(SwitchError::Stale)
                );
                follower.publish(request.player, request.epoch);
                leader.moving();
                assert_eq!(
                    directed.check(&handle, Some(&backend)),
                    Err(SwitchError::Unavailable)
                );
                // Even a return to the same generation invalidates this lookup.
                leader.confirm(Some(&claim));
                let result = directed.check(&handle, Some(&backend));
                let _ = directed.reply.send(result);
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        );
        check?;
        assert_eq!(outcome, MoveOutcome::Stale);
        Ok(())
    }

    #[tokio::test]
    async fn told_messages_are_bounded_and_end_with_the_session()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let profile = Profile::offline("Visitor");
        assert!(!handle.tell(profile.id, "nobody".to_owned()));
        let mut session = handle.register(&profile)?;
        for n in 0..8 {
            assert!(handle.tell(profile.id, n.to_string()));
        }
        assert!(!handle.tell(profile.id, "too many".to_owned()));
        let messages = session.messages.as_mut().ok_or("no inbox")?;
        assert!(matches!(messages.recv().await, Some(Mail::Text(text)) if text.read("en") == "0"));
        assert!(handle.tell(profile.id, "next".to_owned()));
        drop(session);
        assert!(!handle.tell(profile.id, "gone".to_owned()));
        Ok(())
    }

    #[tokio::test]
    async fn waiting_for_the_old_session_costs_a_login_no_time()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let profile = Profile::offline("Visitor");
        let old = handle.register(&profile)?;
        let started = tokio::time::Instant::now();
        let held = Duration::from_millis(100);
        // The login limit ends before the old session does.
        let limit = started + held / 2;
        let deadline = watch::Sender::new(limit);
        let login = handle.admit(&profile, Duration::from_secs(60), &deadline);
        let (admitted, ()) = tokio::join!(crate::within(&deadline, login), async {
            tokio::time::sleep(held).await;
            drop(old);
        });
        admitted??;
        let extended = *deadline.borrow() - limit;
        assert!(extended >= held && extended <= started.elapsed());
        Ok(())
    }

    #[test]
    fn reconnect_requires_a_previously_confirmed_session() -> Result<(), ProxyError> {
        let handle = SwitchHandle::default();
        let profile = Profile::offline("Visitor");
        drop(handle.register(&profile)?);
        let mut first = handle.register(&profile)?;
        assert!(!first.reconnect);
        first.confirm(None);
        drop(first);
        assert!(handle.register(&profile)?.reconnect);
        Ok(())
    }

    #[tokio::test]
    async fn staff_commands_are_scoped_bounded_and_fenced_by_registration()
    -> Result<(), Box<dyn std::error::Error>> {
        let handle = SwitchHandle::default();
        let profile = Profile::offline("Visitor");
        let mut session = handle.register(&profile)?;
        let staff = Profile::offline("Staff");
        assert!(handle.register(&profile).is_err());
        assert_eq!(
            handle.command(staff.id, false, "send Visitor game"),
            Some("Access denied")
        );
        assert!(session.requests.try_recv().is_err());
        assert_eq!(
            handle.command(staff.id, true, "send visitor game"),
            Some("Switch requested")
        );
        assert!(matches!(
            handle.submit(profile.id, "other", Check::Transfer),
            Err(SwitchError::Busy)
        ));
        let directed = session.requests.recv().await.ok_or("no move")?;
        let mut route = RouteRequest::default();
        assert_eq!(directed.apply(&mut route), Check::StaffTransfer);
        assert_eq!(route.purpose, Purpose::StaffMove);
        assert_eq!(route.instance.as_deref(), Some("game"));
        for (action, purpose) in [
            (Check::Transfer, Purpose::StaffMove),
            (Check::QuickJoin, Purpose::QuickJoin),
            (Check::PartyMove, Purpose::PartyMove),
            (Check::Follow, Purpose::Follow),
        ] {
            let _result = handle.submit(profile.id, "game", action.clone())?;
            let request = session.requests.recv().await.ok_or("no directed move")?;
            assert_eq!(request.apply(&mut route), action);
            assert_eq!(route.purpose, purpose);
        }
        let reply = handle.submit(profile.id, "lobby", Check::Transfer)?;
        drop(session);
        let mut newer = handle.register(&profile)?;
        assert!(reply.await.is_err());
        assert!(newer.requests.try_recv().is_err());
        assert!(handle.command(profile.id, false, "list").is_none());
        Ok(())
    }
}
