//! Exercise retries against a peer that interrupts delivery and echoes
//! operation request IDs.

#![cfg(test)]
#![cfg(not(target_arch = "wasm32"))]

use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_client::Client;
use atoll_types::{
    ApiError, CallRequest, CallResponse, ErrorCode, EventAck, EventEnvelope, EventFrame,
    EventSubscription, EventTicket, OperationId, PlanId,
};
use axum::{
    Json, Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, Uri},
    response::Response,
    routing::{get, post},
};
use tokio::{net::TcpListener, time::timeout};

const OPERATION: &str = "test.change";
type Visits = Arc<Mutex<Vec<u64>>>;

#[tokio::test]
async fn background_reads_wait_and_resume_without_queueing_writes() {
    use futures_util::FutureExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    static HIDDEN: AtomicBool = AtomicBool::new(true);
    let app = Router::new()
        .route(
            "/v1/assets/{hash}",
            get(|| async {
                if HIDDEN.load(Ordering::Relaxed) {
                    "hidden"
                } else {
                    "visible"
                }
            }),
        )
        .route(
            "/v1/operations/test.change",
            post(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(ApiError::new(ErrorCode::Forbidden, "Denied")),
                )
            }),
        );
    let (client, server) = serve(app).await;
    let client = client.pause_reads_while(|| HIDDEN.load(Ordering::Relaxed));
    let hash = "b".repeat(64);
    let mut read = Box::pin(client.asset_bytes(&hash));
    assert!(read.as_mut().now_or_never().is_none());
    // A write still reaches the peer even if the caller switches tabs.
    let call = CallRequest {
        mode: atoll_types::Mode::Apply,
        ..Default::default()
    };
    let response = timeout(
        Duration::from_secs(5),
        client.invoke::<()>(OPERATION, &call),
    )
    .await
    .unwrap();
    assert!(matches!(response, Err(error) if error.code == ErrorCode::Forbidden));
    HIDDEN.store(false, Ordering::Relaxed);
    assert_eq!(
        timeout(Duration::from_secs(5), read)
            .await
            .unwrap()
            .unwrap(),
        b"visible"
    );
    server.abort();
}

async fn serve(app: Router) -> (Client, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (Client::new(&base).unwrap(), server)
}

async fn ticket(
    State(visits): State<Visits>,
    Json(subscription): Json<EventSubscription>,
) -> Result<Json<EventTicket>, (StatusCode, Json<ApiError>)> {
    assert_eq!(subscription.operation, OPERATION);
    let mut visits = visits.lock().unwrap();
    visits.push(subscription.after);
    match visits.len() {
        2 => {
            let mut error = ApiError::new(ErrorCode::RateLimited, "Back off");
            error.retryable = true;
            Err((StatusCode::TOO_MANY_REQUESTS, Json(error)))
        }
        4.. => Err((
            StatusCode::FORBIDDEN,
            Json(ApiError::new(ErrorCode::Forbidden, "Access revoked")),
        )),
        _ => Ok(Json(EventTicket {
            ticket: OperationId::generate().to_string(),
        })),
    }
}

async fn event(socket: &mut WebSocket, cursor: u64) {
    let frame = EventFrame::Event(EventEnvelope {
        id: OperationId::generate(),
        cursor,
        operation: OPERATION.into(),
        topic: "operation.applied".into(),
    });
    socket
        .send(Message::Text(serde_json::to_string(&frame).unwrap().into()))
        .await
        .unwrap();
    let Message::Text(ack) = socket.recv().await.unwrap().unwrap() else {
        panic!("missing ACK")
    };
    assert_eq!(
        serde_json::from_str::<EventAck>(&ack).unwrap().cursor,
        cursor
    );
}

async fn upgrade(
    State(visits): State<Visits>,
    uri: Uri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    assert!(uri.query().is_none());
    assert!(
        headers["sec-websocket-protocol"]
            .to_str()
            .unwrap()
            .starts_with("atoll.v1, ticket.")
    );
    let connection = visits.lock().unwrap().len();
    ws.protocols(["atoll.v1"])
        .on_upgrade(move |mut ws| async move {
            // First connection drops after one event. The next one redelivers
            // the acknowledgement boundary, then resets with a stale cursor.
            event(&mut ws, 3).await;
            if connection == 3 {
                event(&mut ws, 7).await;
                let reset = serde_json::to_string(&EventFrame::Reset { after: 3 }).unwrap();
                ws.send(Message::Text(reset.into())).await.unwrap();
            }
        })
}

#[tokio::test]
async fn resumes_after_disconnect_and_reset_until_credentials_are_denied() {
    let visits = Visits::default();
    let app = Router::new()
        .route("/v1/events/ticket", post(ticket))
        .route("/v1/events", get(upgrade))
        .with_state(visits.clone());
    let (client, server) = serve(app).await;
    timeout(Duration::from_secs(8), async {
        let mut stream = client.events(OPERATION, 0).await.unwrap();
        assert_eq!(stream.recv().await.unwrap().cursor, 3);
        assert_eq!(stream.recv().await.unwrap().cursor, 7);
        for _ in 0..2 {
            assert_eq!(stream.recv().await.unwrap_err().code, ErrorCode::Forbidden);
        }
        assert_eq!(stream.cursor(), 7);
        assert_eq!(*visits.lock().unwrap(), [0, 3, 3, 7]);
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn apply_uses_a_stable_plan_key_unless_overridden() {
    let app = Router::new().route(
        "/v1/operations/test.change",
        post(|Json(call): Json<CallRequest>| async move {
            Json(CallResponse {
                output: call.input,
                trace_id: call.idempotency_key.unwrap(),
                summary: "Applied".into(),
                next_cursor: None,
                result_ref: None,
            })
        }),
    );
    let (client, server) = serve(app).await;
    let plan = PlanId::generate();
    let default = OperationId::from_ulid(plan.into_ulid());
    for key in [None, None, Some(OperationId::generate())] {
        let response = client.apply::<u32>(OPERATION, &7, plan, key).await.unwrap();
        assert_eq!(response.trace_id, key.unwrap_or(default));
        assert_eq!(response.output, 7);
    }
    server.abort();
}

#[test]
fn rejects_plaintext_remote_servers_and_embedded_credentials() {
    for base in [
        "http://example.invalid",
        "https://example.invalid/?extra",
        "https://user@example.invalid",
        "https://example.invalid/ops",
    ] {
        assert!(matches!(Client::new(base), Err(error) if error.code == ErrorCode::InvalidInput));
    }
}

#[tokio::test]
async fn a_request_waits_only_as_long_as_the_caller_allows() {
    // The peer accepts connections and never answers.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::new(&base)
        .unwrap()
        .bearer("fixture")
        .with_timeout(Duration::from_millis(200));
    let error = timeout(
        Duration::from_secs(20),
        client.upload_part::<serde_json::Value>("fup_fixture", 0, vec![1]),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unavailable);
}
