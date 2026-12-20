//! Typed contracts installed into the same registry as the staff operations.
//! Use separate read grants so the registry rechecks the exact permission
//! for the returned view once more in the audit transaction.

use atoll_ops::{
    Context, Operation, PrincipalKind, ReadOperation, RegistrationError, Registry, Risk,
};
use atoll_store::{ReadTransaction, Snapshot, Storage};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, PlayerId,
    players::{Identity, IdentityHistory, PlayerRef, Session},
};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{LINKS, NAMES, PROFILES, Subject, links, missing, resolve, sessions};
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

query!(
    Lookup,
    "player.lookup",
    "players.read",
    "Find an opaque network reference by current name",
    |tx, network, input: ByName| -> PlayerRef {
        let subject = read_subject(tx, network, input.name)?;
        Ok(tx
            .get(PROFILES, &subject)?
            .ok_or_else(missing)?
            .value
            .reference)
    }
);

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

pub(crate) fn register(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_read(Lookup)?;
    registry.register_read(Resolve)?;
    registry.register_read(History)?;
    registry.register_read(Sessions)?;
    links::register(registry)
}
