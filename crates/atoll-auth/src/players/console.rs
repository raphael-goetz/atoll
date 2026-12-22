//! Live staff console: the player directory, the session locator for the chat
//! stream, and observation (spectate and teleport) of a live session.
//! See `docs/architecture/staff-console.md`.
//!
//! | Operation | Grant | Input |
//! |---|---|---|
//! | `player.directory` | `players.read` | optional `query`, `server`, `proxy`, `world`, `limit` |
//! | `observe.start` | `moderation.observe` | `target` (exact session), `mode` |
//! | `observe.stop` | `moderation.observe` | none |
//! | `observe.get` | `moderation.observe` | none |
//!
//! `players.sessions` adds the session epoch, proxy, world and the three
//! confirmation times to each directory row. Without it a row shows only the
//! name, server and how long the player has been online.

use atoll_moderation::observe::{self, Effect, Mode, Observation, Signal, Stage};
use atoll_ops::{
    Context, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
};
use atoll_store::{ReadTransaction, Snapshot, Storage, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, InstanceId, NetworkId, OperationId, Timestamp,
    players::{PlayerRef, Session, SessionTarget},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    LIVE, PROFILES, STAFF_LINKS, Subject, operations::network, resolve, sessions,
    with_current_session,
};
use crate::{Authenticator, Service, conflict, forbidden};

/// Outbox topic written on every login, transfer and disconnect. Carries the
/// network only, never a player, so a subscriber learns just "refresh".
pub const DIRECTORY_TOPIC: &str = "player.directory.changed";
/// Operation name of the directory, also its live subscription.
pub const DIRECTORY: &str = "player.directory";
const SESSIONS_GRANT: &str = "players.sessions";
const OBSERVE_GRANT: &str = "moderation.observe";

/// Directory change notification. Resolve visibility before delivery.
#[derive(Serialize, Deserialize)]
pub struct DirectoryEvent {
    /// Unique event ID.
    pub id: OperationId,
    /// Network whose directory changed.
    pub network: NetworkId,
}

pub(super) fn changed(tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
    let event = DirectoryEvent {
        id: OperationId::generate(),
        network,
    };
    tx.append(DIRECTORY_TOPIC, event)?;
    Ok(())
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DirectoryQuery {
    /// Case-insensitive part of the current name.
    #[serde(default)]
    query: Option<String>,
    /// Only players on this server.
    #[serde(default)]
    server: Option<InstanceId>,
    /// Only players on this proxy. Requires `players.sessions`.
    #[serde(default)]
    proxy: Option<InstanceId>,
    /// Only players in this world. Requires `players.sessions`.
    #[serde(default)]
    world: Option<String>,
    #[schemars(range(min = 1, max = 500))]
    limit: u16,
}

/// One online player as the caller may see them.
#[derive(Serialize, JsonSchema)]
struct DirectoryEntry {
    reference: PlayerRef,
    name: String,
    /// Current game server.
    server: InstanceId,
    online_since: Timestamp,
    /// Exact session, with proxy, world and confirmation times.
    /// Present only with `players.sessions`.
    session: Option<Session>,
    /// Staff actions this caller may start from this row. Each targets the
    /// exact session shown, so they are offered only with the session.
    actions: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
struct Directory {
    players: Vec<DirectoryEntry>,
    /// Matching players, including those beyond the limit.
    total: u32,
    as_of: Timestamp,
}

struct List;

impl Operation for List {
    type Input = DirectoryQuery;
    type Output = Directory;
    const NAME: &'static str = DIRECTORY;
    const SUMMARY: &'static str = "List online players with their current server";
    const DESCRIPTION: &'static str = "Online players of the network with name search and server, proxy and world filters. Session epochs, proxies, worlds and confirmation times need players.sessions. Subscribe for live changes.";
    const CAPABILITY: &'static str = "players.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(&self, ctx: &Context, input: DirectoryQuery) -> Result<Directory, ApiError> {
        let network = network(ctx)?;
        let sessions = ctx.principal.allows(SESSIONS_GRANT);
        let observe = sessions && ctx.principal.allows(OBSERVE_GRANT);
        if !sessions && (input.proxy.is_some() || input.world.is_some()) {
            return Err(forbidden());
        }
        if !(1..=500).contains(&input.limit) {
            return Err(ApiError::new(
                ErrorCode::InvalidInput,
                "Supply a limit from 1 to 500",
            ));
        }
        let store = ctx.service::<Service>()?.0.store.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(list(tx, network, &input, sessions, observe)?))
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
    }
}

