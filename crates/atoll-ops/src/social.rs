//! Linked-player operations and separately scoped staff presence controls.
//! The host supplies identity checks so social records never need UUIDs,
//! login proofs or a second copy of the account directory.

use std::{
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
};

use atoll_social::{self as domain, Change};
use atoll_store::{ReadTransaction, Snapshot, Storage, WriteTx};
use atoll_types::{
    AccountId, ApiError, ErrorCode, NetworkId, Timestamp,
    players::{PlayerRef, SessionEpoch},
    social::{
        FriendChange, Hide, Lookup, Overview, PartyAction, Preferences, Presence, SocialReceipt,
        SocialView,
    },
};
use schemars::JsonSchema;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Context, Impact, Mutation, Operation, Preview, Principal, PrincipalKind, ReadOperation,
    RegistrationError, Registry, Risk, WriteServices, context::needs_network, encode,
};

/// Each of these lets staff act on a person. Its holder also sees the people
/// whom staff have hidden from everybody else.
pub const ACTING: [&str; 4] = [
    "moderation.sanction",
    "players.identity",
    "players.links",
    "social.moderate",
];

/// Whether this caller may act on people.
pub fn acts(ctx: &Context) -> bool {
    ACTING.iter().any(|grant| ctx.principal.allows(grant))
}

/// Transactional identity checks implemented by the installation's player registry.
pub trait Directory: Send + Sync + 'static {
    /// Verify the original linked session, network and current link generation.
    fn verify(tx: &impl ReadTransaction, principal: &Principal) -> Result<(), ApiError>;

    /// Check that the opaque reference belongs to this network.
    fn exists(
        tx: &impl ReadTransaction,
        network: NetworkId,
        player: PlayerRef,
    ) -> Result<bool, ApiError>;

    /// Announce in the same commit that somebody left the staff directory or
    /// returned to it. The announcement must not say who.
    fn visibility_changed(tx: &mut WriteTx, network: NetworkId) -> Result<(), ApiError>;
}

/// Player references a network knows, for input checks of staff operations.
/// The identity service installs it in every context it builds.
pub trait PlayerReferences: Send + Sync + 'static {
    /// Whether the opaque reference belongs to a player of this network.
    fn known(&self, network: NetworkId, player: PlayerRef) -> Result<bool, ApiError>;

    /// The live session a kick of `epoch` has to reach: that session itself or
    /// the one it became by a change of server. `None` once the player left or
    /// connected again. A host without sessions takes the epoch as given.
    fn live_session(
        &self,
        _network: NetworkId,
        _player: PlayerRef,
        epoch: SessionEpoch,
    ) -> Result<Option<SessionEpoch>, ApiError> {
        Ok(Some(epoch))
    }

    /// Every retained name of the player, so that callers can remove them
    /// from text. `None` for an unknown player, such as one whose data was
    /// erased: their names can no longer be looked for. Never show the result.
    fn names(&self, network: NetworkId, player: PlayerRef)
    -> Result<Option<Vec<String>>, ApiError>;

    /// Which of these people staff have hidden. Each is a Minecraft UUID or a
    /// current name. A host without a directory hides nobody.
    fn concealed(
        &self,
        _network: NetworkId,
        _people: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, atoll_control::ConcealedPlayer>, ApiError> {
        Ok(BTreeMap::new())
    }
}

fn denied() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Social operation not permitted")
}

fn network(principal: &Principal) -> Result<NetworkId, ApiError> {
    principal
        .scope
        .strip_prefix("network:")
        .and_then(|id| id.parse().ok())
        .ok_or_else(|| needs_network(denied(), principal))
}

fn player<D: Directory>(
    tx: &impl ReadTransaction,
    principal: &Principal,
) -> Result<PlayerRef, ApiError> {
    if principal.kind() != PrincipalKind::Local
        || principal.credential().is_none()
        || principal.generation().is_none()
    {
        return Err(denied());
    }
    D::verify(tx, principal)?;
    principal.id.parse().map_err(|_| denied())
}

fn staff(principal: &Principal) -> Result<(), ApiError> {
    if principal.kind() != PrincipalKind::Staff
        || principal.credential().is_none()
        || principal.id.parse::<AccountId>().is_err()
    {
        return Err(denied());
    }
    Ok(())
}

fn authorize<D: Directory>(
    tx: &impl ReadTransaction,
    principal: &Principal,
    change: &Change,
) -> Result<(NetworkId, PlayerRef), ApiError> {
    let network = network(principal)?;
    let subject = match change {
        Change::Hide(input) => {
            staff(principal)?;
            input.target
        }
        _ => player::<D>(tx, principal)?,
    };
    if let Some(target) = change.target()
        && !D::exists(tx, network, target)?
    {
        return Err(domain::unavailable());
    }
    Ok((network, subject))
}

trait Proposal: Clone + Serialize + DeserializeOwned + JsonSchema + Send + 'static {
    const NAME: &'static str;
    const SUMMARY: &'static str;
    const CAPABILITY: &'static str;
    fn change(self) -> Change;
}

macro_rules! proposal {
    ($input:ty, $variant:ident, $name:literal, $grant:literal, $summary:literal) => {
        impl Proposal for $input {
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const CAPABILITY: &'static str = $grant;
            fn change(self) -> Change {
                Change::$variant(self)
            }
        }
    };
}

proposal!(
    FriendChange,
    Friend,
    "social.friend",
    "social.write",
    "Manage your friendships, requests and blocks"
);
proposal!(
    PartyAction,
    Party,
    "social.party",
    "social.write",
    "Manage your party, invitations and group mutes"
);
proposal!(
    Preferences,
    Preferences,
    "social.preferences",
    "social.write",
    "Update your social preferences and presence visibility"
);
proposal!(
    Hide,
    Hide,
    "social.hide",
    "social.moderate",
    "Hide or restore a player's social identity in this network"
);

