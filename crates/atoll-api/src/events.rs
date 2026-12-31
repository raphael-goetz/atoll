//! A ticket records the authenticated subscription, never the bearer secret.
//! Each socket independently follows the store and acknowledges a bounded window.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_auth::players::console::{DIRECTORY, DIRECTORY_TOPIC, DirectoryEvent};
use atoll_ops::{
    Applied, Context, EventDescriptor, Principal, PrincipalKind, PublicEvent, chat, jobs::JobEvent,
    support,
};
use atoll_store::{Event, EventStream, ReadTransaction, Storage};
use atoll_types::{
    ApiError, EventAck, EventEnvelope, EventFrame, EventSubscription, EventTicket, OperationId,
};
use axum::{
    Extension, Json,
    extract::{
        State,
        rejection::JsonRejection,
        ws::{Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection},
    },
    http::HeaderMap,
    response::Response,
};
use serde::Serialize;
use tokio::time::{interval, timeout};

use crate::{
    Api, Failure,
    access::{denied, header, limited, origin, unauthorized},
    internal, invalid,
};

#[derive(Default)]
pub(super) struct Tickets(Mutex<HashMap<String, Ticket>>);

enum Listener {
    Changes(&'static str),
    Public(Arc<EventDescriptor>),
}

// Keep the existing event tag and envelope for readers that only invalidate
// local state. Public subscriptions also carry the declared version and body.
#[derive(Serialize)]
#[serde(tag = "type", rename = "event")]
struct Notification {
    #[serde(flatten)]
    envelope: EventEnvelope,
    #[serde(flatten)]
    public: Option<Body>,
}

#[derive(Serialize)]
struct Body {
    version: u32,
    body: serde_json::Value,
}

impl From<PublicEvent> for Notification {
    fn from(
        PublicEvent {
            envelope,
            version,
            body,
        }: PublicEvent,
    ) -> Self {
        Self {
            envelope,
            public: Some(Body { version, body }),
        }
    }
}

struct Ticket {
    expires: Instant,
    principal: Principal,
    listener: Listener,
    subscription: EventSubscription,
}

impl Ticket {
    async fn check(&self, api: &Api) -> Result<(), ApiError> {
        let principal = self.principal.clone();
        let capability = match &self.listener {
            Listener::Public(event) => {
                let event = event.clone();
                let ctx = api.auth.context(principal);
                return tokio::task::spawn_blocking(move || event.check(&ctx))
                    .await
                    .map_err(|_| internal())?;
            }
            Listener::Changes(right) => *right,
        };
        let allowed = tokio::task::spawn_blocking(move || principal.allows(capability))
            .await
            .map_err(|_| internal())?;
        if allowed {
            Ok(())
        } else {
            Err(denied(
                "The session, its role or its scope no longer allows this subscription. Sign in again or ask for the operation's capability.",
            ))
        }
    }