fn list(
    tx: &Snapshot,
    network: NetworkId,
    input: &DirectoryQuery,
    sessions: bool,
    observe: bool,
) -> Result<Directory, ApiError> {
    let query = input.query.as_deref().map(str::to_lowercase);
    let mut live = Vec::new();
    tx.visit(LIVE, |subject: Subject, row| {
        if subject.network == network {
            live.push((subject, row.value));
        }
        Ok(())
    })?;
    let mut players = Vec::new();
    for (subject, session) in live {
        let Some(profile) = tx.get(PROFILES, &subject)? else {
            continue;
        };
        let profile = profile.value;
        let route = &session.destination;
        if query
            .as_deref()
            .is_some_and(|q| !profile.profile.name.to_lowercase().contains(q))
            || input.server.is_some_and(|s| s != route.backend)
            || input.proxy.is_some_and(|p| p != route.proxy)
            || input.world.as_ref().is_some_and(|w| *w != route.world)
        {
            continue;
        }
        players.push(DirectoryEntry {
            reference: profile.reference,
            name: profile.profile.name,
            server: route.backend,
            online_since: session.started_at,
            actions: if observe {
                vec!["observe.spectate".into(), "observe.teleport".into()]
            } else {
                Vec::new()
            },
            session: sessions.then_some(session),
        });
    }
    players.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.reference.cmp(&b.reference))
    });
    let total = u32::try_from(players.len()).unwrap_or(u32::MAX);
    players.truncate(usize::from(input.limit));
    Ok(Directory {
        players,
        total,
        as_of: Timestamp::now(),
    })
}

impl atoll_ops::chat::Locator for Service {
    fn backend(
        tx: &impl ReadTransaction,
        network: NetworkId,
        player: PlayerRef,
    ) -> Result<Option<InstanceId>, ApiError> {
        let subject = match resolve(tx, network, player) {
            Ok(subject) => subject,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(tx
            .get(LIVE, &subject)?
            .map(|row| row.value.destination.backend))
    }
}

fn reference(tx: &impl ReadTransaction, subject: Subject) -> Result<PlayerRef, ApiError> {
    Ok(tx
        .get(PROFILES, &subject)?
        .ok_or_else(|| conflict("Player profile missing"))?
        .value
        .reference)
}

// The linked staff character, which must be online in this network.
fn staff_character(
    tx: &impl ReadTransaction,
    ctx: &Context,
) -> Result<(Subject, PlayerRef, Session), ApiError> {
    let network = network(ctx)?;
    let account: AccountId = ctx.principal.id.parse().map_err(|_| forbidden())?;
    let unlinked = || {
        ApiError::new(
            ErrorCode::Conflict,
            "Link a staff character in this network first",
        )
    };
    let (subject, _) = tx.get(STAFF_LINKS, &account)?.ok_or_else(unlinked)?.value;
    if subject.network != network {
        return Err(unlinked());
    }
    let session = tx
        .get(LIVE, &subject)?
        .map(|row| row.value)
        .ok_or_else(|| ApiError::new(ErrorCode::Conflict, "Your staff character must be online"))?;
    Ok((subject, reference(tx, subject)?, session))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Start {
    /// The exact session shown in the directory. A replaced session refuses.
    target: SessionTarget,
    mode: Mode,
}

/// Current observation of the calling staff member.
#[derive(Serialize, JsonSchema)]
struct View {
    mode: Mode,
    player: PlayerRef,
    stage: Stage,
    destination: InstanceId,
    started: Timestamp,
    /// The camera or position currently differs from the snapshot.
    applied: bool,
}

impl From<&Observation> for View {
    fn from(o: &Observation) -> Self {
        Self {
            mode: o.mode,
            player: o.player,
            stage: o.stage.clone(),
            destination: o.destination,
            started: o.started,
            applied: o.applied(),
        }
    }
}

struct StartObservation;

impl Operation for StartObservation {
    type Input = Start;
    type Output = View;
    const NAME: &'static str = "observe.start";
    const SUMMARY: &'static str = "Spectate or teleport to a player's exact live session";
    const DESCRIPTION: &'static str = "Requires a linked, online staff character and the target session shown to you. Applying only requests the observation: the camera changes and success is reported after the destination server acknowledged. Every exit restores your previous location, game mode, camera and visibility.";
    const CAPABILITY: &'static str = OBSERVE_GRANT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

fn start_checks(
    tx: &impl ReadTransaction,
    ctx: &Context,
    input: &Start,
) -> Result<(Subject, PlayerRef, Session), ApiError> {
    if !ctx.principal.allows(SESSIONS_GRANT) {
        return Err(forbidden());
    }
    let (subject, staff, session) = staff_character(tx, ctx)?;
    if input.target.reference == staff {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "You cannot observe your own character",
        ));
    }
    if observe::load(tx, subject.network, staff)?.is_some_and(|o| !o.closed()) {
        return Err(conflict("Stop the current observation first"));
    }
    let target = resolve(tx, subject.network, input.target.reference)?;
    if sessions::current(tx, target, input.target.epoch)?.destination != input.target.destination {
        return Err(conflict("Player session or destination changed"));
    }
    Ok((subject, staff, session))
}

impl Mutation for StartObservation {
    fn preview(
        &self,
        ctx: &Context,
        input: &Start,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, _, session) = start_checks(tx, ctx, input)?;
        Ok(crate::preview(
            input.target.reference,
            json!([input.target.epoch, session.epoch]),
            json!({
                "mode": input.mode,
                "target_server": input.target.destination.backend,
                "target_world": input.target.destination.world,
                "your_server": session.destination.backend,
                "transfer": session.destination.backend != input.target.destination.backend,
            }),
        ))
    }

