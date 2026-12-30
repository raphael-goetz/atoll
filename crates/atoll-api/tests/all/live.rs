//! Real HTTP, WebSocket, client and audit boundaries on an ephemeral listener.
#![cfg(test)]

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use atoll_api::{Api, Limits, document};
use atoll_auth::Authenticator;
use atoll_client::Client;
use atoll_ops::{
    Context, Mutation, Operation, Preview, PrincipalKind, Registry, Risk, SystemInfoOutput,
    control::{NODE_ASSIGNMENTS, NODE_REPORT},
    jobs::{Job, JobOperation, JobRef, State, Step},
};
use atoll_store::{ReadTransaction, Storage, Store, Table, WriteTransaction, WriteTx};
use atoll_types::{
    ApiError, CallRequest, CsrfToken, ErrorCode, EventFrame, EventTicket, Impact, NetworkId,
    OperationId, Scope, Timestamp,
};
use futures_util::StreamExt;
use reqwest::{Client as Http, StatusCode};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error as WsError, client::IntoClientRequest},
};

const COUNT: Table<str, u32> = Table::new("test.count", 1);
const WAIT: Duration = Duration::from_secs(5);

#[derive(Deserialize, serde::Serialize, JsonSchema)]
struct Input {
    amount: u32,
}

struct Increment;

impl Operation for Increment {
    type Input = Input;
    type Output = u32;
    const NAME: &'static str = "test.increment";
    const SUMMARY: &'static str = "Increase the test counter";
    const DESCRIPTION: &'static str = "Apply a change to the scoped counter.";
    const RISK: Risk = Risk::Write;
    const CAPABILITY: &'static str = "network.write";
    const IDEMPOTENT: bool = false;
}

impl Mutation for Increment {
    fn preview(
        &self,
        ctx: &Context,
        input: &Input,
        db: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        let row = db.get(COUNT, &ctx.principal.scope)?;
        Ok(Preview {
            observed: json!(row.map(|r| r.version)),
            impact: Impact {
                changes: json!({"amount": input.amount}),
                ..Default::default()
            },
        })
    }

    fn apply(&self, ctx: &Context, input: Input, tx: &mut WriteTx) -> Result<u32, ApiError> {
        let scope = &ctx.principal.scope;
        let next = tx.get(COUNT, scope)?.map_or(0, |row| row.value) + input.amount;
        tx.put(COUNT, scope, &next, None)?;
        Ok(next)
    }
}

struct DeferredIncrement<const PRODUCTION: bool>;

impl<const PRODUCTION: bool> Operation for DeferredIncrement<PRODUCTION> {
    type Input = Input;
    type Output = JobRef;
    const NAME: &'static str = if PRODUCTION {
        "test.production"
    } else {
        "test.deferred"
    };
    const SUMMARY: &'static str = "Queue a counter change";
    const DESCRIPTION: &'static str = "Exercise the authenticated job worker.";
    const RISK: Risk = if PRODUCTION {
        Risk::Production
    } else {
        Risk::Write
    };
    const CAPABILITY: &'static str = Increment::CAPABILITY;
    const IDEMPOTENT: bool = false;
}

impl<const PRODUCTION: bool> JobOperation for DeferredIncrement<PRODUCTION> {
    fn preview(
        &self,
        ctx: &Context,
        input: &Input,
        db: &impl ReadTransaction,
    ) -> Result<Preview, ApiError> {
        Increment.preview(ctx, input, db)
    }

    fn step(&self, _: &Context, _: &Input, _: Value) -> Result<Step, ApiError> {
        Ok(Step::Ready(Value::Null))
    }

    fn publish(
        &self,
        ctx: &Context,
        input: &Input,
        _: Value,
        tx: &mut WriteTx,
    ) -> Result<Option<atoll_store::BlobId>, ApiError> {
        Increment.apply(
            ctx,
            Input {
                amount: input.amount,
            },
            tx,
        )?;
        Ok(None)
    }
}

fn registry() -> Registry {
    let mut registry = atoll_auth::registry().unwrap();
    registry.register_mutation(Increment).unwrap();
    registry.register_job(DeferredIncrement::<false>).unwrap();
    registry.register_job(DeferredIncrement::<true>).unwrap();
    registry
}

struct Host {
    url: String,
    owner: Client,
    session: String,
    auth: Authenticator,
    store: Store,
    http: Http,
    server: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Host {
    async fn new(limits: Limits) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let auth = Authenticator::new(store.clone());
        let password = OperationId::generate().to_string();
        auth.bootstrap("owner", "Owner", &password).unwrap();
        let session = auth.login("owner", &password, "fixture").unwrap().token;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let router = Api::new(registry(), store.clone())
            .with_origin(url.clone())
            .with_limits(limits)
            .router();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            owner: Client::new(&url).unwrap().cookie(&session),
            auth,
            session,
            store,
            url,
            server,
            http: Http::new(),
            _dir: dir,
        }
    }

    async fn approved(&self, name: &str, input: Value) -> Value {
        let plan = self.owner.plan(name, &input).await.unwrap();
        self.owner
            .clone()
            .confirm(&plan.digest)
            .apply::<Value>(name, &input, plan.plan_id, None)
            .await
            .unwrap()
            .output
    }

    async fn delegate(&self, grants: &[&str]) -> String {
        let result = self
            .approved(
                "token.create",
                json!({
                    "kind":"api", "label":"test", "capabilities":grants,
                    "expires_at": Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()
                }),
            )
            .await;
        result["token"].as_str().unwrap().to_owned()
    }

    fn count(&self) -> u32 {
        self.store
            .read(|tx| tx.get(COUNT, "local"))
            .unwrap()
            .map_or(0, |r| r.value)
    }

    fn cookie(&self) -> String {
        format!("atoll_session={}", self.session)
    }

    async fn csrf(&self) -> String {
        self.http
            .get(format!("{}/v1/session/csrf", self.url))
            .header("cookie", self.cookie())
            .send()
            .await
            .unwrap()
            .json::<CsrfToken>()
            .await
            .unwrap()
            .csrf
    }

    async fn ticket(&self) -> String {
        self.http
            .post(format!("{}/v1/events/ticket", self.url))
            .header("cookie", self.cookie())
            .header("origin", &self.url)
            .header("x-atoll-csrf", self.csrf().await)
            .json(&json!({"operation":Increment::NAME}))
            .send()
            .await
            .unwrap()
            .json::<EventTicket>()
            .await
            .unwrap()
            .ticket
    }

    async fn socket(
        &self,
        ticket: &str,
        origin: &str,
    ) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, WsError> {
        let mut req =
            format!("{}/v1/events", self.url.replacen("http", "ws", 1)).into_client_request()?;
        req.headers_mut().insert(
            "sec-websocket-protocol",
            format!("atoll.v1, ticket.{ticket}").parse().unwrap(),
        );
        req.headers_mut().insert("origin", origin.parse().unwrap());
        connect_async(req).await.map(|p| p.0)
    }
}

