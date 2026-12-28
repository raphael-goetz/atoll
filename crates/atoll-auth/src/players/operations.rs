//! Typed contracts installed into the same registry as the staff operations.
//! Use separate read grants so the registry rechecks the exact permission
//! for the returned view once more in the audit transaction.

use std::sync::Arc;

pub(super) use atoll_ops::scan::Open;
use atoll_ops::{
    Context, Operation, PrincipalKind, ReadCheck, ReadOperation, RegistrationError, Registry, Risk,
    social::ACTING,
};
use atoll_store::{ReadTransaction, Snapshot, Storage};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, PlayerId, Timestamp,
    players::{Identity, IdentityHistory, PlayerRef, Session, SessionEpoch},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{LINKS, LIVE, NAMES, PROFILES, Subject, links, list, missing, resolve, sessions};
use crate::{Service, forbidden};

pub(super) fn network(ctx: &Context) -> Result<NetworkId, ApiError> {
    let actor = &ctx.principal;
    if actor.kind() != PrincipalKind::Staff || actor.id.parse::<AccountId>().is_err() {
        return Err(forbidden());
    }
    actor
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(forbidden)
}

fn read_subject(
    tx: &impl ReadTransaction,
    network: NetworkId,
    name: String,
) -> Result<Subject, ApiError> {
    let player = tx
        .get(NAMES, &(network, name.to_ascii_lowercase()))?
        .ok_or_else(missing)?
        .value;
    Ok(Subject { network, player })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ByReference {
    reference: PlayerRef,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "snake_case")]
enum Selector {
    Name(String),
    Reference(PlayerRef),
    Player(PlayerId),
}

macro_rules! query {
    ($operation:ident, $name:literal, $capability:literal, $summary:literal,
        |$tx:ident, $network:ident, $input:ident: $in:ty| -> $out:ty $body:block) => {
        struct $operation;
        impl Operation for $operation {
            type Input = $in;
            type Output = $out;
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const DESCRIPTION: &'static str = $summary;
            const CAPABILITY: &'static str = $capability;
            const RISK: Risk = Risk::Read;
            const IDEMPOTENT: bool = true;
        }

        impl ReadOperation for $operation {
            async fn execute(&self, ctx: &Context, $input: $in) -> Result<$out, ApiError> {
                let $network = network(ctx)?;
                let store = ctx.service::<Service>()?.0.store.clone();
                tokio::task::spawn_blocking(move || {
                    let query = |$tx: &Snapshot| -> Result<$out, ApiError> { $body };
                    store.read(|tx| Ok(query(tx)?)).map_err(ApiError::from)
                })
                .await
                .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
            }
        }
    };
}

/// Run a read over many rows on a blocking worker. It ends with its request.
pub(super) async fn scan<T: Send + 'static>(
    ctx: &Context,
    read: impl FnOnce(&Snapshot, &Open) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    atoll_ops::scan::scan(ctx.service::<Service>()?.0.store.clone(), read).await
}

/// Besides those who may act on a person, whoever answers what is stored about
/// them finds a concealed one by the exact name. For everybody else that name
/// is unknown.
const FINDING: [&str; 2] = ["privacy.export", "privacy.erase"];

/// Whether this caller may know that a concealed person exists.
pub(super) fn finds(ctx: &Context) -> bool {
    ACTING
        .iter()
        .chain(&FINDING)
        .any(|grant| ctx.principal.allows(grant))
}