    fn apply(&self, ctx: &Context, input: Start, tx: &mut WriteTx) -> Result<View, ApiError> {
        let (subject, staff, session) = start_checks(tx, ctx, &input)?;
        with_current_session(tx, ctx, &input.target, |tx| {
            let (observation, _) = Observation::start(
                input.mode,
                input.target.reference,
                session.destination.backend,
                input.target.epoch,
                input.target.destination.backend,
                Timestamp::now(),
            );
            observe::save(tx, subject.network, staff, &observation)?;
            Ok(View::from(&observation))
        })
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

struct StopObservation;

impl Operation for StopObservation {
    type Input = Empty;
    type Output = View;
    const NAME: &'static str = "observe.stop";
    const SUMMARY: &'static str = "End your observation and restore your staff character";
    const DESCRIPTION: &'static str = "Restores the location, game mode, camera and visibility saved before the observation started.";
    const CAPABILITY: &'static str = OBSERVE_GRANT;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

fn current(
    tx: &impl ReadTransaction,
    ctx: &Context,
) -> Result<(NetworkId, PlayerRef, Observation), ApiError> {
    let network = network(ctx)?;
    let account: AccountId = ctx.principal.id.parse().map_err(|_| forbidden())?;
    let none = || ApiError::new(ErrorCode::NotFound, "No observation");
    let (subject, _) = tx.get(STAFF_LINKS, &account)?.ok_or_else(none)?.value;
    if subject.network != network {
        return Err(none());
    }
    let staff = reference(tx, subject)?;
    let observation = observe::load(tx, network, staff)?.ok_or_else(none)?;
    Ok((network, staff, observation))
}

impl Mutation for StopObservation {
    fn preview(
        &self,
        ctx: &Context,
        _: &Empty,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, staff, observation) = current(tx, ctx)?;
        Ok(crate::preview(
            staff,
            json!(observation.since.to_string()),
            json!({"stage": observation.stage}),
        ))
    }

    fn apply(&self, ctx: &Context, _: Empty, tx: &mut WriteTx) -> Result<View, ApiError> {
        let (network, staff, mut observation) = current(tx, ctx)?;
        observation.step(Signal::Stop, Timestamp::now());
        observe::save(tx, network, staff, &observation)?;
        Ok(View::from(&observation))
    }
}

struct GetObservation;

impl Operation for GetObservation {
    type Input = Empty;
    type Output = Option<View>;
    const NAME: &'static str = "observe.get";
    const SUMMARY: &'static str = "Show your current or last observation";
    const DESCRIPTION: &'static str = "Stage of your observation. Success means stage active, never before the destination acknowledged.";
    const CAPABILITY: &'static str = OBSERVE_GRANT;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for GetObservation {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<Option<View>, ApiError> {
        let store = ctx.service::<Service>()?.0.store.clone();
        let ctx = ctx.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| match current(tx, &ctx) {
                    Ok((_, _, observation)) => Ok(Some(View::from(&observation))),
                    Err(error) if error.code == ErrorCode::NotFound => Ok(None),
                    Err(error) => Err(error.into()),
                })
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
    }
}

