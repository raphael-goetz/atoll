//! Network-scoped Minecraft identities. Proxy entry points trust the host's
//! verified login. Staff queries and link changes go through the registry.
//! Neither game handles nor external account sessions carry staff grants.
//!
//! # Host integration
//!
//! Authenticate the staff session with [crate::Scope::Network]. The principal
//! supplies the network, so callers cannot choose it in the operation payload.
//! Use a fresh request context for each operation phase.
//!
//! | Operation | Grant | Input |
//! |---|---|---|
//! | `player.list` | `players.read` | Optional name `prefix`, `limit` and `cursor` for retained visits, or one `reference` |
//! | `player.lookup` | `players.read` | Current `name`, returns only a [PlayerRef] |
//! | `player.resolve` | `players.identity` | One of `name`, `reference` or `player` (UUID) |
//! | `player.history` | `players.identity` | `reference` |
//! | `player.sessions` | `players.sessions` | `reference` |
//! | `player.link.start` | `players.links` | `reference`, `provider` |
//! | `player.link.confirm` | `players.links` | `reference`, `confirmation`, `accept` |
//! | `player.unlink` | `players.links` | `reference`, `provider` and interactive staff approval |
//!
//! Keep the [PlayerSession] returned by [Authenticator::player_login] on the
//! authenticated connection. Replace it on every transfer. An epoch is public
//! to staff with session access and cannot serve as proof of account control.
//!
//! 1. Install an [ExternalVerifier]. Attach the result of [Authenticator::verify_external]
//!    to the start context with [Context::with_service]. Use the same proof at
//!    plan and apply. Deliver the single-use result privately to the player.
//! 2. On their in-game response, attach [PlayerSession::link_decision] to the
//!    confirmation context for both phases. A refusal consumes the challenge.
//!    A transfer, disconnect or five-minute deadline invalidates it.
//! 3. For an external login, verify a fresh assertion **after** the link exists.
//!    Exchange it via [Authenticator::linked_session] and recheck the handle with
//!    [Authenticator::linked_context] for each request.
//!
//! Discord does not use this exchange. Its two proofs are a code from the game
//! and a signed interaction, see [discord].
//!
//! Declare new persistent player data in the table inventory below and register
//! its handlers with [privacy::PrivacyRegistry]. The host privacy job owns
//! requester verification, retention cutoffs and the surrounding audited write.

pub mod console;
pub mod discord;
mod door;
pub mod game;
mod insights;
mod links;
mod list;
pub mod menus;
mod operations;
pub mod play;
pub mod privacy;
mod sessions;
pub(crate) mod visits;

use std::collections::{BTreeMap, BTreeSet};

use atoll_ops::{
    Context, Mode, Principal, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRequest, AuditRow, Outcome},
};
use atoll_store::{ReadTransaction, Storage, Table, WriteTransaction, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, OperationId, PlayerId, Timestamp,
    players::{
        AccountLink, ExternalAccount, IdentityHistory, LinkId, Period, PlayerRef, Profile, Session,
    },
};
use serde::{Deserialize, Serialize};

use crate::{Authenticator, audit, conflict, invalid};

use links::Pending;
pub use links::{ExternalVerifier, LinkDecision, LinkedSession, VerifiedExternal};
pub(crate) use links::{has_character, unlink_staff};
pub(super) fn register(
    registry: &mut atoll_ops::Registry,
) -> Result<(), atoll_ops::RegistrationError> {
    operations::register(registry)?;
    console::register(registry)?;
    discord::register(registry)?;
    door::register(registry)?;
    menus::register(registry)
}
pub use door::{Arrival, Refusal};
pub use sessions::{
    LoginAttempt, PlayerSession, PresenceComponent, recover_edge_sessions, with_current_session,
};

/// Storage identity. A native Minecraft UUID is unique within one network.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Subject {
    /// Owning network.
    pub network: NetworkId,
    /// Authenticated Minecraft UUID.
    pub player: PlayerId,
}

#[derive(Serialize, Deserialize)]
struct PlayerRecord {
    reference: PlayerRef,
    profile: Profile,
    history: IdentityHistory,
    /// First visits belong to this player, across restarts and replicas.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    arrival_scenes: BTreeSet<atoll_types::ContentId>,
    /// An erased player came back under the reference a restriction had held.
    /// Older text may use names that this record no longer has.
    #[serde(default)]
    resumed: bool,
    /// Somebody else has the name in `profile` now. This person keeps it for
    /// display, marked as former, until they return under their new one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    former_name: bool,
}

