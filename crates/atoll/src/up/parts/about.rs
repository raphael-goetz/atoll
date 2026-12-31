//! Whom and what an operation is about. The caller names a player and an
//! entry. The host looks for both in this network and chooses the version of
//! the entry, so nobody can bring a stranger or terms of their own.
use atoll_auth::players;
use atoll_control::settlement::{Caller, DeliveryRequest, Pins, records};
use atoll_kraken::Kraken;
use atoll_part::{ActiveSet, page::PLAYER};
use atoll_store::{Error, ReadTransaction, Result, Store};
use atoll_types::{ApiError, ContentId, ErrorCode, players::PlayerRef};
use serde_json::Value;

use super::{access, invalid, reads};
use crate::up::seed::ENVIRONMENT;

fn refused(code: ErrorCode, message: &str) -> Error {
    ApiError::new(code, message).into()
}

fn stranger() -> Error {
    refused(
        ErrorCode::NotFound,
        "This player has never been on this network",
    )
}

fn player(value: &Value) -> Result<PlayerRef> {
    let id = value.as_str().and_then(|id| id.parse().ok());
    id.ok_or_else(stranger)
}

/// Fill in the player and the entry that the arguments name. What the
/// request says about them does not count.
pub(super) fn resolve(
    store: &Store,
    tx: &impl ReadTransaction,
    active: &ActiveSet,
    request: &DeliveryRequest,
) -> Result<DeliveryRequest> {
    let mut request = request.clone();
    (request.subject, request.pins) = (None, None);
    let network = request.network;
    let (owner, item) = active.contribution(&request.consumer).ok_or_else(invalid)?;
    let operation = owner.documents.operations.get(&item.id);
    let operation = operation.ok_or_else(invalid)?;
    let (provider, _, function) = access::function(active, &operation.uses)?;
    // A record or a payment for a stranger would belong to nobody.
    for (name, _) in function.inputs.iter().filter(|(_, ty)| *ty == PLAYER) {
        let value = &request.arguments[name];
        if !value.is_null() {
            players::resolve(tx, network, player(value)?).map_err(|error| match error.code {
                ErrorCode::NotFound => stranger(),
                _ => error.into(),
            })?;
        }
    }
    let about = operation.about.clone().unwrap_or_default();
    if let Some(name) = &about.player {
        let player = player(&request.arguments[name])?;
        if matches!(request.caller, Caller::Player(caller) if caller != player) {
            return Err(refused(
                ErrorCode::Forbidden,
                "Players can do this only for themselves",
            ));
        }
        request.subject = Some(player);
    }
    let Some(name) = &about.entry else {
        return Ok(request);
    };
    let unknown = || {
        refused(
            ErrorCode::NotFound,
            "The current content has no such entry. Publish it first",
        )
    };
    let family = function.inputs.get(name).ok_or_else(invalid)?;
    let id = request.arguments[name].as_str();
    let id: ContentId = id.and_then(|id| id.parse().ok()).ok_or_else(unknown)?;

    // Whoever started the entry keeps the version from that time.
    let mut started = Vec::new();
    for read in function.reads.values().filter(|read| read.limit.is_none()) {
        let (state, ..) = reads::declaration(provider, network, &read.state)?;
        let key = reads::key(&request, &request.arguments, &read.key)?;
        started.extend(state.get(tx, &key)?.pins);
    }
    if let Some(player) = request.subject {
        let own = records::enrolments(tx, network, player)?.into_iter();
        started.extend(own.filter(|pins| pins.root.id == id));
    }
    request.pins = Some(match started.pop() {
        Some(pins) => {
            let same = started.iter().all(|other| *other == pins);
            if !same || pins.root.id != id || pins.family != *family {
                return Err(refused(
                    ErrorCode::Conflict,
                    "The saved records for this entry belong to different versions, so this operation cannot open them together",
                ));
            }
            pins
        }
        None => {
            let cms = Kraken::new(store.clone(), network);
            let current = cms.followed_entry(tx, ENVIRONMENT, family, id)?;
            let (release, root) = current.ok_or_else(unknown)?;
            Pins {
                release,
                root,
                family: family.clone(),
            }
        }
    });
    Ok(request)
}
