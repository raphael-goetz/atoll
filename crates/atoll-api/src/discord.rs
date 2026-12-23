//! Public endpoint for signed interactions of a network's Discord application.
//!
//! It sits outside the authentication layer, because Discord has no Atoll
//! credential. The Ed25519 signature over timestamp and body takes its place;
//! `atoll-auth` checks it before anything else is read. An answer never says
//! whether a code exists: every refused code gets the same text, and answers
//! to a command leave at the same step of a clock that started with the request.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_auth::{
    Authenticator,
    players::discord::{Interaction, LinkReply, SignedInteraction},
};
use atoll_types::{ErrorCode, NetworkId};
use axum::{
    Json, Router,
    body::{Bytes, to_bytes},
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::spawn_blocking,
    time,
};

use crate::packs::{Clients, source};

pub(crate) const ROUTE: &str = "/v1/discord/interactions/{network}";
/// A slash command with one option needs a small part of this.
const BODY_BYTES: usize = 32 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(3);
/// Every request of one [source], signed or not. Discord uses few addresses, and
/// behind a reverse proxy all requests share the proxy's address.
const PER_SOURCE: u32 = 600;
/// Requests with a valid signature, per network.
const PER_NETWORK: u32 = 240;
/// Commands of one Discord account in one network, against guessing codes.
/// Charged first, so that one account cannot use up the network's budget.
const PER_USER: u32 = 10;
const CONCURRENT: usize = 32;
/// Command answers leave at a multiple of this after the request arrived.
/// Discord waits three seconds.
const STEP: Duration = Duration::from_millis(250);
/// Message flag: only the person who typed the command sees the answer.
const EPHEMERAL: u32 = 1 << 6;

struct Endpoint {
    auth: Authenticator,
    sources: Mutex<Clients<Option<IpAddr>>>,
    networks: Mutex<Clients<NetworkId>>,
    users: Mutex<Clients<(NetworkId, String)>>,
    slots: Arc<Semaphore>,
}

pub(crate) fn router(auth: Authenticator) -> Router {
    Router::new()
        .route(ROUTE, post(receive))
        .with_state(Arc::new(Endpoint {
            auth,
            sources: Mutex::new(Clients::new(PER_SOURCE)),
            networks: Mutex::new(Clients::new(PER_NETWORK)),
            users: Mutex::new(Clients::new(PER_USER)),
            slots: Arc::new(Semaphore::new(CONCURRENT)),
        }))
}

fn admit<K: Eq + std::hash::Hash>(clients: &Mutex<Clients<K>>, key: K) -> bool {
    clients
        .lock()
        .is_ok_and(|mut clients| clients.admit(key, Instant::now()))
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn refuse(status: StatusCode) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

/// A message that only the sender of the command sees.
fn message(text: &str) -> Response {
    answer(
        StatusCode::OK,
        json!({
            "type": 4,
            "data": {
                "content": text,
                "flags": EPHEMERAL,
                "allowed_mentions": {"parse": []},
            },
        }),
    )
}

fn failed(code: ErrorCode) -> Response {
    refuse(match code {
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    })
}

async fn receive(
    State(state): State<Arc<Endpoint>>,
    Path(network): Path<String>,
    request: Request,
) -> Response {
    let start = time::Instant::now();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| source(peer.0.ip()));
    if !admit(&state.sources, peer) {
        return refuse(StatusCode::TOO_MANY_REQUESTS);
    }
    let Ok(network) = network.parse::<NetworkId>() else {
        return refuse(StatusCode::NOT_FOUND);
    };
    let (parts, body) = request.into_parts();
    let Some((signature, timestamp)) = signed(&parts.headers) else {
        return refuse(StatusCode::UNAUTHORIZED);
    };
    let body = match time::timeout(BODY_TIMEOUT, to_bytes(body, BODY_BYTES)).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return refuse(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT),
    };
    // Taken only for work of this host, so slow senders cannot hold a slot.
    // It moves into that work, which goes on after a caller disconnects.
    let Ok(slot) = state.slots.clone().try_acquire_owned() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE);
    };
    let (interaction, slot) = match verify(&state, network, signature, timestamp, body, slot).await
    {
        (Ok(interaction), slot) => (interaction, slot),
        (Err(code), _) => return failed(code),
    };
    if let Interaction::Link(command) = &interaction
        && !admit(&state.users, (network, command.user().to_owned()))
    {
        return message("Too many attempts. Wait a minute and try again.");
    }
    if !admit(&state.networks, network) {
        return refuse(StatusCode::TOO_MANY_REQUESTS);
    }
    let command = match interaction {
        Interaction::Ping => return answer(StatusCode::OK, json!({"type": 1})),
        Interaction::Unknown => return message("Atoll only answers the command /link."),
        Interaction::Link(command) => command,
    };
    let auth = state.auth.clone();
    let reply = spawn_blocking(move || {
        let _slot = slot;
        auth.confirm_discord(&command)
    })
    .await;
    let response = match reply {
        // Names hold only letters, digits and underscores, which are markup.
        Ok(Ok(LinkReply::Linked(name))) => message(&format!(
            "Your Discord account is now linked to the Minecraft character `{name}`. If that \
             is not your character, ask the staff of this network to remove the link."
        )),
        Ok(Ok(LinkReply::AlreadyLinked)) => message(
            "This Discord account is already linked to a character on this network. \
             To change it, type /link discord remove in the game first.",
        ),
        Ok(Ok(LinkReply::Refused)) => {
            message("This code does not work. Type /link discord in the game to get a new one.")
        }
        Ok(Err(error)) => failed(error.code),
        Err(_) => refuse(StatusCode::SERVICE_UNAVAILABLE),
    };
    time::sleep_until(next_step(start, time::Instant::now())).await;
    response
}

/// The first multiple of [STEP] after `start` that is not yet over.
fn next_step(start: time::Instant, now: time::Instant) -> time::Instant {
    let steps = now.duration_since(start).as_millis() / STEP.as_millis() + 1;
    start + STEP * u32::try_from(steps).unwrap_or(u32::MAX)
}

fn signed(headers: &HeaderMap) -> Option<(String, String)> {
    let value = |name| Some(headers.get(name)?.to_str().ok()?.to_owned());
    Some((
        value("x-signature-ed25519")?,
        value("x-signature-timestamp")?,
    ))
}

async fn verify(
    state: &Endpoint,
    network: NetworkId,
    signature: String,
    timestamp: String,
    body: Bytes,
    slot: OwnedSemaphorePermit,
) -> (Result<Interaction, ErrorCode>, Option<OwnedSemaphorePermit>) {
    let auth = state.auth.clone();
    let checked = spawn_blocking(move || {
        let request = SignedInteraction {
            signature: &signature,
            timestamp: &timestamp,
            body: &body,
        };
        (auth.verify_discord(network, &request), slot)
    });
    match checked.await {
        Ok((result, slot)) => (result.map_err(|error| error.code), Some(slot)),
        Err(_) => (Err(ErrorCode::Internal), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_leave_at_whole_steps() {
        let start = time::Instant::now();
        let after = |ms| next_step(start, start + Duration::from_millis(ms)) - start;
        assert_eq!(after(0), STEP);
        assert_eq!(after(249), STEP);
        assert_eq!(after(250), STEP * 2);
        assert_eq!(after(900), STEP * 4);
    }
}