// Keep the receipt on the open row only. Earlier installations stored a bare
// Session here, and a login (even on the same proxy) carries no receipt.
#[derive(Clone, Serialize, Deserialize)]
struct LiveSession {
    #[serde(flatten)]
    session: Session,
    #[serde(default, skip_serializing_if = "java_connection")]
    edition: atoll_types::players::Edition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transferred_from: Option<atoll_types::players::SessionEpoch>,
}

fn java_connection(edition: &atoll_types::players::Edition) -> bool {
    *edition == atoll_types::players::Edition::Java
}

// Declare every player table here. The privacy inventory is generated from
// storage declarations independently of the registered privacy handlers.
macro_rules! player_tables {
    ($($id:ident: $key:ty => $value:ty = $name:literal;)+) => {
        $(const $id: Table<$key, $value> = Table::new(concat!("players.", $name), 1);)+
        pub(crate) const PLAYER_TABLES: &[&str] = &[
            $($id.name,)+
            console::STAFF_CODES.name,
            atoll_moderation::observe::TABLE,
        ];
    };
}

player_tables! {
    PROFILES: Subject => PlayerRecord = "profiles";
    NAMES: (NetworkId, String) => PlayerId = "names";
    // Those who lost their name and have not returned since, see `former_key`.
    FORMER: (NetworkId, String) => PlayerId = "former_names";
    REFERENCES: (NetworkId, PlayerRef) => PlayerId = "references";
    LIVE: Subject => LiveSession = "live";
    SESSIONS: Subject => Vec<Session> = "sessions";
    // Everybody with a retained visit, newest first, and where each one is.
    RECENT: (NetworkId, visits::Slot) => visits::Recent = "recent";
    VISITS: Subject => visits::Slot = "visits";
    LINKS: Subject => Vec<AccountLink> = "links";
    EXTERNAL: (NetworkId, ExternalAccount) => PlayerId = "external";
    STAFF_LINKS: AccountId => (Subject, LinkId) = "accounts";
    LINKED_SESSIONS: Subject => Vec<links::Grant> = "linked_sessions";
    PENDING: Subject => Pending = "pending";
    DISCORD_CODES: Subject => discord::Code = "discord_codes";
    // Invited names in lower case, until their person joins. Then the account.
    INVITED: (NetworkId, String) => door::Invitation = "invited";
    GUESTS: (NetworkId, PlayerId) => door::Invitation = "guests";
    // Whose current visit ends because the network no longer lets them in.
    SENT_HOME: (NetworkId, PlayerId) => () = "sent_home";
}

fn missing() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Unknown player")
}

impl atoll_ops::social::Directory for crate::Service {
    fn verify(tx: &impl ReadTransaction, principal: &Principal) -> Result<(), ApiError> {
        privacy::verify_request(tx, principal)
    }

    fn exists(
        tx: &impl ReadTransaction,
        network: NetworkId,
        player: PlayerRef,
    ) -> Result<bool, ApiError> {
        Ok(tx.get(REFERENCES, &(network, player))?.is_some())
    }

    fn visibility_changed(tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError> {
        console::changed(tx, network)
    }
}

impl atoll_ops::social::PlayerReferences for crate::Authenticator {
    fn known(&self, network: NetworkId, player: PlayerRef) -> Result<bool, ApiError> {
        Ok(self
            .store
            .read(|tx| Ok(tx.get(REFERENCES, &(network, player))?.is_some()))?)
    }

    fn live_session(
        &self,
        network: NetworkId,
        player: PlayerRef,
        epoch: atoll_types::players::SessionEpoch,
    ) -> Result<Option<atoll_types::players::SessionEpoch>, ApiError> {
        Ok(self.store.read(|tx| {
            let Some(row) = tx.get(REFERENCES, &(network, player))? else {
                return Ok(None);
            };
            let player = row.value;
            Ok(tx
                .get(LIVE, &Subject { network, player })?
                .map(|row| row.value)
                .filter(|live| live.session.epoch == epoch || live.transferred_from == Some(epoch))
                .map(|live| live.session.epoch))
        })?)
    }

