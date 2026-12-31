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
//! | `observe.link` | `moderation.observe` | none |
//!
//! `players.sessions` adds the session epoch, proxy, world and the three
//! confirmation times to each directory row. Without it a row shows only the
//! name, server and how long the player has been online.

use std::time::Duration;

use atoll_moderation::observe::{self, Effect, Mode, Observation, Signal, Stage};
use atoll_ops::{
    Context, Mutation, Operation, Preview, ReadOperation, RegistrationError, Registry, Risk,
};
use atoll_store::{ReadTransaction, Snapshot, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, InstanceId, NetworkId, OperationId, PlayerId, Timestamp,
    players::{PlayerRef, Session, SessionEpoch, SessionTarget},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    LIVE, PROFILES, REFERENCES, STAFF_LINKS, Subject, links, missing,
    operations::{self, network},
    random, resolve, sessions, with_current_session,
};
use crate::{
    Authenticator, Service, conflict, credentials::privacy::StaffSession, denied, forbidden,
};

/// Outbox topic written on every login, transfer and disconnect of a person the
/// directory shows, and when staff conceal somebody or end that. Carries the
/// network only, never a player, so a subscriber learns just "refresh".
pub const DIRECTORY_TOPIC: &str = "player.directory.changed";
/// Operation name of the directory, also its live subscription.
pub const DIRECTORY: &str = "player.directory";
const SESSIONS_GRANT: &str = "players.sessions";
const OBSERVE_GRANT: &str = "moderation.observe";