/// The same in the transaction that releases an answer. A concealed person and
/// one who never existed look the same.
fn found_check(reference: PlayerRef, live: bool) -> ReadCheck {
    Arc::new(move |ctx, tx| {
        let network = network(ctx)?;
        let allowed = |grant: &&str| ctx.principal.allows_in(grant, tx);
        resolve(tx, network, reference)?;
        if atoll_social::concealed(tx, network, reference)?
            && !ACTING.iter().chain(&FINDING).any(allowed)
        {
            return Err(missing());
        }
        if live && !ACTING.iter().any(allowed) {
            return Err(forbidden());
        }
        Ok(())
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LookupInput {
    name: String,
    /// Also return the live session, which a kick needs. The answer is then an
    /// object.
    #[serde(default)]
    session: bool,
}

/// A person whom the caller may act on.
#[derive(Serialize, JsonSchema)]
struct Actionable {
    reference: PlayerRef,
    /// Epoch of the live session, or `null` while the player is away.
    session: Option<SessionEpoch>,
}

#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum Found {
    /// The reference alone.
    Reference(PlayerRef),
    /// The answer to a request with `session`.
    Actionable(Actionable),
}

struct Lookup;

impl Operation for Lookup {
    type Input = LookupInput;
    type Output = Found;
    const NAME: &'static str = "player.lookup";
    const SUMMARY: &'static str = "Find an opaque network reference by current name";
    const DESCRIPTION: &'static str = "Find an opaque network reference by the exact current name. With session it also returns the live session of the player, for a kick. That needs moderation.sanction, players.identity, players.links or social.moderate. A concealed person is found only with one of these or with privacy.export or privacy.erase.";
    const CAPABILITY: &'static str = "players.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Lookup {
    async fn execute(&self, ctx: &Context, input: LookupInput) -> Result<Found, ApiError> {
        let network = network(ctx)?;
        if input.session && !ACTING.iter().any(|grant| ctx.principal.allows(grant)) {
            return Err(forbidden());
        }
        let finds = finds(ctx);
        scan(ctx, move |tx, _| {
            let subject = read_subject(tx, network, input.name)?;
            let profile = tx.get(PROFILES, &subject)?.ok_or_else(missing)?.value;
            if !finds && !profile.visible(tx, network)? {
                return Err(missing());
            }
            let reference = profile.reference;
            if !input.session {
                return Ok(Found::Reference(reference));
            }
            let live = tx.get(LIVE, &subject)?;
            Ok(Found::Actionable(Actionable {
                reference,
                session: live.map(|row| row.value.session.epoch),
            }))
        })
        .await
    }

    fn read_check(output: &Found) -> Option<ReadCheck> {
        Some(match output {
            Found::Reference(reference) => found_check(*reference, false),
            Found::Actionable(found) => found_check(found.reference, true),
        })
    }
}

/// Retained sessions of one person.
#[derive(Serialize, JsonSchema)]
#[serde(transparent)]
struct History {
    sessions: Vec<Session>,
    #[serde(skip)]
    reference: PlayerRef,
}

struct Sessions;

impl Operation for Sessions {
    type Input = ByReference;
    type Output = History;
    const NAME: &'static str = "player.sessions";
    const SUMMARY: &'static str = "Read retained session epochs and last confirmed locations";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const CAPABILITY: &'static str = "players.sessions";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Sessions {
    async fn execute(&self, ctx: &Context, input: ByReference) -> Result<History, ApiError> {
        let network = network(ctx)?;
        let finds = finds(ctx);
        let reference = input.reference;
        scan(ctx, move |tx, _| {
            let subject = resolve(tx, network, reference)?;
            if !finds && atoll_social::concealed(tx, network, reference)? {
                return Err(missing());
            }
            Ok(History {
                sessions: sessions::history(tx, subject)?,
                reference,
            })
        })
        .await
    }

    fn read_check(output: &History) -> Option<ReadCheck> {
        Some(found_check(output.reference, false))
    }
}

query!(
    Resolve,
    "player.resolve",
    "players.identity",
    "Resolve a current name, reference or UUID to a profile and verified links",
    |tx, network, input: Selector| -> Identity {
        let subject = match input {
            Selector::Name(name) => read_subject(tx, network, name)?,
            Selector::Reference(reference) => resolve(tx, network, reference)?,
            Selector::Player(player) => Subject { network, player },
        };
        let row = tx.get(PROFILES, &subject)?.ok_or_else(missing)?.value;
        Ok(Identity {
            reference: row.reference,
            player: subject.player,
            profile: row.profile,
            links: tx
                .get(LINKS, &subject)?
                .map(|r| r.value)
                .unwrap_or_default(),
        })
    }
);

query!(
    Names,
    "player.history",
    "players.identity",
    "Read the name and skin validity intervals for a reference",
    |tx, network, input: ByReference| -> IdentityHistory {
        let subject = resolve(tx, network, input.reference)?;
        Ok(tx
            .get(PROFILES, &subject)?
            .ok_or_else(missing)?
            .value
            .history)
    }
);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

/// Player totals of a network. Numbers only, no names or references.
#[derive(Serialize, JsonSchema)]
pub(super) struct PlayerSummary {
    /// Players who are online or have a visit within the retention period.
    pub known: u64,
    /// Players with a live session now.
    pub online: u64,
    /// Sessions started in the last 24 hours, including ended ones.
    pub sessions_24h: u64,
    /// Distinct players with a session started in the last 24 hours.
    pub active_24h: u64,
    /// Session starts per hour, oldest first, for the last 24 hours.
    pub hourly_starts: Vec<u64>,
}

struct Summary;

impl Operation for Summary {
    type Input = Empty;
    type Output = PlayerSummary;
    const NAME: &'static str = "player.summary";
    const SUMMARY: &'static str = "Count known, online and recently active players of the network";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const CAPABILITY: &'static str = "players.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Summary {
    async fn execute(&self, ctx: &Context, _: Empty) -> Result<PlayerSummary, ApiError> {
        let network = network(ctx)?;
        scan(ctx, move |tx, open| {
            list::summary(tx, network, Timestamp::now(), open)
        })
        .await
    }
}

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(list::List)?;
    registry.register_read(Summary)?;
    registry.register_read(Lookup)?;
    registry.register_read(Resolve)?;
    registry.register_read(Names)?;
    registry.register_read(Sessions)?;
    links::register(registry)
}