    fn names(
        &self,
        network: NetworkId,
        player: PlayerRef,
    ) -> Result<Option<Vec<String>>, ApiError> {
        Ok(self.store.read(|tx| {
            let Some(row) = tx.get(REFERENCES, &(network, player))? else {
                return Ok(None);
            };
            let player = row.value;
            let profile = tx.get(PROFILES, &Subject { network, player })?;
            Ok(profile
                .filter(|row| !row.value.resumed)
                .map(|row| row.value.names()))
        })?)
    }

    fn concealed(
        &self,
        network: NetworkId,
        people: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, atoll_control::ConcealedPlayer>, ApiError> {
        Ok(self.store.read(|tx| {
            let mut hidden = BTreeMap::new();
            for person in people {
                let player = match person.parse() {
                    Ok(player) => Some(player),
                    Err(_) => tx
                        .get(NAMES, &(network, person.to_ascii_lowercase()))?
                        .map(|row| row.value),
                };
                let Some(player) = player else { continue };
                if let Some(row) = tx.get(PROFILES, &Subject { network, player })?
                    && !row.value.visible(tx, network)?
                {
                    let names = row.value.names();
                    hidden.insert(
                        person.clone(),
                        atoll_control::ConcealedPlayer { player, names },
                    );
                }
            }
            Ok(hidden)
        })?)
    }
}

fn random<const N: usize>() -> Result<[u8; N], ApiError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|_| ApiError::new(ErrorCode::Unavailable, "Randomness unavailable"))?;
    Ok(bytes)
}

fn resolve(
    tx: &impl ReadTransaction,
    network: NetworkId,
    reference: PlayerRef,
) -> Result<Subject, ApiError> {
    let player = tx
        .get(REFERENCES, &(network, reference))?
        .ok_or_else(missing)?
        .value;
    Ok(Subject { network, player })
}

impl PlayerRecord {
    // Staff may see offline players, but a concealed person stays out of the
    // live directory, the list, their counts and their live events. An exact
    // name still answers staff who have to act, see `operations::Lookup`.
    fn visible(&self, tx: &impl ReadTransaction, network: NetworkId) -> Result<bool, ApiError> {
        Ok(!atoll_social::concealed(tx, network, self.reference)?)
    }

    /// Every retained name, including the current one.
    fn names(self) -> Vec<String> {
        let mut names: Vec<_> = self.history.names.into_iter().map(|p| p.value).collect();
        names.push(self.profile.name);
        names
    }
}

/// Every retained name of a player, including the current one.
pub(crate) fn known_names(
    tx: &impl ReadTransaction,
    subject: Subject,
) -> Result<Vec<String>, ApiError> {
    let row = tx.get(PROFILES, &subject)?;
    Ok(row.map_or_else(Vec::new, |row| row.value.names()))
}

fn observe<T: Eq>(periods: &mut Vec<Period<T>>, value: T, now: Timestamp) -> Result<(), ApiError> {
    if let Some(previous) = periods.last_mut() {
        if previous.value == value && previous.valid_until.is_none() {
            return Ok(());
        }
        if now < previous.valid_from {
            return Err(conflict("Profile observation predates current identity"));
        }
        previous.valid_until.get_or_insert(now);
    }
    periods.push(Period {
        value,
        valid_from: now,
        valid_until: None,
    });
    Ok(())
}

// Sorts with the names, so a search for the beginning of a name finds it too.
fn former_key(subject: Subject, name: &str) -> (NetworkId, String) {
    let name = name.to_ascii_lowercase();
    (subject.network, format!("{name} {}", subject.player))
}

// The two UUIDv8 namespaces issued by atoll-wire's Bedrock login. A marked
// name is never evidence of a verified account on its own.
const XBOX: u64 = 0x6174_6f6c_6c00_8001;
const LOCAL: u64 = 0x6174_6f6c_6c00_8002;

fn verified(player: PlayerId) -> bool {
    player.0.get_version_num() == 4 || player.0.as_u64_pair().0 == XBOX
}

fn valid_profile_name(player: PlayerId, name: &str) -> bool {
    if matches!(player.0.as_u64_pair().0, XBOX | LOCAL) {
        return marked_name(name, false);
    }
    atoll_types::access::is_player_name(name)
}