    async fn delivery(&self, api: &Api, event: Event) -> Result<Option<Notification>, ApiError> {
        if let Listener::Public(descriptor) = &self.listener {
            let descriptor = descriptor.clone();
            let ctx = api.auth.context(self.principal.clone());
            let public = tokio::task::spawn_blocking(move || descriptor.delivery(&ctx, &event))
                .await
                .map_err(|_| internal())??;
            return Ok(public.map(Notification::from));
        }
        let operation = &self.subscription.operation;
        let id = match event.topic.as_str() {
            JobEvent::TOPIC if operation == JobEvent::SUBSCRIPTION => {
                let Ok(change) = serde_json::from_value::<JobEvent>(event.payload) else {
                    return Ok(None);
                };
                let id = change.id;
                let principal = self.principal.clone();
                let store = api.store.clone();
                let visible =
                    tokio::task::spawn_blocking(move || change.visible(&store, &principal))
                        .await
                        .map_err(|_| internal())??;
                if !visible {
                    return Ok(None);
                }
                id
            }
            DIRECTORY_TOPIC if operation == DIRECTORY => {
                let Ok(change) = serde_json::from_value::<DirectoryEvent>(event.payload) else {
                    return Ok(None);
                };
                if self.principal.scope != format!("network:{}", change.network) {
                    return Ok(None);
                }
                change.id
            }
            support::TOPIC if operation == support::LIST => {
                let Ok(change) = serde_json::from_value::<support::Changed>(event.payload) else {
                    return Ok(None);
                };
                if self.principal.scope != format!("network:{}", change.network) {
                    return Ok(None);
                }
                change.id
            }
            Applied::TOPIC => {
                // Legacy records lack a verifiable scope and must never be replayed.
                let Ok(change) = serde_json::from_value::<Applied>(event.payload) else {
                    return Ok(None);
                };
                if change.operation != *operation || change.scope != self.principal.scope {
                    return Ok(None);
                }
                let id = change.id;
                if change.subject.is_some() {
                    let principal = self.principal.clone();
                    let store = api.store.clone();
                    let visible =
                        tokio::task::spawn_blocking(move || change.visible(&store, &principal))
                            .await
                            .map_err(|_| internal())??;
                    if !visible {
                        return Ok(None);
                    }
                }
                id
            }
            _ => return Ok(None),
        };
        self.check(api).await?;
        Ok(Some(Notification {
            public: None,
            envelope: EventEnvelope {
                id,
                cursor: event.seq,
                operation: operation.clone(),
                topic: event.topic,
            },
        }))
    }
}

pub(super) async fn ticket(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    body: Result<Json<EventSubscription>, JsonRejection>,
) -> Result<Json<EventTicket>, Failure> {
    let trace = ctx.request_id;
    let Json(subscription) = body.map_err(|e| Failure::json(trace, e))?;
    let listener = if let Some(op) = api
        .registry
        .descriptor(&subscription.operation)
        // Cancellation notifications must also check the original job grant.
        // Subscribe via job.get for the full lifecycle, including cancellation.
        .filter(|op| {
            (op.supports_plan && op.name != "job.cancel")
                || [
                    JobEvent::SUBSCRIPTION,
                    DIRECTORY,
                    chat::STREAM,
                    support::LIST,
                ]
                .contains(&op.name)
        }) {
        Listener::Changes(op.capability)
    } else {
        let registry = api.registry.clone();
        let request = ctx.clone();
        let name = subscription.operation.clone();
        let event = tokio::task::spawn_blocking(move || {
            registry
                .public_events(&request)?
                .remove(&name)
                .ok_or_else(|| {
                    denied("Choose a public event or a stream you may follow in this scope")
                })
        })
        .await
        .map_err(|_| Failure::new(trace, internal()))?
        .map_err(|error| Failure::new(trace, error))?;
        Listener::Public(Arc::new(event))
    };
    let grant = Ticket {
        principal: ctx.principal,
        subscription,
        listener,
        expires: Instant::now() + Duration::from_secs(15),
    };
    grant
        .check(&api)
        .await
        .map_err(|e| Failure::new(trace, e))?;
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| Failure::new(trace, internal()))?;
    let ticket = hex::encode(random);
    let mut tickets = api
        .tickets
        .0
        .lock()
        .map_err(|_| Failure::new(trace, internal()))?;
    tickets.retain(|_, t| t.expires > Instant::now());
    if tickets.len() >= 4096
        || tickets
            .values()
            .filter(|t| t.principal.id == grant.principal.id)
            .count()
            >= api.limits.concurrent
    {
        return Err(Failure::new(trace, limited()));
    }
    tickets.insert(ticket.clone(), grant);
    Ok(Json(EventTicket { ticket }))
}

fn redeem(api: &Api, headers: &HeaderMap) -> Result<Ticket, ApiError> {
    // Browsers cannot set Authorization on upgrades. Only the public protocol
    // is echoed by axum. No credential appears in URLs, logs or close reasons.
    let protocols = header(headers, "sec-websocket-protocol")?.ok_or_else(unauthorized)?;
    let mut protocols = protocols.split(',').map(str::trim);
    if protocols.next() != Some("atoll.v1") {
        return Err(unauthorized());
    }
    let value = protocols
        .next()
        .and_then(|s| s.strip_prefix("ticket."))
        .ok_or_else(unauthorized)?;
    if protocols.next().is_some() {
        return Err(unauthorized());
    }
    let ticket = api
        .tickets
        .0
        .lock()
        .map_err(|_| internal())?
        .remove(value)
        .filter(|t| t.expires > Instant::now())
        .ok_or_else(unauthorized)?;
    origin(
        api,
        headers,
        ticket.principal.kind() == PrincipalKind::Staff,
    )?;
    Ok(ticket)
}

pub(super) async fn upgrade(
    State(api): State<Arc<Api>>,
    Extension(trace): Extension<OperationId>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, Failure> {
    let fail = |e| Failure::new(trace, e);
    let ticket = redeem(&api, &headers).map_err(fail)?;
    let ws = upgrade.map_err(|_| fail(invalid("Expected a WebSocket upgrade")))?;
    let permit = api
        .quotas
        .enter(&ticket.principal, None, &api)
        .map_err(fail)?;
    ticket.check(&api).await.map_err(fail)?;
    Ok(ws
        .protocols(["atoll.v1"])
        .max_message_size(1024)
        .max_frame_size(1024)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            if let Err(error) = stream(&api, &ticket, &mut socket).await {
                let _ = send(&mut socket, EventFrame::Error(error.with_trace(trace))).await;
            }
            let _ = timeout(Duration::from_secs(1), socket.send(Message::Close(None))).await;
        }))
}