struct Write<D, I>(PhantomData<fn() -> (D, I)>);

impl<D: Directory, I: Proposal> Operation for Write<D, I> {
    type Input = I;
    type Output = SocialReceipt;
    const NAME: &'static str = I::NAME;
    const SUMMARY: &'static str = I::SUMMARY;
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const CAPABILITY: &'static str = I::CAPABILITY;
    const RISK: Risk = Risk::Write;
    const IDEMPOTENT: bool = true;
}

impl<D: Directory, I: Proposal> Mutation for Write<D, I> {
    const PRIVATE_REVIEW: bool = true;
    const DOMAIN_EVENT_ONLY: bool = true;

    fn normalized_input(input: &I, _: &Value) -> Result<Value, ApiError> {
        encode(input)
    }

    fn preview(
        &self,
        ctx: &Context,
        input: &I,
        tx: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let change = input.clone().change();
        let (network, subject) = authorize::<D>(tx, &ctx.principal, &change)?;
        let observed = domain::preview(tx, network, subject, &change, Timestamp::now())?;
        // Never copy other players, invites or the party roster into a review.
        let changes = match &change {
            Change::Friend(input) => json!({"action":input.action}),
            Change::Party(action) => json!({"action":encode(action)?["action"]}),
            Change::Preferences(settings) => json!({"preferences":settings}),
            Change::Hide(input) => json!({"hidden":input.hidden}),
        };
        // Staff act on another person here. The record of the change has to
        // name them, like every other action on a person.
        let resources = match &change {
            Change::Hide(input) => vec![input.target.to_string()],
            _ => Vec::new(),
        };
        Ok(Preview {
            observed,
            impact: Impact {
                resources,
                changes,
                ..Impact::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: I, tx: &mut WriteTx) -> Result<SocialReceipt, ApiError> {
        let change = input.change();
        let (network, subject) = authorize::<D>(tx, &ctx.principal, &change)?;
        let concealed = match &change {
            Change::Hide(_) => Some(domain::concealed(tx, network, subject)?),
            _ => None,
        };
        let receipt = domain::commit(tx, network, subject, &change, Timestamp::now())?;
        if let (Some(before), Change::Hide(input)) = (concealed, &change)
            && before != input.hidden
        {
            D::visibility_changed(tx, network)?;
        }
        Ok(receipt)
    }
}

async fn read<T: Send + 'static>(
    ctx: &Context,
    query: impl FnOnce(&Snapshot, NetworkId, &Principal) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let principal = ctx.principal.clone();
    let network = network(&principal)?;
    let store = ctx.service::<WriteServices>()?.store.clone();
    tokio::task::spawn_blocking(move || {
        store
            .read(|tx| Ok(query(tx, network, &principal)?))
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Social worker stopped"))?
}

struct Show<D>(PhantomData<D>);

impl<D: Directory> Operation for Show<D> {
    type Input = Overview;
    type Output = SocialView;
    const NAME: &'static str = "social.overview";
    const SUMMARY: &'static str = "Read your visible social contacts, invitations and party";
    const DESCRIPTION: &'static str = Self::SUMMARY;
    const CAPABILITY: &'static str = "social.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl<D: Directory> ReadOperation for Show<D> {
    async fn execute(&self, ctx: &Context, _: Overview) -> Result<SocialView, ApiError> {
        read(ctx, |tx, network, principal| {
            domain::overview(tx, network, player::<D>(tx, principal)?, Timestamp::now())
        })
        .await
    }
}

struct Find<D, const STAFF: bool>(PhantomData<D>);

impl<D: Directory, const STAFF: bool> Operation for Find<D, STAFF> {
    type Input = Lookup;
    type Output = Option<Presence>;
    const NAME: &'static str = if STAFF {
        "social.inspect"
    } else {
        "social.lookup"
    };
    const SUMMARY: &'static str = if STAFF {
        "Inspect network presence with staff visibility rules"
    } else {
        "Look up presence visible to your linked player"
    };
    const DESCRIPTION: &'static str = "Returns no presence for unknown or hidden players.";
    const CAPABILITY: &'static str = if STAFF {
        "social.inspect"
    } else {
        "social.read"
    };
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl<D: Directory, const STAFF: bool> ReadOperation for Find<D, STAFF> {
    async fn execute(&self, ctx: &Context, input: Lookup) -> Result<Option<Presence>, ApiError> {
        read(ctx, move |tx, network, principal| {
            let viewer = if STAFF {
                staff(principal)?;
                None
            } else {
                Some(player::<D>(tx, principal)?)
            };
            if !D::exists(tx, network, input.target)? {
                return Ok(None);
            }
            domain::lookup(tx, network, viewer, input.target, Timestamp::now())
        })
        .await
    }
}

/// Install the linked-player and staff operations alongside the identity
/// directory, and schedule durable invitation and reconnect deadlines.
pub fn register<D: Directory>(registry: &mut Registry) -> Result<(), RegistrationError> {
    registry.register_mutation(Write::<D, FriendChange>(PhantomData))?;
    registry.register_mutation(Write::<D, PartyAction>(PhantomData))?;
    registry.register_mutation(Write::<D, Preferences>(PhantomData))?;
    registry.register_mutation(Write::<D, Hide>(PhantomData))?;
    registry.register_read(Show::<D>(PhantomData))?;
    registry.register_read(Find::<D, false>(PhantomData))?;
    registry.register_read(Find::<D, true>(PhantomData))?;
    registry.maintenance.push(Box::new(domain::maintain));
    Ok(())
}