// Directory searches may start with the mark alone. Invitations and
// profiles always require the actual name too.
fn marked_name(name: &str, prefix: bool) -> bool {
    name.strip_prefix(['.', '!', '~', '+', '-'])
        .is_some_and(|tag| {
            (prefix || !tag.is_empty())
                && tag.chars().nth(15).is_none()
                && tag
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '#'))
        })
}

#[test]
fn marks_are_searchable_but_cannot_be_invited_alone() {
    assert!(marked_name(".", true));
    assert!(!marked_name(".", false));
    assert!(marked_name("!Walker_2", false));
    assert!(marked_name(&format!("~{}", "島".repeat(15)), false));
    for bad in [
        "..Walker",
        "Name",
        ".two words",
        ".a\nb",
        "+0123456789abcdef",
    ] {
        assert!(!marked_name(bad, true));
        assert!(!marked_name(bad, false));
    }
}

/// The name went to somebody else. Everything about this person hangs on their
/// identifier and stays with them.
fn lose_name(tx: &mut WriteTx, subject: Subject, now: Timestamp) -> Result<(), ApiError> {
    let Some(row) = tx.get(PROFILES, &subject)? else {
        return Ok(());
    };
    let mut record = row.value;
    record.former_name = true;
    if let Some(period) = record.history.names.last_mut() {
        period.valid_until.get_or_insert(now.max(period.valid_from));
    }
    let key = former_key(subject, &record.profile.name);
    tx.put(FORMER, &key, &subject.player, None)?;
    tx.put(PROFILES, &subject, &record, Some(row.version))?;
    self::record(tx, subject, "player.profile")
}

fn upsert(
    tx: &mut WriteTx,
    subject: Subject,
    profile: Profile,
    now: Timestamp,
) -> Result<(), ApiError> {
    if !valid_profile_name(subject.player, &profile.name)
        || profile
            .skin
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.len() > 512 || s.contains(char::is_control))
    {
        return Err(invalid("Invalid Minecraft profile"));
    }
    let network = subject.network;
    let key = (network, profile.name.to_ascii_lowercase());
    let mut record = if let Some(row) = tx.get(PROFILES, &subject)? {
        let old = row.value;
        if old.profile == profile && !old.former_name {
            return Ok(());
        }
        let previous = (network, old.profile.name.to_ascii_lowercase());
        if old.former_name {
            // The row under the old name belongs to its new owner.
            tx.delete(FORMER, &former_key(subject, &old.profile.name), None)?;
        } else if previous != key {
            tx.delete(NAMES, &previous, None)?;
        }
        old
    } else {
        // Erasure removes the old profile and publishes its world handoff
        // together. Only profile creation needs to check outstanding jobs.
        let mut pending = false;
        tx.visit(atoll_ops::privacy::WORLD_ERASURES, |_, row| {
            pending |= row.value.blocks_login(network, subject.player);
            Ok(())
        })?;
        if pending {
            let mut error = ApiError::new(
                ErrorCode::Unavailable,
                "Your saved game is being updated. Try again later.",
            );
            error.retryable = true;
            return Err(error);
        }
        // Use all 128 bits of entropy. A public reference must not encode a
        // creation time or be computable from a known UUID and network.
        let held = atoll_moderation::privacy::resume_reference(tx, network, subject.player, now)?;
        let reference = match held {
            Some(held) => held,
            None => PlayerRef::from_ulid(u128::from_be_bytes(random()?).into()),
        };
        tx.put(REFERENCES, &(network, reference), &subject.player, Some(0))?;
        PlayerRecord {
            reference,
            profile: profile.clone(),
            history: IdentityHistory::default(),
            arrival_scenes: Default::default(),
            resumed: held.is_some(),
            former_name: false,
        }
    };
    if let Some(row) = tx.get(NAMES, &key)?
        && row.value != subject.player
    {
        if !verified(subject.player) {
            return Err(conflict("Current player name already in use"));
        }
        let player = row.value;
        lose_name(tx, Subject { network, player }, now)?;
    }
    observe(&mut record.history.names, profile.name.clone(), now)?;
    observe(&mut record.history.skins, profile.skin.clone(), now)?;
    record.profile = profile;
    record.former_name = false;
    tx.put(NAMES, &key, &subject.player, None)?;
    tx.put(PROFILES, &subject, &record, None)?;
    Ok(())
}