/// One link code per staff account: unused, or offered to the character that
/// typed it and waiting for that player's confirmation.
pub(super) const STAFF_CODES: Table<AccountId, StaffCode> = Table::new("players.staff_codes", 1);
const CODE_LIFETIME: Duration = Duration::from_secs(300);
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_LEN: usize = 12;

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
    /// Edition of this connection, discarded when the player leaves.
    edition: atoll_types::players::Edition,
    reference: PlayerRef,
    name: String,
    /// Somebody else has this name now. The person gets their new one when
    /// they connect again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    former_name: bool,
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
    /// Matching Bedrock players, including those beyond the limit.
    bedrock: u32,
    as_of: Timestamp,
    // A session filter can reveal information even when it matches no row.
    #[serde(skip)]
    sessions: bool,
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
    fn read_grants(output: &Directory) -> &'static [&'static str] {
        if output.sessions {
            &[SESSIONS_GRANT]
        } else {
            &[]
        }
    }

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
            live.push((subject, row.value.session, row.value.edition));
        }
        Ok(())
    })?;
    let mut players = Vec::new();
    let as_of = Timestamp::now();
    for (subject, session, edition) in live {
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
            || !profile.visible(tx, network)?
        {
            continue;
        }
        players.push(DirectoryEntry {
            edition,
            reference: profile.reference,
            name: profile.profile.name,
            former_name: profile.former_name,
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
    let bedrock = u32::try_from(
        players
            .iter()
            .filter(|entry| entry.edition == atoll_types::players::Edition::Bedrock)
            .count(),
    )
    .unwrap_or(u32::MAX);
    players.truncate(usize::from(input.limit));
    Ok(Directory {
        players,
        total,
        bedrock,
        as_of,
        sessions,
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
            .map(|row| row.value.session.destination.backend))
    }
}

/// Resolve a verified server identity without exposing profile data to a
/// consumer. Repeat in the committing transaction to fence erasure.
pub fn reference(tx: &impl ReadTransaction, subject: Subject) -> Result<PlayerRef, ApiError> {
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
        .map(|row| row.value.session)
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
    if atoll_social::concealed(tx, subject.network, input.target.reference)?
        && !operations::finds(ctx)
    {
        return Err(missing());
    }
    if sessions::current(tx, target, input.target.epoch)?.destination != input.target.destination {
        return Err(conflict("Player session or destination changed"));
    }
    Ok((subject, staff, session))
}

impl Mutation for StartObservation {
    fn related_grants(_: &Start, _: &impl ReadTransaction) -> Result<Vec<String>, ApiError> {
        Ok(vec![SESSIONS_GRANT.into()])
    }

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

#[derive(Serialize, Deserialize)]
pub(super) struct StaffCode {
    network: NetworkId,
    verifier: [u8; 32],
    staff: StaffSession,
    pub(super) expires_at: Timestamp,
    /// The character that typed the code. The code is used up from then on.
    #[serde(default)]
    pub(super) offer: Option<Subject>,
}

fn verifier(code: &str) -> [u8; 32] {
    blake3::derive_key("atoll staff character link v1", code.as_bytes())
}

/// Single-use code for the staff member's own character.
#[derive(Serialize, JsonSchema)]
struct LinkCode {
    /// Type this in the game chat while connected with that character.
    command: String,
    expires_at: Timestamp,
}

/// Builders need their character linked for `/build`, but not the right to
/// observe players. So the same code has a second name and grant.
struct LinkCharacter<const BUILDER: bool>;

impl<const BUILDER: bool> Operation for LinkCharacter<BUILDER> {
    type Input = Empty;
    type Output = LinkCode;
    const NAME: &'static str = if BUILDER {
        "build.link"
    } else {
        "observe.link"
    };
    const SUMMARY: &'static str = "Create a code that links your staff character";
    const DESCRIPTION: &'static str = "Returns a command to type in the game with your own character. From then on your account can move that character and change its game mode, and the character acts for your account: whoever plays it opens build projects and edits them with your rights. The game names your account and what the link means, and asks the player to confirm. A character that was linked before links meant this needs a new code and confirmation before it can build. The code works once, for five minutes, and replaces an earlier one. Requires your own signed-in staff session.";
    const CAPABILITY: &'static str = if BUILDER { "maps.write" } else { OBSERVE_GRANT };
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = false;
}

// Only the account's own interactive session may vouch for its character.
fn link_owner(
    tx: &impl ReadTransaction,
    ctx: &Context,
) -> Result<(NetworkId, AccountId, StaffSession), ApiError> {
    let network = network(ctx)?;
    let account: AccountId = ctx.principal.id.parse().map_err(|_| forbidden())?;
    let staff = StaffSession::new(&ctx.principal)?;
    staff.check(tx, account)?;
    // An older link lets the character only observe. Its owner can confirm it
    // again with the same character.
    if tx.get(STAFF_LINKS, &account)?.is_some() && links::acts(tx, account)? {
        return Err(conflict("Your account already has a linked character"));
    }
    Ok((network, account, staff))
}

impl<const BUILDER: bool> Mutation for LinkCharacter<BUILDER> {
    const ONE_TIME_OUTPUT: bool = true;

    fn preview(
        &self,
        ctx: &Context,
        _: &Empty,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let (_, account, _) = link_owner(tx, ctx)?;
        let version = tx.get(STAFF_CODES, &account)?.map_or(0, |row| row.version);
        Ok(crate::preview(
            account,
            json!(version),
            json!({"link": "own staff character"}),
        ))
    }

    fn apply(&self, ctx: &Context, _: Empty, tx: &mut WriteTx) -> Result<LinkCode, ApiError> {
        let (network, account, staff) = link_owner(tx, ctx)?;
        let code: String = random::<CODE_LEN>()?
            .iter()
            .map(|byte| char::from(ALPHABET[usize::from(byte % 32)]))
            .collect();
        let expires_at = Timestamp::now()
            .checked_add(CODE_LIFETIME)
            .ok_or_else(denied)?;
        let row = StaffCode {
            network,
            verifier: verifier(&code),
            staff,
            expires_at,
            offer: None,
        };
        tx.put(STAFF_CODES, &account, &row, None)?;
        Ok(LinkCode {
            command: format!("/link {code}"),
            expires_at,
        })
    }
}

const UNKNOWN: &str = "Unknown or expired code. Create a new one in Studio.";

// The staff account whose code or offer matches. Drops what has expired.
fn pending_code(
    tx: &mut WriteTx,
    now: Timestamp,
    wanted: impl Fn(&StaffCode) -> bool,
) -> Result<Option<(AccountId, StaffCode)>, ApiError> {
    let (mut found, mut expired) = (None, Vec::new());
    tx.visit(STAFF_CODES, |account: AccountId, row| {
        if row.value.expires_at <= now {
            expired.push(account);
        } else if wanted(&row.value) {
            found = Some((account, row.value));
        }
        Ok(())
    })?;
    for account in expired {
        tx.delete(STAFF_CODES, &account, None)?;
    }
    Ok(found)
}

/// Forget what `subject` was offered and has not confirmed.
pub(super) fn withdraw_offer(tx: &mut WriteTx, subject: Subject) -> Result<(), ApiError> {
    let mut offers = Vec::new();
    tx.visit(STAFF_CODES, |account: AccountId, row| {
        if row.value.offer == Some(subject) {
            offers.push(account);
        }
        Ok(())
    })?;
    for account in offers {
        tx.delete(STAFF_CODES, &account, None)?;
    }
    Ok(())
}

/// Redeem a code typed by the character on `subject`'s live session. Links
/// nothing yet: the player reads whose account it is and confirms.
pub(super) fn link(
    tx: &mut WriteTx,
    subject: Subject,
    code: &str,
    now: Timestamp,
) -> Result<String, ApiError> {
    let presented = verifier(&code.to_ascii_uppercase());
    let found = pending_code(tx, now, |row| {
        row.offer.is_none() && row.network == subject.network && row.verifier == presented
    })?;
    let Some((account, mut row)) = found else {
        return Ok(UNKNOWN.into());
    };
    let staff = match crate::accounts::account(tx, account) {
        Ok(row) => row.value,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(UNKNOWN.into()),
        Err(error) => return Err(error),
    };
    // One offer at a time, so the confirmation names exactly one account.
    withdraw_offer(tx, subject)?;
    row.offer = Some(subject);
    tx.put(STAFF_CODES, &account, &row, None)?;
    Ok(format!(
        "Link this character to the staff account {} ({})? That account can then move \
         this character between servers and change its game mode. This character acts \
         for the account: whoever plays it builds with its rights. Type /link confirm \
         only if the account is yours. Otherwise do nothing.",
        staff.display_name, staff.handle
    ))
}

/// The player agreed to the offer [link] showed to this character.
pub(super) fn confirm_link(
    tx: &mut WriteTx,
    subject: Subject,
    now: Timestamp,
) -> Result<String, ApiError> {
    let Some((account, row)) = pending_code(tx, now, |row| row.offer == Some(subject))? else {
        return Ok("Nothing to confirm. Type /link <code> with a code from Studio first.".into());
    };
    tx.delete(STAFF_CODES, &account, None)?;
    match links::link_staff(tx, subject, account, &row.staff, now) {
        Ok(()) => {
            super::record(tx, subject, "player.link.staff")?;
            Ok(
                "This character is now linked to your staff account. Type /link remove to undo it."
                    .into(),
            )
        }
        // The code stays consumed. Nothing was linked.
        Err(error) if error.code == ErrorCode::Conflict => {
            Ok("This character or account is already linked.".into())
        }
        Err(error) if matches!(error.code, ErrorCode::Unauthorized | ErrorCode::Forbidden) => {
            Ok("The staff session behind this code has ended. Create a new one in Studio.".into())
        }
        Err(error) => Err(error),
    }
}

/// The player removes the link of this character. Ends a running observation
/// at its next step, because the account no longer controls the character.
pub(super) fn remove_link(tx: &mut WriteTx, subject: Subject) -> Result<String, ApiError> {
    withdraw_offer(tx, subject)?;
    if !links::unlink(tx, subject, links::LOCAL_PROVIDER)? {
        return Ok("This character is not linked to a staff account.".into());
    }
    super::record(tx, subject, "player.unlink.staff")?;
    Ok("This character is no longer linked to a staff account.".into())
}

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
                .map(|row| row.value.session);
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
            (false, _) if observation.snapshot.is_some() => "observe.unrestored",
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

// A target's erasure must leave a durable restore for the observer, including
// one who is offline. The proxy derives the pending effect from the saved stage.
pub(super) fn forget_target(
    tx: &mut WriteTx,
    network: NetworkId,
    target: PlayerRef,
) -> Result<(), ApiError> {
    let now = Timestamp::now();
    for (owner, staff, mut observation) in observe::all(tx)? {
        if owner != network || observation.player != target {
            continue;
        }
        if !observation.closed() {
            let Some(player) = tx.get(REFERENCES, &(network, staff))? else {
                // There is no longer anyone to restore.
                observe::erase(tx, network, staff)?;
                continue;
            };
            let observer = Subject {
                network,
                player: player.value,
            };
            if let Some((updated, _)) = signal(tx, observer, Signal::TargetMoved, now)? {
                observation = updated;
            }
        }
        observation.player = PlayerRef::generate();
        observation.target = SessionEpoch::generate();
        observe::save(tx, network, staff, &observation)?;
    }
    Ok(())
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

// Error codes carry no player data.
fn skipped(error: &ApiError) {
    tracing::warn!(code = ?error.code, "Skipped an observation that could not be read");
}

/// Outstanding work for the proxy that holds the staff character.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Work {
    /// Staff character.
    pub staff: PlayerRef,
    /// Its game identity on the proxy.
    pub player: PlayerId,
    /// Server it is on now. The proxy itself while in transit.
    pub server: InstanceId,
    /// Observed player's game identity.
    pub target: PlayerId,
    /// Selected target session.
    pub epoch: SessionEpoch,
    /// Spectate or teleport.
    pub mode: Mode,
    /// Identifies this observation in reports about it.
    pub started: Timestamp,
    /// The previous server may be given up if it still accepts nobody.
    pub stranded: bool,
    /// Steps to carry out in order.
    pub effects: Vec<Effect>,
}

// The clock, a target that moved, a staff character that left on its own, a
// removed link or a revoked grant all end an observation without a report.
fn overdue(
    tx: &impl ReadTransaction,
    subject: Subject,
    observation: &Observation,
    staff: &Session,
    now: Timestamp,
) -> Result<Option<Signal>, ApiError> {
    if !matches!(observation.stage, Stage::Restoring { .. }) {
        if !links::staff_allows(tx, subject, OBSERVE_GRANT)? {
            return Ok(Some(Signal::Stop));
        }
        let current = resolve(tx, subject.network, observation.player)
            .ok()
            .map(|subject| tx.get(LIVE, &subject))
            .transpose()?
            .flatten()
            .is_some_and(|row| {
                row.value.session.epoch == observation.target
                    && row.value.session.destination.backend == observation.destination
            });
        if !current {
            return Ok(Some(Signal::TargetMoved));
        }
    }
    if observation.applied() && staff.destination.backend != observation.destination {
        return Ok(Some(Signal::Stop));
    }
    Ok(observation.expired(now).then_some(Signal::Tick))
}

impl Authenticator {
    /// Everything `proxy` has to do for running observations of the staff
    /// characters connected to it. Also ends observations whose stage timed
    /// out or whose target moved. Reads only while nothing is running.
    pub fn observation_work(
        &self,
        network: NetworkId,
        proxy: InstanceId,
        now: Timestamp,
    ) -> Result<Vec<Work>, ApiError> {
        // One damaged observation must not stop the others of the network.
        let (found, erased) = self.store.read(|tx| {
            let (mut found, mut erased) = (Vec::new(), Vec::new());
            for (staff, observation) in observe::running(tx, network)? {
                let subject = match resolve(tx, network, staff) {
                    Ok(subject) => subject,
                    Err(error) if error.code == ErrorCode::NotFound => {
                        erased.push(staff);
                        continue;
                    }
                    Err(error) => {
                        skipped(&error);
                        continue;
                    }
                };
                let Some(session) = tx.get(LIVE, &subject)?.map(|row| row.value.session) else {
                    continue;
                };
                if session.destination.proxy == proxy {
                    match overdue(tx, subject, &observation, &session, now) {
                        Ok(due) => found.push((staff, subject, session, observation, due)),
                        Err(error) => skipped(&error),
                    }
                }
            }
            Ok((found, erased))
        })?;
        if !erased.is_empty() {
            // Nobody is left to restore. Check again: a reference is never
            // reused, but this transaction must not trust the earlier read.
            self.store.write(|tx| {
                for staff in erased {
                    if tx.get(REFERENCES, &(network, staff))?.is_none() {
                        observe::erase(tx, network, staff)?;
                    }
                }
                Ok(())
            })?;
        }
        let mut work = Vec::new();
        for (staff, subject, session, mut observation, due) in found {
            let mut effects: Vec<_> = observation.pending().into_iter().collect();
            if let Some(due) = due {
                match self.store.write(|tx| Ok(signal(tx, subject, due, now)?)) {
                    Ok(Some((next, changed))) => {
                        observation = next;
                        effects = changed;
                    }
                    Ok(None) => continue,
                    Err(error) => {
                        skipped(&error.into());
                        continue;
                    }
                }
            }
            if effects.is_empty() {
                continue;
            }
            // A forgotten target needs no identity to restore from.
            let target = self.store.read(|tx| {
                Ok(resolve(tx, network, observation.player).map_or(subject.player, |t| t.player))
            })?;
            work.push(Work {
                staff,
                player: subject.player,
                server: session.destination.backend,
                target,
                epoch: observation.target,
                mode: observation.mode,
                started: observation.started,
                stranded: observation.stranded(now),
                effects,
            });
        }
        Ok(work)
    }

    /// The game identity behind a network-local reference. `None` for an
    /// unknown or erased player.
    pub fn player_identity(
        &self,
        network: NetworkId,
        reference: PlayerRef,
    ) -> Result<Option<PlayerId>, ApiError> {
        match self.store.read(|tx| Ok(resolve(tx, network, reference)?)) {
            Ok(subject) => Ok(Some(subject.player)),
            Err(error) => match ApiError::from(error) {
                error if error.code == ErrorCode::NotFound => Ok(None),
                error => Err(error),
            },
        }
    }

    /// Whether any observation in the network is unfinished.
    pub fn observations_running(&self, network: NetworkId) -> Result<bool, ApiError> {
        self.store
            .read(|tx| Ok(!observe::running(tx, network)?.is_empty()))
            .map_err(Into::into)
    }

    /// A report from the proxy that holds the staff character, about the
    /// observation that began at `started`. Returns the following steps. A
    /// report about another observation, or from another proxy, changes
    /// nothing.
    pub fn observation_reported(
        &self,
        network: NetworkId,
        proxy: InstanceId,
        staff: PlayerRef,
        started: Timestamp,
        report: Signal,
    ) -> Result<Vec<Effect>, ApiError> {
        if !matches!(
            report,
            Signal::Snapshot(_)
                | Signal::TransferFailed
                | Signal::Ready { .. }
                | Signal::Rejected
                | Signal::Restored
                | Signal::HomeLost
        ) {
            return Err(forbidden());
        }
        self.store
            .write(|tx| {
                let subject = resolve(tx, network, staff)?;
                let held = tx
                    .get(LIVE, &subject)?
                    .is_some_and(|row| row.value.session.destination.proxy == proxy);
                let same = observe::load(tx, network, staff)?.is_some_and(|o| o.started == started);
                if !held || !same {
                    return Ok(Vec::new());
                }
                Ok(signal(tx, subject, report, Timestamp::now())?
                    .map(|(_, effects)| effects)
                    .unwrap_or_default())
            })
            .map_err(Into::into)
    }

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
    registry.register_mutation(LinkCharacter::<false>)?;
    registry.register_mutation(LinkCharacter::<true>)?;
    registry.register_mutation(StartObservation)?;
    registry.register_mutation(StopObservation)?;
    atoll_ops::chat::register_stream::<Service>(registry)
}

#[cfg(test)]
mod tests {
    use atoll_ops::PrincipalKind;
    use atoll_store::{Storage, Store};

    use super::*;
    use crate::Scope;

    #[test]
    fn codes_and_offers_expire() {
        use crate::players::privacy;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let token = auth.login("owner", &password, "fixture").unwrap().token;
        let network = NetworkId::generate();
        let principal = auth
            .authenticate(&token, PrincipalKind::Staff, Some(Scope::Network(network)))
            .unwrap();
        let account: AccountId = principal.id.parse().unwrap();
        let subject = Subject {
            network,
            player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
        };
        let start = Timestamp::now();
        let after = |seconds| start.checked_add(Duration::from_secs(seconds)).unwrap();
        let issue = |tx: &mut WriteTx| {
            let code = StaffCode {
                network,
                verifier: verifier("ABCDEFGHJKLM"),
                staff: StaffSession::new(&principal)?,
                expires_at: after(300),
                offer: None,
            };
            tx.put(STAFF_CODES, &account, &code, None)?;
            Ok::<_, ApiError>(())
        };
        store
            .write(|tx| {
                issue(tx)?;
                assert_eq!(link(tx, subject, "ABCDEFGHJKLM", after(300))?, UNKNOWN);
                assert!(tx.get(STAFF_CODES, &account)?.is_none());
                // The confirmation does not get more time than the code.
                issue(tx)?;
                assert!(link(tx, subject, "abcdefghjklm", after(299))?.contains("Owner"));
                assert!(confirm_link(tx, subject, after(300))?.starts_with("Nothing"));
                assert!(tx.get(STAFF_LINKS, &account)?.is_none());
                // Cleanup must work when neither side ever returns.
                issue(tx)?;
                assert_eq!(privacy::preview(tx, start, after(299))?, 0);
                assert_eq!(privacy::preview(tx, start, after(300))?, 1);
                assert_eq!(privacy::retain(tx, start, after(300))?, 1);
                assert!(tx.get(STAFF_CODES, &account)?.is_none());
                issue(tx)?;
                privacy::erase_account_challenges(tx, account)?;
                assert!(tx.get(STAFF_CODES, &account)?.is_none());
                Ok(())
            })
            .unwrap();
    }
}
