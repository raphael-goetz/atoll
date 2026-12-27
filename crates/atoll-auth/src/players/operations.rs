//! Typed contracts installed into the same registry as the staff operations.
//! Use separate read grants so the registry rechecks the exact permission
//! for the returned view once more in the audit transaction.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use atoll_ops::{
    Context, Operation, PrincipalKind, ReadCheck, ReadOperation, RegistrationError, Registry, Risk,
};
use atoll_store::{ReadTransaction, Snapshot, Storage};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, PlayerId, Timestamp,
    players::{Identity, IdentityHistory, PlayerRef, Session},
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{LINKS, NAMES, PROFILES, Subject, links, list, missing, resolve, sessions};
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
struct ByName {
    name: String,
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

/// Set while somebody waits for the answer. Dropping the request does not stop
/// a blocking worker, so a longer read asks here between its rows.
pub(super) struct Open(Arc<AtomicBool>);

struct Waiting(Arc<AtomicBool>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Open {
    #[cfg(test)]
    pub(super) fn new(open: bool) -> Self {
        Self(Arc::new(AtomicBool::new(open)))
    }

    pub(super) fn check(&self) -> Result<(), ApiError> {
        if self.0.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(ApiError::new(
                ErrorCode::Unavailable,
                "Nobody waits for this answer any more",
            ))
        }
    }
}

/// Run a read over many rows on a blocking worker. It ends with its request.
pub(super) async fn scan<T: Send + 'static>(
    ctx: &Context,
    read: impl FnOnce(&Snapshot, &Open) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = ctx.service::<Service>()?.0.store.clone();
    let open = Arc::new(AtomicBool::new(true));
    let _waiting = Waiting(open.clone());
    let open = Open(open);
    tokio::task::spawn_blocking(move || {
        store
            .read(|tx| Ok(read(tx, &open)?))
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
}

/// Each of these lets staff act on a person, so its holder also finds a
/// concealed one by the exact name. For everybody else that name is unknown.
const ACTING: [&str; 4] = [
    "moderation.sanction",
    "players.identity",
    "players.links",
    "social.moderate",
];

struct Lookup;

impl Operation for Lookup {
    type Input = ByName;
    type Output = PlayerRef;
    const NAME: &'static str = "player.lookup";
    const SUMMARY: &'static str = "Find an opaque network reference by current name";
    const DESCRIPTION: &'static str = "Find an opaque network reference by the exact current name. A concealed person is found only with moderation.sanction, players.identity, players.links or social.moderate.";
    const CAPABILITY: &'static str = "players.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Lookup {
    async fn execute(&self, ctx: &Context, input: ByName) -> Result<PlayerRef, ApiError> {
        let network = network(ctx)?;
        let acting = ACTING.iter().any(|grant| ctx.principal.allows(grant));
        scan(ctx, move |tx, _| {
            let subject = read_subject(tx, network, input.name)?;
            let profile = tx.get(PROFILES, &subject)?.ok_or_else(missing)?.value;
            if !acting && !profile.visible(tx, network)? {
                return Err(missing());
            }
            Ok(profile.reference)
        })
        .await
    }

    fn read_check(output: &PlayerRef) -> Option<ReadCheck> {
        let reference = *output;
        Some(Arc::new(move |ctx, tx| {
            let network = network(ctx)?;
            resolve(tx, network, reference)?;
            if atoll_social::concealed(tx, network, reference)?
                && !ACTING
                    .iter()
                    .any(|grant| ctx.principal.allows_in(grant, tx))
            {
                return Err(missing());
            }
            Ok(())
        }))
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
    History,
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

query!(
    Sessions,
    "player.sessions",
    "players.sessions",
    "Read retained session epochs and last confirmed locations",
    |tx, network, input: ByReference| -> Vec<Session> {
        let subject = resolve(tx, network, input.reference)?;
        sessions::history(tx, subject)
    }
);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

/// Player totals of a network. Numbers only, no names or references.
#[derive(Serialize, JsonSchema)]
pub(super) struct PlayerSummary {
    /// Players with a profile in this network.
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

/// Count profiles, live and recent sessions of `network` as of `now`.
pub(super) fn summary(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: atoll_types::Timestamp,
) -> Result<PlayerSummary, ApiError> {
    let mut out = PlayerSummary {
        known: 0,
        online: 0,
        sessions_24h: 0,
        active_24h: 0,
        hourly_starts: vec![0; 24],
    };
    // The figures must describe exactly the population staff can list.
    list::visit(tx, network, "", now, |_, history| {
        out.known += 1;
        let mut active = false;
        for session in history {
            out.online += u64::from(session.ended_at.is_none());
            if let Some(age) = now.duration_since(session.started_at)
                && age.as_secs() < 86_400
            {
                active = true;
                out.sessions_24h += 1;
                out.hourly_starts[23 - (age.as_secs() / 3600) as usize] += 1;
            }
        }
        out.active_24h += u64::from(active);
        Ok(())
    })?;
    Ok(out)
}

query!(
    Summary,
    "player.summary",
    "players.read",
    "Count known, online and recently active players of the network",
    |tx, network, _input: Empty| -> PlayerSummary {
        summary(tx, network, atoll_types::Timestamp::now())
    }
);

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(list::List)?;
    registry.register_read(Summary)?;
    registry.register_read(Lookup)?;
    registry.register_read(Resolve)?;
    registry.register_read(History)?;
    registry.register_read(Sessions)?;
    links::register(registry)
}