impl Authenticator {
    /// Apply a verified profile change from a current proxy connection.
    pub fn update_profile(
        &self,
        session: &PlayerSession,
        profile: Profile,
    ) -> Result<(), ApiError> {
        let subject = session.subject();
        self.store
            .write(|tx| {
                sessions::current(tx, subject, session.session().epoch)?;
                upsert(tx, subject, profile, Timestamp::now())?;
                record(tx, subject, "player.profile")?;
                Ok(())
            })
            .map_err(Into::into)
    }

    /// Build a player-only request after checking the live proxy session.
    /// No staff or delegated operations are available on this context.
    pub fn player_context(&self, session: &PlayerSession) -> Result<Context, ApiError> {
        let subject = session.subject();
        self.store
            .read(|tx| {
                sessions::current(tx, subject, session.session().epoch)?;
                Ok(self.unprivileged(tx, subject)?)
            })
            .map_err(Into::into)
    }

    fn unprivileged(
        &self,
        tx: &impl ReadTransaction,
        subject: Subject,
    ) -> Result<Context, ApiError> {
        let reference = tx
            .get(PROFILES, &subject)?
            .ok_or_else(missing)?
            .value
            .reference;
        let mut principal = Principal::new(reference.to_string(), std::iter::empty::<String>());
        principal.scope = format!("network:{}", subject.network);
        Ok(self.context(principal))
    }
}

// Proxy events have no staff principal or operation plan. Retain the resource
// class only: the audit stream must not become a second player directory.
fn record(tx: &mut WriteTx, subject: Subject, operation: &'static str) -> Result<(), ApiError> {
    let request_id = audit_proxy(tx, subject, operation)?;
    tx.append("operation.applied", (operation, request_id))?;
    if matches!(
        operation,
        "player.login" | "player.transfer" | "player.disconnect"
    ) && let Some(row) = tx.get(PROFILES, &subject)?
        && row.value.visible(tx, subject.network)?
    {
        // An event about a concealed person would tell every reader of the
        // directory that somebody came, moved or left whom they cannot see.
        console::changed(tx, subject.network)?;
    }
    Ok(())
}

impl Authenticator {
    /// Enter what a linked character did for its staff account in the game.
    /// `details` must hold nothing that a person wrote. Blocks.
    pub fn record_in_game(
        &self,
        principal: &Principal,
        operation: &str,
        target: String,
        details: serde_json::Value,
        error: Option<ErrorCode>,
    ) -> Result<(), ApiError> {
        let row = AuditRow {
            actor: principal.id.clone(),
            kind: principal.kind(),
            delegation: principal.credential().map(|id| id.to_string()),
            operation: operation.into(),
            scope: principal.scope.clone(),
            target,
            request_id: OperationId::generate(),
            timestamp: Timestamp::now(),
            outcome: match error {
                None => Outcome::Success,
                Some(ErrorCode::Forbidden | ErrorCode::Unauthorized) => Outcome::Denied,
                Some(_) => Outcome::Failed,
            },
            metadata: AuditMetadata {
                risk: Some(Risk::Write),
                reason: error,
                request: Some(AuditRequest {
                    surface: "game".into(),
                    tool: operation.into(),
                    mode: Mode::Apply,
                    params: details,
                }),
                ..Default::default()
            },
        };
        self.store.write(|tx| Ok(audit::append(tx, row)?))?;
        Ok(())
    }
}

fn audit_proxy(
    tx: &mut WriteTx,
    subject: Subject,
    operation: &'static str,
) -> Result<OperationId, ApiError> {
    let request_id = OperationId::generate();
    audit::append(
        tx,
        AuditRow {
            actor: "proxy".into(),
            kind: PrincipalKind::Server,
            delegation: None,
            operation: operation.into(),
            scope: format!("network:{}", subject.network),
            target: "player".into(),
            request_id,
            timestamp: Timestamp::now(),
            outcome: Outcome::Success,
            metadata: AuditMetadata {
                risk: Some(Risk::Write),
                ..Default::default()
            },
        },
    )?;
    Ok(request_id)
}