async fn increment(client: &Client) -> u32 {
    let input = json!({"amount":1});
    let plan = client.plan(Increment::NAME, &input).await.unwrap();
    client
        .apply::<u32>(Increment::NAME, &input, plan.plan_id, None)
        .await
        .unwrap()
        .output
}

#[tokio::test]
async fn bearer_discovery_openapi_and_direct_denial_use_the_same_live_grants() {
    let host = Host::new(Limits::default()).await;
    for path in ["operations", "events", "openapi.json"] {
        let response = host
            .http
            .get(format!("{}/v1/{path}", host.url))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let trace = response.headers()["x-trace-id"]
            .to_str()
            .unwrap()
            .to_owned();
        let error = response.json::<ApiError>().await.unwrap();
        assert_eq!(error.trace_id().unwrap().to_string(), trace);
    }
    let token = host.delegate(&["system.read"]).await;
    let client = Client::new(&host.url).unwrap().bearer(&token);
    let list = client.discover().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "system.info");
    let info = client
        .read::<SystemInfoOutput>("system.info", &json!({}))
        .await
        .unwrap();
    assert_eq!(info.output.operation_count, 1);
    let denied = client
        .plan(Increment::NAME, &json!({"amount":1}))
        .await
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    let input = json!({"amount":1});
    let plan = host.owner.plan(Increment::NAME, &input).await.unwrap();
    let denied = client
        .apply::<u32>(Increment::NAME, &input, plan.plan_id, None)
        .await;
    assert!(matches!(denied, Err(error) if error.code == ErrorCode::Forbidden));
    assert_eq!(host.count(), 0);
    assert_eq!(
        client.events(Increment::NAME, 0).await.err().unwrap().code,
        ErrorCode::Forbidden
    );
    let doc: Value = host
        .http
        .get(format!("{}/v1/openapi.json", host.url))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let principal = host
        .auth
        .authenticate(&token, PrincipalKind::Api, None)
        .unwrap();
    assert_eq!(doc, document(registry().descriptors(&principal)));
    assert!(doc["paths"].get("/v1/operations/test.increment").is_none());
    let wrong = Client::new(&host.url).unwrap().bearer(&host.session);
    assert_eq!(
        wrong.discover().await.unwrap_err().code,
        ErrorCode::Unauthorized
    );
}