async fn send(socket: &mut WebSocket, frame: impl Serialize) -> Result<(), ApiError> {
    let frame = serde_json::to_string(&frame).map_err(|_| internal())?;
    timeout(
        Duration::from_secs(2),
        socket.send(Message::Text(frame.into())),
    )
    .await
    .map_err(|_| internal())?
    .map_err(|_| internal())
}

async fn stream(api: &Api, ticket: &Ticket, socket: &mut WebSocket) -> Result<(), ApiError> {
    // Chat advances in memory. All sources use one acknowledgement window,
    // heartbeat, revocation check and reset policy.
    let chat_history = if ticket.subscription.operation == chat::STREAM {
        let history = api.chat_history.as_ref().ok_or_else(|| {
            ApiError::new(atoll_types::ErrorCode::Unavailable, "Chat unavailable")
        })?;
        if ticket.principal.scope != format!("network:{}", history.network()) {
            return Err(denied(
                "This host streams the chat of another network. Select the network it runs.",
            ));
        }
        Some(history)
    } else {
        None
    };
    let mut after = ticket.subscription.after;
    let mut announced = after;
    if chat_history.is_none() && after != 0 {
        let store = api.store.clone();
        let tail = tokio::task::spawn_blocking(move || store.read(|tx| tx.outbox_tail()))
            .await
            .map_err(|_| internal())??;
        if after > tail {
            return Err(ApiError::new(
                atoll_types::ErrorCode::Conflict,
                "The saved cursor is past the end of event history. Refresh and subscribe from zero",
            ));
        }
    }
    let mut stream = api.store.subscribe_from(after);
    let mut pending = VecDeque::new();
    let mut recheck = interval(Duration::from_millis(250));
    let mut full_since = None;
    loop {
        let full = pending.len() >= api.limits.event_window.max(1);
        let deadline =
            *full_since.get_or_insert_with(tokio::time::Instant::now) + api.limits.ack_timeout;
        if !full {
            full_since = None;
        }
        tokio::select! {
            _ = recheck.tick() => {
                ticket.check(api).await?;
                let Some(history) = &chat_history else { continue };
                let network = history.network();
                let latest = history.latest(network)?;
                if latest < announced {
                    // The host restarted and its history starts over. A client
                    // drops events below its cursor, so make it read a page.
                    return Err(ApiError::new(
                        atoll_types::ErrorCode::Conflict,
                        "The chat history started over. Read chat.stream before you subscribe again",
                    ));
                }
                if latest > announced && !full {
                    announced = latest;
                    send(socket, EventFrame::Event(EventEnvelope {
                        id: OperationId::generate(),
                        cursor: latest,
                        operation: chat::STREAM.into(),
                        topic: "chat.public".into(),
                    })).await?;
                    pending.push_back(latest);
                }
            }
            _ = tokio::time::sleep_until(deadline), if full => {
                send(socket, EventFrame::Reset {after}).await?;
                return Ok(());
            }
            incoming = socket.recv() => {
                let text = match incoming {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Binary(_))) => return Err(invalid("Expected a JSON acknowledgement")),
                    _ => return Ok(()),
                };
                let ack: EventAck = serde_json::from_str(text.as_str()).map_err(|_| invalid("Invalid acknowledgement"))?;
                if pending.pop_front() != Some(ack.cursor) {
                    return Err(invalid("Acknowledge delivered cursors in order"));
                }
                after = ack.cursor;
                full_since = None;
            }
            next = stream.recv(), if !full && chat_history.is_none() => {
                let Some(event) = next? else { return Ok(()) };
                let Some(frame) = ticket.delivery(api, event).await? else { continue };
                let cursor = frame.envelope.cursor;
                send(socket, frame).await?;
                pending.push_back(cursor);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn public_fields_extend_the_same_acknowledged_envelope() {
        let envelope = EventEnvelope {
            id: OperationId::generate(),
            cursor: 91,
            operation: "trail.completed".into(),
            topic: "trail.completed".into(),
        };
        let legacy = serde_json::to_value(EventFrame::Event(envelope.clone())).unwrap();
        let ordinary = Notification {
            envelope: envelope.clone(),
            public: None,
        };
        assert_eq!(serde_json::to_value(ordinary).unwrap(), legacy);
        let body = json!({"outcome":"completed"});
        let public = Notification::from(PublicEvent {
            envelope: envelope.clone(),
            version: 3,
            body: body.clone(),
        });
        let wire = serde_json::to_value(public).unwrap();
        let mut expected = legacy;
        expected["body"] = body;
        expected["version"] = json!(3);
        assert_eq!(wire, expected);
        let EventFrame::Event(decoded) = serde_json::from_value(wire).unwrap() else {
            panic!("expected an event")
        };
        assert_eq!(decoded, envelope);
    }
}