// Translate one trusted signal for a staff character, checking the target's
// live session at the acknowledgement, and audit how the observation ended.
fn signal(
    tx: &mut WriteTx,
    subject: Subject,
    signal: Signal,
    now: Timestamp,
) -> Result<Option<(Observation, Vec<Effect>)>, ApiError> {
    let staff = reference(tx, subject)?;
    let Some(mut observation) = observe::load(tx, subject.network, staff)? else {
        return Ok(None);
    };
    if observation.closed() {
        return Ok(None);
    }
    let signal = match signal {
        Signal::Ready { server, target } => {
            let live = resolve(tx, subject.network, observation.player)
                .ok()
                .and_then(|player| tx.get(LIVE, &player).ok().flatten())
                .map(|row| row.value);
            match live {
                Some(session)
                    if session.epoch == target && session.destination.backend == server =>
                {
                    Signal::Ready { server, target }
                }
                _ => Signal::TargetMoved,
            }
        }
        other => other,
    };
    let effects = observation.step(signal, now);
    if let Stage::Closed { outcome, restored } = observation.stage {
        let name = match (restored, outcome) {
            (false, _) => "observe.cancelled",
            (true, observe::Outcome::Ended) => "observe.restored",
            (true, _) => "observe.interrupted",
        };
        super::audit_proxy(tx, subject, name)?;
    }
    observe::save(tx, subject.network, staff, &observation)?;
    Ok(Some((observation, effects)))
}

// Session hooks, in the session change's transaction: the staff character
// left or came back, or the proxy completed its transfer.
pub(super) fn disconnected(tx: &mut WriteTx, subject: Subject) -> Result<(), ApiError> {
    signal(tx, subject, Signal::Disconnected, Timestamp::now()).map(drop)
}

pub(super) fn arrived(
    tx: &mut WriteTx,
    subject: Subject,
    server: InstanceId,
    reconnect: bool,
) -> Result<(), ApiError> {
    let event = if reconnect {
        Signal::Reconnected { server }
    } else {
        Signal::Transferred { server }
    };
    signal(tx, subject, event, Timestamp::now()).map(drop)
}

impl Authenticator {
    /// Report a trusted server observation for a staff character: snapshot
    /// captured, destination ready or refused, snapshot restored. Returns
    /// the resulting observation and the work for the host, or none when
    /// the character has no running observation. A ready report for a
    /// target whose session changed ends the observation and restores.
    pub fn observation_report(
        &self,
        network: NetworkId,
        staff: PlayerRef,
        report: Signal,
    ) -> Result<Option<(Observation, Vec<Effect>)>, ApiError> {
        self.store
            .write(|tx| {
                let subject = resolve(tx, network, staff)?;
                Ok(signal(tx, subject, report, Timestamp::now())?)
            })
            .map_err(Into::into)
    }

    /// The staff character's current or last observation, for a host that
    /// carries out [Observation::pending] after a restart or a session hook.
    pub fn observation(
        &self,
        network: NetworkId,
        staff: PlayerRef,
    ) -> Result<Option<Observation>, ApiError> {
        self.store
            .read(|tx| Ok(observe::load(tx, network, staff)?))
            .map_err(Into::into)
    }

    /// Advance timeouts of every running observation of online staff
    /// characters in a network, on the control plane's clock `now`.
    pub fn observation_tick(
        &self,
        network: NetworkId,
        now: Timestamp,
    ) -> Result<Vec<(PlayerRef, Vec<Effect>)>, ApiError> {
        self.store
            .write(|tx| {
                let mut running = Vec::new();
                tx.visit(LIVE, |subject: Subject, _| {
                    if subject.network == network {
                        running.push(subject);
                    }
                    Ok(())
                })?;
                let mut work = Vec::new();
                for subject in running {
                    if let Some((_, effects)) = signal(tx, subject, Signal::Tick, now)?
                        && !effects.is_empty()
                    {
                        work.push((reference(tx, subject)?, effects));
                    }
                }
                Ok(work)
            })
            .map_err(Into::into)
    }
}

pub(super) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(List)?;
    registry.register_read(GetObservation)?;
    registry.register_mutation(StartObservation)?;
    registry.register_mutation(StopObservation)?;
    atoll_ops::chat::register_stream::<Service>(registry)
}