#[tokio::test]
async fn node_bearers_are_bound_to_the_registered_node_and_the_agent_operations() {
    let host = Host::new(Limits::default()).await;
    let network = host
        .approved(
            "network.create",
            json!({"name":"test","budget":{"cpu_millis":8000,"memory_mib":8192}}),
        )
        .await;
    let id: NetworkId = serde_json::from_value(network["id"].clone()).unwrap();
    let scope = Scope::Network(id);
    let owner = host.owner.clone().with_scope(scope.clone());
    let delegation = json!({
        "kind":"node", "scope":scope, "label":"test node",
        "capabilities":[NODE_ASSIGNMENTS,NODE_REPORT],
        "expires_at": Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()
    });
    for (field, invalid) in [
        ("kind", json!("api")),
        ("kind", json!("agent")),
        ("kind", json!("server")),
        ("scope", Value::Null),
    ] {
        let mut input = delegation.clone();
        input[field] = invalid;
        assert_eq!(
            host.owner
                .plan("token.create", &input)
                .await
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
    let issued = host.approved("token.create", delegation.clone()).await;
    let registration = json!({
        "network_id":id, "name":"node", "credential_id":issued["id"],
        "capacity":{"cpu_millis":1000,"memory_mib":1024},
        "ports":[{"first":27000,"last":27009}]
    });
    let plan = owner.plan("node.register", &registration).await.unwrap();
    let node = owner
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("node.register", &registration, plan.plan_id, None)
        .await
        .unwrap()
        .output;
    let poll = json!({"network_id":id, "node_id":node["id"], "after":0});
    let client = |token: &Value| {
        Client::new(&host.url)
            .unwrap()
            .bearer(token["token"].as_str().unwrap())
            .with_scope(scope.clone())
    };
    let agent = client(&issued);
    let snapshot = agent
        .read::<Value>(NODE_ASSIGNMENTS, &poll)
        .await
        .unwrap()
        .output;
    assert_eq!(snapshot["assignments"], json!([]));
    assert!(snapshot["generation"].is_u64());
    // The report endpoint accepts this audience and reaches input validation.
    assert_eq!(
        agent.plan(NODE_REPORT, &json!({})).await.unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert!(
        matches!(agent.read::<Value>("system.info", &json!({})).await,
        Err(e) if e.code == ErrorCode::Unauthorized)
    );

    let other = host.approved("token.create", delegation).await;
    let wrong_scope = agent
        .clone()
        .with_scope(Scope::Network(NetworkId::generate()));
    for unauthorized in [client(&other), wrong_scope, owner] {
        assert!(
            matches!(unauthorized.read::<Value>(NODE_ASSIGNMENTS, &poll).await,
            Err(e) if e.code == ErrorCode::Forbidden)
        );
    }
    host.approved("token.revoke", json!({"token_id":issued["id"]}))
        .await;
    assert!(matches!(agent.read::<Value>(NODE_ASSIGNMENTS, &poll).await,
        Err(e) if e.code == ErrorCode::Unauthorized));
}

#[tokio::test]
async fn all_modes_validate_and_retry_one_receipt() {
    let host = Host::new(Limits::default()).await;
    let token = host.delegate(&[Increment::CAPABILITY]).await;
    let client = Client::new(&host.url).unwrap().bearer(token);
    let name = Increment::NAME;
    let validation = client
        .plan(name, &json!({"amount":"bad"}))
        .await
        .unwrap_err();
    assert_eq!(validation.code, ErrorCode::InvalidInput);
    assert_eq!(validation.field_paths(), ["amount"]);
    assert!(validation.guidance().is_some() && validation.trace_id().is_some());
    let input = json!({"amount":3});
    let impact = client.dry_run(name, &input).await.unwrap();
    let plan = client.plan(name, &input).await.unwrap();
    assert_eq!(impact.changes, plan.impact.changes);
    assert_eq!(host.count(), 0);
    let key = OperationId::generate();
    for _ in 0..2 {
        let result = client
            .apply::<u32>(name, &input, plan.plan_id, Some(key))
            .await
            .unwrap();
        assert_eq!(result.trace_id, key);
        assert_eq!(result.output, 3);
        assert_eq!(result.summary, Increment::SUMMARY);
    }
    let conflict = client
        .apply::<u32>(name, &json!({"amount":4}), plan.plan_id, Some(key))
        .await
        .err()
        .unwrap();
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(host.count(), 3);
}

#[tokio::test]
async fn browser_proofs_and_limits_fail_closed() {
    let host = Host::new(Limits {
        body_bytes: 256,
        ..Default::default()
    })
    .await;
    let proof = host.csrf().await;
    let path = format!("{}/v1/operations/{}", host.url, Increment::NAME);
    for (origin, csrf) in [
        ("https://other.invalid", proof.as_str()),
        (&host.url, "forged"),
        ("", &proof),
    ] {
        let mut request = host
            .http
            .post(&path)
            .header("cookie", host.cookie())
            .header("x-atoll-csrf", csrf);
        if !origin.is_empty() {
            request = request.header("origin", origin);
        }
        let response = request
            .json(&json!({"mode":"plan","input":{"amount":1}}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    let response = host
        .http
        .post(&path)
        .header("cookie", host.cookie())
        .header("x-atoll-csrf", proof)
        .header("origin", &host.url)
        .json(&json!({"input":"x".repeat(512)}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        response.json::<ApiError>().await.unwrap().code,
        ErrorCode::InvalidInput
    );
    let ticket = host.ticket().await;
    assert!(
        matches!(host.socket(&ticket,"https://other.invalid").await,Err(WsError::Http(r)) if r.status()==StatusCode::FORBIDDEN)
    );
    assert!(
        matches!(host.socket(&ticket,&host.url).await,Err(WsError::Http(r)) if r.status()==StatusCode::UNAUTHORIZED)
    );
    assert_eq!(host.count(), 0);
}

#[tokio::test]
async fn job_notifications_filter_replay_and_stop_on_revocation() {
    let host = Host::new(Limits::default()).await;
    let token = host
        .delegate(&["network.write", "jobs.read", "jobs.cancel"])
        .await;
    let id = host
        .auth
        .authenticate(&token, PrincipalKind::Api, None)
        .unwrap()
        .credential()
        .unwrap();
    let client = Client::new(&host.url).unwrap().bearer(token);
    let input = json!({"amount":3});
    let name = DeferredIncrement::<false>::NAME;
    let foreign = host.approved(name, input.clone()).await;
    let denied = client.read::<Job>("job.get", &foreign).await;
    assert!(matches!(denied, Err(e) if e.code == ErrorCode::NotFound));
    let mut staff = host.owner.events("job.get", 0).await.unwrap();
    let first = timeout(WAIT, staff.recv()).await.unwrap().unwrap();
    assert_eq!(first.topic, "job.changed");
    let plan = client.plan(name, &input).await.unwrap();
    let job = client
        .apply::<JobRef>(name, &input, plan.plan_id, None)
        .await
        .unwrap()
        .output;
    let second = timeout(WAIT, staff.recv()).await.unwrap().unwrap();
    let mut replay = client.events("job.get", 0).await.unwrap();
    assert_eq!(timeout(WAIT, replay.recv()).await.unwrap().unwrap(), second);
    assert_ne!(first.id, second.id);
    assert_eq!(
        client
            .read::<Vec<Job>>("job.list", &json!({}))
            .await
            .unwrap()
            .output
            .len(),
        1
    );
    host.approved("job.cancel", foreign).await;
    let registry = registry();
    assert!(
        registry
            .run_job_step(&host.store, |owner| host.auth.job_context(owner))
            .unwrap()
    );
    assert_eq!(host.count(), 3);
    let state = client.read::<Job>("job.get", &job).await.unwrap().output;
    assert_eq!(state.state, State::Committed);
    // Both the claim and publication are delivered, never the foreign cancellation.
    for _ in 0..2 {
        assert_eq!(
            timeout(WAIT, replay.recv()).await.unwrap().unwrap().topic,
            "job.changed"
        );
    }
    host.approved("token.revoke", json!({"token_id":id})).await;
    assert_eq!(
        timeout(WAIT, replay.recv())
            .await
            .unwrap()
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert!(client.events("job.get", first.cursor).await.is_err());
    assert!(client.read::<Job>("job.get", &job).await.is_err());
}

#[tokio::test]
async fn production_job_rechecks_the_reviewers_session_before_publication() {
    let host = Host::new(Limits::default()).await;
    let client = Client::new(&host.url)
        .unwrap()
        .bearer(host.delegate(&["network.write", "jobs.read"]).await);
    let name = DeferredIncrement::<true>::NAME;
    let registry = registry();
    for rotate in [false, true] {
        let input = json!({"amount":3});
        let plan = client.plan(name, &input).await.unwrap();
        let denied = client
            .apply::<JobRef>(name, &input, plan.plan_id, None)
            .await;
        assert!(matches!(denied, Err(e) if e.code == ErrorCode::Forbidden));
        host.approved(
            "plan.approve",
            json!({"plan_id": plan.plan_id, "digest":plan.digest}),
        )
        .await;
        let job = client
            .apply::<JobRef>(name, &input, plan.plan_id, None)
            .await
            .unwrap()
            .output;
        if rotate {
            host.auth.rotate_session(&host.session).unwrap();
        }
        assert!(
            registry
                .run_job_step(&host.store, |owner| host.auth.job_context(owner))
                .unwrap()
        );
        let status = client.read::<Job>("job.get", &job).await.unwrap().output;
        assert_eq!(
            status.state,
            if rotate {
                State::Failed
            } else {
                State::Committed
            }
        );
        assert_eq!(host.count(), 3);
    }
}

#[tokio::test]
async fn durable_replay_reports_a_cursor_ahead_of_the_store() {
    let host = Host::new(Limits::default()).await;
    increment(&host.owner).await;
    let tail = host.store.read(|tx| tx.outbox_tail()).unwrap();
    let mut stale = host.owner.events(Increment::NAME, tail + 1).await.unwrap();
    let error = timeout(WAIT, stale.recv()).await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);

    let mut live = host.owner.events(Increment::NAME, tail).await.unwrap();
    increment(&host.owner).await;
    let event = timeout(WAIT, live.recv()).await.unwrap().unwrap();
    assert!(event.cursor > tail);
}

#[tokio::test]
async fn live_and_replay_are_ordered_scoped_and_stable() {
    let host = Host::new(Limits::default()).await;
    let client = Client::new(&host.url)
        .unwrap()
        .bearer(host.delegate(&[Increment::CAPABILITY]).await);
    let mut live = client.events(Increment::NAME, 0).await.unwrap();
    increment(&client).await;
    let first = timeout(WAIT, live.recv()).await.unwrap().unwrap();
    drop(live);
    increment(&client.clone().with_scope(Scope::Namespace("other".into()))).await;
    increment(&client).await;
    increment(&client).await;
    let mut resumed = client.events(Increment::NAME, first.cursor).await.unwrap();
    let second = timeout(WAIT, resumed.recv()).await.unwrap().unwrap();
    assert_eq!(second.cursor, first.cursor + 2);
    let third = timeout(WAIT, resumed.recv()).await.unwrap().unwrap();
    assert_eq!(third.cursor, second.cursor + 1);
    assert_ne!(second.id, third.id);
    let mut replay = client.events(Increment::NAME, first.cursor).await.unwrap();
    assert_eq!(timeout(WAIT, replay.recv()).await.unwrap().unwrap(), second);
    increment(&client).await;
    assert_eq!(
        timeout(WAIT, resumed.recv()).await.unwrap().unwrap().cursor,
        third.cursor + 1
    );
}

#[tokio::test]
async fn a_full_ack_window_resets_only_the_stalled_subscriber() {
    let host = Host::new(Limits {
        event_window: 1,
        ack_timeout: Duration::from_millis(700),
        ..Default::default()
    })
    .await;
    let mut stalled = host.socket(&host.ticket().await, &host.url).await.unwrap();
    let mut healthy = host.owner.events(Increment::NAME, 0).await.unwrap();
    let mut last = 0;
    for _ in 0..3 {
        increment(&host.owner).await;
        let event = timeout(WAIT, healthy.recv()).await.unwrap().unwrap();
        assert!(event.cursor > last);
        last = event.cursor;
    }
    let mut frames = Vec::new();
    for _ in 0..2 {
        let message = timeout(WAIT, stalled.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        frames.push(serde_json::from_str::<EventFrame>(message.to_text().unwrap()).unwrap());
    }
    assert!(matches!(
        frames.as_slice(),
        [EventFrame::Event(_), EventFrame::Reset { after: 0 }]
    ));
    increment(&host.owner).await;
    assert!(timeout(WAIT, healthy.recv()).await.unwrap().unwrap().cursor > last);
}

#[tokio::test]
async fn revoked_role_ends_an_idle_stream_and_prevents_replay() {
    let host = Host::new(Limits::default()).await;
    let password = OperationId::generate().to_string();
    let account = host
        .approved(
            "account.create",
            json!({"handle":"editor","display_name":"Editor","password":password}),
        )
        .await;
    let mut role = json!({"role":"developer","account_id":account});
    host.approved("role.assign", role.clone()).await;
    host.auth.reset_password("editor", &password).unwrap();
    let session = host.auth.login("editor", &password, "fixture").unwrap();
    let client = Client::new(&host.url).unwrap().cookie(session.token);
    let mut stream = client.events(Increment::NAME, 0).await.unwrap();
    let input = json!({"amount":7});
    increment(&host.owner).await;
    let cursor = timeout(WAIT, stream.recv()).await.unwrap().unwrap().cursor;
    let plan = client.plan(Increment::NAME, &input).await.unwrap();
    role["remove"] = json!(true);
    host.approved("role.assign", role).await;
    let error = timeout(WAIT, stream.recv()).await.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    let denied = client
        .apply::<u32>(Increment::NAME, &input, plan.plan_id, None)
        .await;
    assert!(matches!(denied, Err(error) if error.code == ErrorCode::Forbidden));
    assert_eq!(host.count(), 1);
    increment(&host.owner).await;
    assert_eq!(
        client
            .events(Increment::NAME, cursor)
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::Forbidden
    );
    assert!(
        client
            .discover()
            .await
            .unwrap()
            .iter()
            .all(|op| op.name != Increment::NAME)
    );
}

#[tokio::test]
async fn pages_require_the_same_credential_query_and_revision() {
    let host = Host::new(Limits {
        page_size: 2,
        ..Default::default()
    })
    .await;
    let page = host.owner.discover_page(None).await.unwrap();
    assert_eq!(page.items.len(), 2);
    let cursor = page.next_cursor.unwrap();
    let all = host.owner.discover().await.unwrap();
    assert!(all.len() > 2);
    assert!(all.windows(2).all(|p| p[0].name < p[1].name));
    let api = Client::new(&host.url)
        .unwrap()
        .bearer(host.delegate(&["system.read"]).await);
    assert_eq!(
        api.discover_page(Some(&cursor)).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    let first = host
        .owner
        .read::<Vec<Value>>("role.list", &json!({}))
        .await
        .unwrap();
    assert_eq!(first.output.len(), 2);
    let request = CallRequest {
        cursor: first.next_cursor,
        ..Default::default()
    };
    let second = host
        .owner
        .invoke::<Vec<Value>>("role.list", &request)
        .await
        .unwrap();
    assert_ne!(first.output[0]["name"], second.output[0]["name"]);
    assert!(first.result_ref.is_some());
    assert_eq!(first.result_ref, second.result_ref);
    host.approved(
        "role.create",
        json!({"name":"new-role","capabilities":["system.read"]}),
    )
    .await;
    assert_eq!(
        host.owner
            .invoke::<Value>("role.list", &request)
            .await
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    );
}

#[tokio::test]
async fn a_temporary_password_reaches_only_the_choice_of_another_one() {
    let host = Host::new(Limits::default()).await;
    let first = OperationId::generate().to_string();
    let account = host
        .approved(
            "account.create",
            json!({"handle":"helper", "display_name":"Helper", "password":first}),
        )
        .await;
    host.approved(
        "role.assign",
        json!({"account_id":account, "role":"developer"}),
    )
    .await;
    let session = host.auth.login("helper", &first, "fixture").unwrap().token;
    let cookie = format!("atoll_session={session}");
    let get = |path: &str| {
        host.http
            .get(format!("{}{path}", host.url))
            .header("cookie", &cookie)
            .header("x-atoll-include-handle", "1")
            .send()
    };
    let catalog = get("/v1/operations").await.unwrap();
    assert_eq!(catalog.headers()["x-atoll-choose-password"], "1");
    let proof = get("/v1/session/csrf")
        .await
        .unwrap()
        .json::<CsrfToken>()
        .await
        .unwrap()
        .csrf;
    let post = |path: String, body: Value| {
        host.http
            .post(format!("{}{path}", host.url))
            .header("cookie", &cookie)
            .header("origin", &host.url)
            .header("x-atoll-csrf", &proof)
            .json(&body)
            .send()
    };
    let subscribe = json!({"operation":Increment::NAME});
    for response in [
        get("/v1/openapi.json").await.unwrap(),
        get("/v1/anything").await.unwrap(),
        post("/v1/uploads?kind=asset".into(), json!({}))
            .await
            .unwrap(),
        post("/v1/events/ticket".into(), subscribe).await.unwrap(),
        post(
            format!("/v1/operations/{}", Increment::NAME),
            json!({"mode":"plan","input":{"amount":1}}),
        )
        .await
        .unwrap(),
    ] {
        let url = response.url().path().to_owned();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{url}");
        let error = response.json::<ApiError>().await.unwrap();
        assert_eq!(error.message, "Choose your own password first", "{url}");
    }

    let copied = Client::new(&host.url).unwrap().cookie(&session);
    let own = OperationId::generate().to_string();
    let input = json!({"current_password":first, "new_password":own});
    let name = "account.password.change";
    let plan = copied.plan(name, &input).await.unwrap();
    let changed = host
        .http
        .post(format!("{}/v1/operations/{name}", host.url))
        .header("cookie", &cookie)
        .header("origin", &host.url)
        .header("x-atoll-csrf", &proof)
        .header("x-atoll-confirm-plan", &plan.digest)
        .json(&json!({"mode":"apply", "input":input, "plan_id":plan.plan_id}))
        .send()
        .await
        .unwrap();
    assert_eq!(changed.status(), StatusCode::OK);
    let renewed = changed.headers()["set-cookie"].to_str().unwrap().to_owned();
    assert!(renewed.contains("HttpOnly") && renewed.contains("SameSite=Strict"));
    let renewed = renewed.split(';').next().unwrap();
    let changed = changed.json::<Value>().await.unwrap();
    assert_eq!(changed["output"]["account_id"], account);
    assert!(changed["output"].get("token").is_none());
    // Whoever copied the cookie before the change is out.
    let refused = get("/v1/operations").await.unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    let error = copied.discover_page(None).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);

    let helper = Client::new(&host.url)
        .unwrap()
        .cookie(renewed.strip_prefix("atoll_session=").unwrap());
    let own = helper.discover_session().await.unwrap();
    assert!(!own.choose_password);
    let mut stream = helper.events(Increment::NAME, 0).await.unwrap();
    increment(&host.owner).await;
    timeout(WAIT, stream.recv()).await.unwrap().unwrap();

    // A new password from somebody else ends even an open live connection.
    host.approved(
        "account.password.reset",
        json!({"account_id":account, "password":OperationId::generate().to_string()}),
    )
    .await;
    assert!(timeout(WAIT, stream.recv()).await.unwrap().is_err());
    let error = helper.discover_page(None).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);
}

#[tokio::test]
async fn browser_login_sets_an_httponly_cookie_and_binds_the_csrf_proof() {
    let host = Host::new(Limits::default()).await;
    let password = OperationId::generate().to_string();
    host.approved(
        "account.create",
        json!({
            "handle":"staff", "display_name":"Staff", "password":password
        }),
    )
    .await;
    let login = format!("{}/v1/operations/auth.login", host.url);
    let input = json!({"handle":"staff","password":password});
    let post = |body: Value| {
        host.http
            .post(&login)
            .header("origin", &host.url)
            .json(&body)
    };
    let plan = post(json!({"mode":"plan","input":input}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let response = post(json!({"mode":"apply","input":input,"plan_id":plan["output"]["plan_id"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"));
    let result = response.json::<Value>().await.unwrap();
    assert!(result["output"].get("token").is_none());
    let cookie = cookie.split(';').next().unwrap();
    let logout = format!("{}/v1/operations/auth.logout", host.url);
    let forged = host
        .http
        .post(logout)
        .header("cookie", cookie)
        .header("origin", &host.url)
        .header("x-atoll-csrf", host.csrf().await)
        .json(&json!({"mode":"plan"}))
        .send()
        .await
        .unwrap();
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    let staff = Client::new(&host.url)
        .unwrap()
        .cookie(cookie.strip_prefix("atoll_session=").unwrap());
    assert!(staff.plan("auth.logout", &json!({})).await.is_ok());
}

#[tokio::test]
async fn audit_continuations_are_bound_to_unchanged_filters() {
    let host = Host::new(Limits::default()).await;
    // A repeated read has one row, a refusal has one each time.
    for _ in 0..3 {
        let refused = host.owner.read::<Value>("player.list", &json!({})).await;
        assert_eq!(refused.err().unwrap().code, ErrorCode::Forbidden);
    }
    let input = json!({"limit":1,"operation":"player.list"});
    let first = host
        .owner
        .read::<Value>("audit.query", &input)
        .await
        .unwrap();
    let cursor = first.next_cursor.unwrap();
    assert_eq!(first.output["next_cursor"], cursor.as_str());
    let mut request = CallRequest {
        input,
        cursor: Some(cursor),
        ..Default::default()
    };
    let second = host
        .owner
        .invoke::<Value>("audit.query", &request)
        .await
        .unwrap();
    assert_ne!(
        first.output["items"][0]["request_id"],
        second.output["items"][0]["request_id"]
    );
    request.input["operation"] = json!("auth.login");
    let error = host
        .owner
        .invoke::<Value>("audit.query", &request)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::Forbidden);
}

#[tokio::test]
async fn token_requests_do_not_draw_from_the_interactive_session_budget() {
    let host = Host::new(Limits {
        requests_per_minute: 1,
        ..Default::default()
    })
    .await;
    let token = host.delegate(&["system.read"]).await;
    let delegated = Client::new(&host.url).unwrap().bearer(token);
    delegated.discover_page(None).await.unwrap();
    assert_eq!(
        delegated.discover_page(None).await.unwrap_err().code,
        ErrorCode::RateLimited
    );
    host.owner.discover_page(None).await.unwrap();
}

#[tokio::test]
async fn rate_and_live_concurrency_are_per_subject() {
    // Each probe must make one request, even when discovery spans several pages.
    let host = Host::new(Limits {
        concurrent: 1,
        ..Default::default()
    })
    .await;
    let _stream = host.owner.events(Increment::NAME, 0).await.unwrap();
    let error = host.owner.discover_page(None).await.unwrap_err();
    assert!(error.retryable);
    assert_eq!(error.code, ErrorCode::RateLimited);
    let quota = Host::new(Limits {
        session_requests_per_minute: 1,
        page_size: 2,
        ..Default::default()
    })
    .await;
    // One HTTP request consumes one token. Full discovery can span many pages.
    quota.owner.discover_page(None).await.unwrap();
    assert_eq!(
        quota.owner.discover_page(None).await.unwrap_err().code,
        ErrorCode::RateLimited
    );
    // An immutable tile URL must still go through the management quota.
    let response = quota
        .http
        .get(format!(
            "{}/v1/maps/example/revision/tiles/report/key",
            quota.url
        ))
        .header("cookie", quota.cookie())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["cache-control"], "no-store");
}

#[tokio::test]
async fn a_request_over_the_limit_notes_nothing_about_its_credential() {
    let host = Host::new(Limits {
        requests_per_minute: 0,
        session_requests_per_minute: 60,
        ..Default::default()
    })
    .await;
    let token = host.delegate(&["system.read"]).await;
    let used = async || {
        let tokens: atoll_types::CallResponse<Vec<Value>> =
            host.owner.read("token.list", &json!({})).await.unwrap();
        let token = tokens.output.iter().find(|token| token["label"] == "test");
        token.unwrap()["last_used"].clone()
    };
    let delegated = Client::new(&host.url).unwrap().bearer(&token);
    for _ in 0..3 {
        let refused = delegated.discover_page(None).await.unwrap_err();
        assert_eq!(refused.code, ErrorCode::RateLimited);
    }
    assert_eq!(used().await, Value::Null);

    // Refused and invented credentials share a small budget of audit rows.
    // Beyond it they do not reach the writer at all.
    let invented = format!("atl_api_{}", "0".repeat(64));
    for token in [&token, &invented] {
        let client = Client::new(&host.url).unwrap().bearer(token);
        for _ in 0..10 {
            client.discover_page(None).await.unwrap_err();
        }
        let before = host.store.read(|tx| tx.outbox_tail()).unwrap();
        let rows = || {
            let table: Table<(), u64> = Table::new("auth.audit_head", 1);
            host.store.read(|tx| tx.get(table, &())).unwrap().unwrap()
        };
        let head = rows().value;
        for _ in 0..3 {
            client.discover_page(None).await.unwrap_err();
        }
        assert_eq!(rows().value, head);
        assert_eq!(host.store.read(|tx| tx.outbox_tail()).unwrap(), before);
    }

    // A signed-in browser without its proof is refused on record, and those
    // refusals count against the limit too.
    let mut last = StatusCode::OK;
    for _ in 0..120 {
        let response = host
            .http
            .post(format!("{}/v1/operations/{}", host.url, Increment::NAME))
            .header("cookie", host.cookie())
            .header("origin", &host.url)
            .json(&json!({"mode":"plan","input":{"amount":1}}))
            .send()
            .await
            .unwrap();
        last = response.status();
        if last == StatusCode::TOO_MANY_REQUESTS {
            break;
        }
        assert_eq!(last, StatusCode::FORBIDDEN);
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn only_a_signed_in_browser_that_asks_learns_its_own_handle() {
    let host = Host::new(Limits::default()).await;
    let token = host.delegate(&["system.read"]).await;
    let ask = async |credential: (&str, String), asked: bool| {
        let mut request = host
            .http
            .get(format!("{}/v1/operations", host.url))
            .header(credential.0, credential.1);
        if asked {
            request = request.header("x-atoll-include-handle", "1");
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let handle = response.headers().get("x-atoll-handle");
        handle.map(|value| value.to_str().unwrap().to_owned())
    };
    assert_eq!(
        ask(("cookie", host.cookie()), true).await.as_deref(),
        Some("owner")
    );
    assert_eq!(ask(("cookie", host.cookie()), false).await, None);
    let bearer = ("authorization", format!("Bearer {token}"));
    assert_eq!(ask(bearer, true).await, None);
}

#[tokio::test]
async fn a_session_learns_the_networks_of_its_own_roles_and_no_other() {
    let host = Host::new(Limits::default()).await;
    let password = OperationId::generate().to_string();
    let account = host
        .approved(
            "account.create",
            json!({"handle":"helper", "display_name":"Helper", "password":password}),
        )
        .await;
    let blind = json!({"name":"blind", "capabilities":["system.read"]});
    host.approved("role.create", blind).await;
    let network = NetworkId::generate();
    for (role, network) in [("viewer", network), ("blind", NetworkId::generate())] {
        let input = json!({"account_id":account, "role":role, "scope":{"network":network}});
        host.approved("role.assign", input).await;
    }
    let networks = async || {
        let token = host
            .auth
            .login("helper", &password, "fixture")
            .unwrap()
            .token;
        let session = Client::new(&host.url).unwrap().cookie(token);
        session.discover_session().await.unwrap().networks
    };
    // Whoever has to choose a password first reaches nothing yet.
    assert!(networks().await.is_empty());
    host.auth.reset_password("helper", &password).unwrap();
    assert_eq!(networks().await, [network]);
    // A role for the whole installation asks network.list.
    let owner = Client::new(&host.url).unwrap().cookie(&host.session);
    assert!(owner.discover_session().await.unwrap().networks.is_empty());
}

#[tokio::test]
async fn network_pickers_reveal_only_active_staff_with_the_requested_duty() {
    let host = Host::new(Limits::default()).await;
    let here = NetworkId::generate();
    let elsewhere = NetworkId::generate();
    let create = async |handle: &str, display: &str, role: &str, network: NetworkId| {
        let password = OperationId::generate().to_string();
        let id = host
            .approved(
                "account.create",
                json!({
                    "handle":handle,"display_name":display,"password":password
                }),
            )
            .await;
        let grant = json!({"account_id":id,"role":role,"scope":{"network":network}});
        host.approved("role.assign", grant.clone()).await;
        (id, password, grant)
    };
    let activate = |handle: &str, password: &str| {
        host.auth.reset_password(handle, password).unwrap();
        let session = host.auth.login(handle, password, "fixture").unwrap();
        Client::new(&host.url).unwrap().cookie(session.token)
    };
    let (reviewer, password, mut grant) = create("reviewer", "Watch", "moderator", here).await;
    let moderator = activate("reviewer", &password);
    let (answerer, password, _) = create("answerer", "Desk", "supporter", here).await;
    let (_, other, _) = create("unrelated", "Other", "supporter", elsewhere).await;
    activate("unrelated", &other);
    let readers = "support.responders";
    let moderators = "moderation.staff.candidates";
    let read = async |client: &Client, op: &str| {
        client.read::<Value>(op, &json!({})).await.map(|p| p.output)
    };
    let local = |client: &Client| client.clone().with_scope(Scope::Network(here));
    let owner = local(&host.owner);
    let self_id = host
        .auth
        .authenticate(&host.session, PrincipalKind::Staff, None)
        .unwrap()
        .id;
    let myself = json!({"id":self_id,"display_name":"You"});
    // A temporary password can only be used to choose a new one.
    assert_eq!(read(&owner, readers).await.unwrap(), json!([myself]));
    let helper = activate("answerer", &password);
    let choices = json!([{"id":answerer,"display_name":"Desk"}]);
    let eligible = read(&owner, readers).await.unwrap();
    let eligible = eligible.as_array().unwrap();
    assert_eq!(eligible.len(), 2);
    assert!(eligible.contains(&myself) && eligible.contains(&choices[0]));
    assert_eq!(
        read(&owner, moderators).await.unwrap(),
        json!([{"id":reviewer,"display_name":"Watch"}])
    );
    let shown = read(&local(&moderator), readers).await.unwrap();
    assert!(shown.as_array().unwrap().contains(&choices[0]));
    assert_eq!(shown.as_array().unwrap().len(), 2); // The global owner can answer too.
    assert!(!shown.to_string().contains("answerer"));
    // The owner's display name differs from the handle only in case.
    assert!(
        shown
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["display_name"] == "Staff member")
    );
    let denied = async |client: &Client, op: &str| {
        let mut error = read(client, op).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        error.details["trace_id"] = Value::Null;
        error
    };
    let anonymous = Client::new(&host.url).unwrap();
    let token = anonymous
        .clone()
        .bearer(host.delegate(&["support.assign", "moderation.staff"]).await);
    for op in [readers, moderators] {
        assert_eq!(
            read(&anonymous, op).await.unwrap_err().code,
            ErrorCode::Unauthorized
        );
        denied(&host.owner, op).await;
        denied(&local(&token), op).await;
        denied(&local(&helper), op).await;
        let wrong = moderator.clone().with_scope(Scope::Network(elsewhere));
        let missing = moderator
            .clone()
            .with_scope(Scope::Network(NetworkId::generate()));
        assert_eq!(denied(&wrong, op).await, denied(&missing, op).await);
    }
    denied(&local(&moderator), moderators).await;
    grant["remove"] = json!(true);
    host.approved("role.assign", grant).await;
    denied(&local(&moderator), readers).await;
    assert_eq!(read(&owner, moderators).await.unwrap(), json!([]));
    // Limits also apply to somebody who only issues sanctions. The Sanctions
    // role does not read reports.
    let (warden, password, _) = create("warden", "Gate", "duty.sanctions", here).await;
    assert_eq!(read(&owner, moderators).await.unwrap(), json!([]));
    activate("warden", &password);
    assert_eq!(
        read(&owner, moderators).await.unwrap(),
        json!([{"id":warden,"display_name":"Gate"}])
    );
    host.approved("account.disable", json!({"account_id":answerer}))
        .await;
    assert_eq!(read(&owner, readers).await.unwrap(), json!([myself]));
    assert_eq!(
        read(&local(&helper), readers).await.unwrap_err().code,
        ErrorCode::Unauthorized
    );
}

#[tokio::test]
async fn studio_erasure_confirmation_follows_the_owner_role_in_this_network() {
    let host = Host::new(Limits::default()).await;
    let password = OperationId::generate().to_string();
    let id = host
        .approved(
            "account.create",
            json!({
                "handle":"helper","display_name":"Helper","password":password
            }),
        )
        .await;
    let here = NetworkId::generate();
    let grant = json!({"account_id":id,"role":"owner","scope":{"network":here}});
    host.approved("role.assign", grant.clone()).await;
    let login = || {
        let session = host.auth.login("helper", &password, "fixture").unwrap();
        Client::new(&host.url).unwrap().cookie(session.token)
    };
    let can = async |client: Client| client.discover_session().await.unwrap().can_erase;
    assert!(!can(login().with_scope(Scope::Network(here))).await);
    host.auth.reset_password("helper", &password).unwrap();
    let session = login();
    assert!(!can(session.clone()).await);
    assert!(
        !can(session
            .clone()
            .with_scope(Scope::Network(NetworkId::generate())))
        .await
    );
    let scoped = session.with_scope(Scope::Network(here));
    assert!(can(scoped.clone()).await);
    let mut remove = grant;
    remove["remove"] = json!(true);
    host.approved("role.assign", remove).await;
    assert!(!can(scoped).await);
}

#[tokio::test]
async fn role_choices_follow_the_giver_the_network_and_the_temporary_password() {
    let host = Host::new(Limits::default()).await;
    let password = OperationId::generate().to_string();
    let actor = host
        .approved(
            "account.create",
            json!({
                "handle":"manager","display_name":"Manager","password":password
            }),
        )
        .await;
    host.approved("role.assign", json!({"account_id":actor,"role":"admin"}))
        .await;
    host.auth.reset_password("manager", &password).unwrap();
    let session = host.auth.login("manager", &password, "fixture").unwrap();
    let manager = Client::new(&host.url).unwrap().cookie(session.token);
    let input = json!({"handle":"helper","display_name":"Helper","password":OperationId::generate().to_string()});
    let plan = manager.plan("account.create", &input).await.unwrap();
    let helper = manager
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("account.create", &input, plan.plan_id, None)
        .await
        .unwrap()
        .output;
    let network = NetworkId::generate();
    let roles = async |client: &Client, input: Value| {
        client
            .read::<Vec<Value>>("role.list", &input)
            .await
            .unwrap()
            .output
    };
    let has = |list: &[Value], name: &str| list.iter().any(|r| r["name"] == name);
    assert!(has(&roles(&manager, json!({})).await, "supporter"));
    let invitation = json!({"assignable":{"network":network}});
    let choices = roles(&manager, invitation.clone()).await;
    assert!(!has(&choices, "supporter") && !has(&choices, "owner"));
    assert!(has(&choices, "builder") && has(&choices, "admin"));
    assert!(has(
        &roles(&host.owner, invitation.clone()).await,
        "supporter"
    ));
    // The list shows what a role gives there. The team, the audit log, backups
    // and private addresses belong to the whole installation.
    let rights = async |input: Value, name: &str| {
        let list = roles(&host.owner, input).await;
        let role = list.iter().find(|r| r["name"] == name).unwrap();
        serde_json::from_value::<Vec<String>>(role["capabilities"].clone()).unwrap()
    };
    for name in ["admin", "owner"] {
        let given = rights(invitation.clone(), name).await;
        assert!(given.iter().any(|right| right == "network.write"));
        for right in given {
            let area = right.split('.').next().unwrap();
            let elsewhere = ["auth", "audit", "backups"].contains(&area);
            assert!(
                !elsewhere && !right.ends_with(".private"),
                "{name}: {right}"
            );
        }
    }
    let given = rights(json!({"assignable":{}}), "admin").await;
    for right in ["auth.admin", "audit.read", "backups.run"] {
        assert!(given.iter().any(|item| item == right), "{right}");
    }
    let access = json!({"assignable":{"network":network,"account_id":helper}});
    assert!(!has(&roles(&host.owner, access.clone()).await, "supporter"));

    // The maker has now received the missing rights in just this network.
    let assignment = json!({"account_id":actor,"role":"supporter","scope":{"network":network}});
    host.approved("role.assign", assignment).await;
    assert!(has(&roles(&manager, invitation).await, "supporter"));
    assert!(!has(
        &roles(&manager, json!({"assignable":{}})).await,
        "supporter"
    ));
    assert!(has(&roles(&host.owner, access.clone()).await, "supporter"));
    let grant = json!({"account_id":helper,"role":"supporter","scope":{"network":network}});
    host.approved("role.assign", grant).await;
    assert!(!has(&roles(&host.owner, access).await, "supporter"));
}

#[tokio::test]
async fn network_directory_never_confers_installation_access_or_reveals_other_networks() {
    let host = Host::new(Limits::default()).await;
    let create = async |name: &str| {
        let output = host
            .approved(
                "network.create",
                json!({
                    "name":name, "budget":{"cpu_millis":1000,"memory_mib":1024}
                }),
            )
            .await;
        serde_json::from_value::<NetworkId>(output["id"].clone()).unwrap()
    };
    let reef = create("reef").await;
    let private = create("private").await;
    let password = OperationId::generate().to_string();
    let account = host
        .approved(
            "account.create",
            json!({
                "handle":"helper", "display_name":"Helper", "password":password
            }),
        )
        .await;
    let login = || {
        let session = host.auth.login("helper", &password, "fixture").unwrap();
        Client::new(&host.url).unwrap().cookie(session.token)
    };
    let directory = async |client: &Client| {
        client
            .read::<Value>("network.directory", &json!({}))
            .await
            .map(|page| page.output)
    };
    let anonymous = Client::new(&host.url).unwrap();
    assert_eq!(
        directory(&anonymous).await.unwrap_err().code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        directory(&login()).await.unwrap_err().code,
        ErrorCode::Forbidden
    );
    host.auth.reset_password("helper", &password).unwrap();
    let helper = login();
    let refused = async |client: &Client| {
        let mut error = directory(client).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        error.details["trace_id"] = Value::Null;
        error
    };
    let stranger = refused(&helper).await;
    let mut role = json!({"account_id":account,"scope":{"network":reef},"role":"viewer"});
    host.approved("role.assign", role.clone()).await;
    let one = json!([{"id":reef,"name":"reef"}]);
    assert_eq!(directory(&helper).await.unwrap(), one);
    // This person may issue tokens, but has no installation-wide read grant.
    host.approved(
        "role.create",
        json!({"name":"issuer","capabilities":["auth.tokens"]}),
    )
    .await;
    host.approved("role.assign", json!({"account_id":account,"role":"issuer"}))
        .await;
    let input = json!({"kind":"api","label":"catalog","scope":{"network":reef},
        "capabilities":["network.read"],
        "expires_at":Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()});
    let plan = helper.plan("token.create", &input).await.unwrap();
    let issued = helper
        .clone()
        .confirm(&plan.digest)
        .apply::<Value>("token.create", &input, plan.plan_id, None)
        .await
        .unwrap()
        .output;
    let token = anonymous.clone().bearer(issued["token"].as_str().unwrap());
    assert_eq!(directory(&token).await.unwrap(), one);
    assert!(
        matches!(helper.read::<Value>("network.list", &json!({})).await,
        Err(error) if error.code == ErrorCode::Forbidden)
    );
    for outside in [private, NetworkId::generate()] {
        let client = helper.clone().with_scope(Scope::Network(outside));
        assert_eq!(refused(&client).await, stranger);
    }
    let second = json!({"account_id":account,"scope":{"network":private},"role":"builder"});
    host.approved("role.assign", second.clone()).await;
    assert_eq!(
        directory(&helper).await.unwrap().as_array().unwrap().len(),
        2
    );
    assert_eq!(
        directory(&helper.clone().with_scope(Scope::Network(reef)))
            .await
            .unwrap(),
        one
    );
    host.approved(
        "role.assign",
        json!({"remove":true,"account_id":account,
        "scope":second["scope"],"role":"builder"}),
    )
    .await;
    assert_eq!(directory(&helper).await.unwrap(), one);
    role["remove"] = json!(true);
    host.approved("role.assign", role).await;
    assert_eq!(refused(&helper).await, stranger);
    refused(&token).await;
    host.approved("account.disable", json!({"account_id":account}))
        .await;
    assert_eq!(
        directory(&helper).await.unwrap_err().code,
        ErrorCode::Unauthorized
    );
    assert_eq!(
        directory(&token).await.unwrap_err().code,
        ErrorCode::Unauthorized
    );
}

#[tokio::test]
async fn network_directory_respects_the_tokens_own_audience_ceiling_scope_and_revocation() {
    let host = Host::new(Limits::default()).await;
    let create = async |name: &str| {
        let network = host
            .approved(
                "network.create",
                json!({
                    "name":name,"budget":{"cpu_millis":1000,"memory_mib":1024}
                }),
            )
            .await;
        serde_json::from_value::<NetworkId>(network["id"].clone()).unwrap()
    };
    let own = create("harbor").await;
    let other = create("lagoon").await;
    let issued = async |grant: &str| {
        host.approved(
            "token.create",
            json!({
                "kind":"api","label":"directory","scope":{"network":own},"capabilities":[grant],
                "expires_at":Timestamp::now().checked_add(Duration::from_secs(600)).unwrap()
            }),
        )
        .await
    };
    let api = |issued: &Value| {
        Client::new(&host.url)
            .unwrap()
            .bearer(issued["token"].as_str().unwrap())
    };
    let read = async |client: &Client| {
        client
            .read::<Value>("network.directory", &json!({}))
            .await
            .map(|page| page.output)
    };
    let blind = api(&issued("system.read").await);
    assert_eq!(read(&blind).await.unwrap_err().code, ErrorCode::Forbidden);
    let token = issued("network.read").await;
    let client = api(&token);
    assert_eq!(
        read(&client).await.unwrap(),
        json!([{"id":own,"name":"harbor"}])
    );
    assert!(
        matches!(client.read::<Value>("network.list", &json!({})).await,
        Err(error) if error.code == ErrorCode::Forbidden)
    );
    for outside in [other, NetworkId::generate()] {
        let wrong = client.clone().with_scope(Scope::Network(outside));
        assert_eq!(read(&wrong).await.unwrap_err().code, ErrorCode::Forbidden);
    }
    host.approved("token.revoke", json!({"token_id":token["id"]}))
        .await;
    assert_eq!(
        read(&client).await.unwrap_err().code,
        ErrorCode::Unauthorized
    );
}

#[tokio::test]
async fn an_ended_session_is_unauthorized_before_its_browser_proof_is_checked() {
    let host = Host::new(Limits::default()).await;
    let post = async || {
        let response = host
            .http
            .post(format!("{}/v1/operations/{}", host.url, Increment::NAME))
            .header("cookie", host.cookie())
            .header("origin", &host.url)
            .json(&json!({"mode":"plan","input":{"amount":1}}))
            .send()
            .await
            .unwrap();
        (
            response.status(),
            response.json::<ApiError>().await.unwrap(),
        )
    };
    let (status, error) = post().await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let guidance = error.details["guidance"].as_str().unwrap();
    assert!(
        guidance.to_lowercase().contains("x-atoll-csrf"),
        "{guidance}"
    );

    // A disabled account loses its open sessions in the same way.
    let password = OperationId::generate().to_string();
    let account = json!({"handle":"operator","display_name":"Operator","password":password});
    let account = host.approved("account.create", account).await;
    host.auth.reset_password("operator", &password).unwrap();
    let session = host.auth.login("operator", &password, "fixture").unwrap();
    let operator = Client::new(&host.url).unwrap().cookie(&session.token);
    operator.discover_page(None).await.unwrap();
    host.approved("account.disable", json!({"account_id":account}))
        .await;
    let error = operator
        .plan(Increment::NAME, &json!({"amount":1}))
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unauthorized);
    let response = host
        .http
        .post(format!("{}/v1/operations/{}", host.url, Increment::NAME))
        .header("cookie", format!("atoll_session={}", session.token))
        .header("origin", &host.url)
        .json(&json!({"mode":"plan","input":{"amount":1}}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let plan = host.owner.plan("auth.logout", &json!({})).await.unwrap();
    host.owner
        .apply::<Value>("auth.logout", &json!({}), plan.plan_id, None)
        .await
        .unwrap();
    let (status, error) = post().await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(error.code, ErrorCode::Unauthorized);
}
