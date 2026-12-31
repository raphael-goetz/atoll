//! Authenticated v1 HTTP and WebSocket adapters for the Atoll operation registry.
//! Bind [Api::router] with socket connect info so login limits use the real peer.

mod access;
mod discord;
mod events;
mod mcp;
mod openapi;
pub mod packs;
mod pages;
mod tiles;
mod uploads;

pub use atoll_pack::host::{PackObservations, PublicBaseUrl};
pub use openapi::document;

use std::{sync::Arc, time::Duration};

use atoll_auth::Authenticator;
use atoll_ops::{
    Call, Context, Mode, PrincipalKind, Registry, Risk,
    auth::{ChangePassword, Contract, Login, Logout},
};
use atoll_store::Store;
use atoll_types::{
    ApiError, CallRequest, CallResponse, CsrfToken, Cursor, ErrorCode, OperationId, Page,
};
use axum::{
    Extension, Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{
        HeaderMap, StatusCode,
        header::{HeaderValue, ORIGIN, SET_COOKIE},
    },
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor, value::MapAccessDeserializer};
use serde_json::Value;

use pages::Pages;

/// Management request and subscription budgets.
#[derive(Clone, Copy)]
pub struct Limits {
    /// Maximum JSON request size in bytes.
    pub body_bytes: usize,
    /// Capacity and refill per minute per subject outside browser sessions.
    pub requests_per_minute: u32,
    /// Capacity and refill per minute for a signed-in browser session.
    pub session_requests_per_minute: u32,
    /// Maximum active HTTP requests and live subscriptions per subject.
    pub concurrent: usize,
    /// Maximum descriptors or top-level list items per response.
    pub page_size: usize,
    /// Serialized byte budget for a discovery page, or for a top-level read
    /// list with its continuation. A page ends before the next item would
    /// exceed it but always holds at least one item.
    pub page_bytes: usize,
    /// Maximum outstanding deliveries per subscriber.
    pub event_window: usize,
    /// Deadline to free space once the acknowledgement window fills.
    pub ack_timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            body_bytes: 256 * 1024,
            requests_per_minute: 240,
            session_requests_per_minute: 1_200,
            concurrent: 16,
            page_size: 100,
            page_bytes: 512 * 1024,
            event_window: 32,
            ack_timeout: Duration::from_secs(5),
        }
    }
}

/// A registry, authenticator and durable event source for one installation.
pub struct Api {
    registry: Arc<Registry>,
    auth: Authenticator,
    store: Store,
    origin: Option<String>,
    pack_base: Option<PublicBaseUrl>,
    pack_observations: Option<PackObservations>,
    chat_history: Option<atoll_chat::evidence::History>,
    java: Option<atoll_ops::control::JavaListener>,
    bedrock: Option<atoll_ops::bedrock::Host>,
    builds: Option<atoll_ops::build::Builds>,
    games: Option<atoll_ops::games::Lab>,
    pack_limits: packs::PackLimits,
    mcp: Option<mcp::Listener>,
    limits: Limits,
    quotas: access::Quotas,
    tickets: events::Tickets,
    uploads: atoll_ops::uploads::Uploads,
}

impl Api {
    /// Share the same embedded store for credentials, mutations and subscriptions.
    pub fn new(registry: impl Into<Arc<Registry>>, store: Store) -> Self {
        let registry = registry.into();
        // The route, the operations and the job loop's sweep share one policy.
        let uploads = registry.uploads().clone();
        Self {
            registry,
            auth: Authenticator::new(store.clone()),
            store,
            origin: None,
            pack_base: None,
            pack_observations: None,
            chat_history: None,
            java: None,
            bedrock: None,
            builds: None,
            games: None,
            pack_limits: packs::PackLimits::default(),
            mcp: None,
            limits: Limits::default(),
            quotas: access::Quotas::default(),
            tickets: events::Tickets::default(),
            uploads,
        }
    }

    /// Install a host-configured authenticator for this store, e.g. with a second factor.
    pub fn with_authenticator(mut self, auth: Authenticator) -> Self {
        self.auth = auth;
        self
    }

    /// Trust exactly this serialized browser origin. Browser POSTs fail closed by default.
    pub fn with_origin(mut self, origin: String) -> Self {
        self.origin = Some(origin);
        self
    }

    /// Advertise this trusted public base and set separate public download budgets.
    /// By default the API uses its configured origin or the local listener default.
    pub fn with_pack_host(mut self, base: PublicBaseUrl, limits: packs::PackLimits) -> Self {
        self.pack_base = Some(base);
        self.pack_limits = limits;
        self
    }

    /// Attach live, bounded application results from a trusted local proxy.
    pub fn with_pack_observations(mut self, observations: PackObservations) -> Self {
        self.pack_observations = Some(observations);
        self
    }

    /// Share the local listener's network-bound history with audited operations.
    pub fn with_chat_history(mut self, history: atoll_chat::evidence::History) -> Self {
        self.chat_history = Some(history);
        self
    }

    /// Advertise the local Java proxy only in its own network.
    pub fn with_java_listener(mut self, java: atoll_ops::control::JavaListener) -> Self {
        self.java = Some(java);
        self
    }

    /// Share the local Bedrock listener's observations with its network.
    pub fn with_bedrock_listener(mut self, bedrock: atoll_ops::bedrock::Host) -> Self {
        self.bedrock = Some(bedrock);
        self
    }

    /// Let the build operations reach the build worlds that this process hosts.
    pub fn with_builds(mut self, builds: atoll_ops::build::Builds) -> Self {
        self.builds = Some(builds);
        self
    }

    /// Let the game operations check and test components on this host.
    pub fn with_games(mut self, games: atoll_ops::games::Lab) -> Self {
        self.games = Some(games);
        self
    }

    /// Override upload size limits, quotas and expiry for this host. The
    /// registry's background sweep uses the same limits.
    pub fn with_upload_limits(self, limits: atoll_ops::uploads::UploadLimits) -> Self {
        self.uploads.configure(limits);
        self
    }

    fn operation_context(&self, mut ctx: Context) -> Context {
        ctx = ctx.with_service(self.uploads.clone());
        // Tern dispatches its plans through this registry as the caller.
        ctx = ctx.with_service(atoll_ops::assistant::AssistantHost::new(
            self.registry.clone(),
        ));
        if let Some(history) = &self.chat_history {
            ctx = ctx.with_service(history.clone());
        }
        if let Some(java) = &self.java {
            ctx = ctx.with_service(java.clone());
        }
        if let Some(bedrock) = &self.bedrock {
            ctx = ctx.with_service(bedrock.clone());
        }
        if let Some(builds) = &self.builds {
            ctx = ctx.with_service(builds.clone());
        }
        if let Some(games) = &self.games {
            ctx = ctx.with_service(games.clone());
        }
        if let Some(observations) = &self.pack_observations {
            ctx = ctx.with_service(observations.clone());
        }
        match &self.pack_base {
            Some(base) => ctx.with_service(base.clone()),
            None => ctx,
        }
    }

    /// Override request and subscription budgets.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Expose management routes and the public pack host without opening a listener.
    pub fn router(mut self) -> Router {
        if self.pack_base.is_none() {
            self.pack_base = self
                .origin
                .as_deref()
                .and_then(|origin| origin.parse().ok());
        }
        let api = Arc::new(self);
        let routes = Router::new()
            .route("/v1/operations", get(list))
            .route("/v1/operations/{name}", post(call))
            .route(tiles::TILE, get(tiles::get))
            .route(tiles::ATLAS, get(tiles::atlas))
            .route(tiles::THUMBNAIL, get(tiles::thumbnail))
            .route(uploads::UPLOADS, post(uploads::upload))
            .route(uploads::PARTS, post(uploads::part))
            .route(uploads::ASSET, get(uploads::asset))
            .route("/v1/session/csrf", get(csrf_token))
            .route("/v1/events/ticket", post(events::ticket))
            .route("/v1/events", get(events::upgrade))
            .route("/v1/openapi.json", get(openapi))
            .method_not_allowed_fallback(wrong_method)
            .fallback(unknown_route)
            .layer(DefaultBodyLimit::max(api.limits.body_bytes))
            .layer(middleware::from_fn_with_state(api.clone(), access::guard));
        // MCP accepts a different audience and never consumes session cookies.
        // Add it outside the REST authentication layer.
        let routes = if api.mcp.is_some() {
            routes.route("/v1/mcp", axum::routing::any(mcp::handle))
        } else {
            routes
        };
        // Java clients have no management credential. Keep the download route
        // outside both the authentication and no-store response middleware.
        let downloads = packs::router(
            atoll_pack::host::PackHost::new(api.store.clone()),
            api.pack_limits,
        );
        // Discord signs its requests instead. Without a configured application
        // this route answers 404 for every network.
        let interactions = discord::router(api.auth.clone());
        routes.with_state(api).merge(downloads).merge(interactions)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Discovery {
    cursor: Option<Cursor>,
}

async fn list(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    headers: HeaderMap,
    query: Result<Query<Discovery>, QueryRejection>,
) -> Result<Response, Failure> {
    let trace = ctx.request_id;
    let Query(query) =
        query.map_err(|_| Failure::new(trace, invalid("Invalid discovery query")))?;
    tokio::task::spawn_blocking(move || {
        let catalog = api.registry.catalog(&ctx)?;
        let mut items = catalog.descriptors();
        let pages = Pages::new(
            &ctx.principal,
            "",
            &Value::Null,
            query.cursor.as_ref(),
            &api.limits,
        )?;
        let (next_cursor, _) = pages.slice(&mut items, discovery_envelope()?)?;
        let mut response = Json(Page { items, next_cursor }).into_response();
        // Only session discovery asks for the signed-in name. Keep it
        // out of descriptors, cursor contents and ordinary catalog reads.
        if query.cursor.is_none()
            && headers
                .get("x-atoll-include-handle")
                .is_some_and(|v| v == "1")
            && let Some(handle) = api.auth.session_handle(&ctx.principal)?
        {
            let mut value = HeaderValue::from_str(&handle).map_err(|_| internal())?;
            value.set_sensitive(true);
            response.headers_mut().insert("x-atoll-handle", value);
            if api.auth.session_can_erase(&ctx.principal)? {
                response
                    .headers_mut()
                    .insert("x-atoll-can-erase", HeaderValue::from_static("1"));
            }
            let networks = api.auth.session_networks(&ctx.principal)?;
            if !networks.is_empty() {
                let ids: Vec<_> = networks.iter().map(ToString::to_string).collect();
                let ids = HeaderValue::from_str(&ids.join(",")).map_err(|_| internal())?;
                response.headers_mut().insert("x-atoll-networks", ids);
            }
            if api.auth.must_choose_password(&ctx.principal) {
                response
                    .headers_mut()
                    .insert("x-atoll-choose-password", HeaderValue::from_static("1"));
            }
        }
        Ok(response)
    })
    .await
    .unwrap_or_else(|_| Err(internal()))
    .map_err(|e| Failure::new(trace, e))
}

/// Serialized bytes of a discovery page outside its list and continuation.
fn discovery_envelope() -> Result<usize, ApiError> {
    let empty = serde_json::to_vec(&Page::<()> {
        items: Vec::new(),
        next_cursor: None,
    })
    .map_err(|_| internal())?;
    Ok(empty.len().saturating_sub("[]".len() + "null".len()))
}

async fn openapi(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
) -> Result<Json<Value>, Failure> {
    let trace = ctx.request_id;
    tokio::task::spawn_blocking(move || {
        let catalog = api.registry.catalog(&ctx)?;
        let items = catalog.descriptors();
        let mut doc = document(items.iter().map(|item| item.as_ref()));
        let events = api.registry.public_events(&ctx)?;
        if !events.is_empty() {
            doc["x-atoll-events"] = serde_json::to_value(events).map_err(|_| internal())?;
        }
        Ok::<_, ApiError>(Json(doc))
    })
    .await
    .map_err(|_| Failure::new(trace, internal()))?
    .map_err(|e| Failure::new(trace, e))
}

async fn csrf_token(
    Extension(ctx): Extension<Context>,
    headers: HeaderMap,
) -> Result<Json<CsrfToken>, Failure> {
    access::csrf(&headers)
        .map(|csrf| Json(CsrfToken { csrf }))
        .map_err(|e| Failure::new(ctx.request_id, e))
}
// Serde also accepts positional arrays (including `[]`) as a struct. Require
// an object on the wire and let CallRequest reject duplicate and unknown fields.
struct OperationBody(CallRequest);

impl<'de> Deserialize<'de> for OperationBody {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = OperationBody;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an operation request object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                CallRequest::deserialize(MapAccessDeserializer::new(map)).map(OperationBody)
            }
        }

        deserializer.deserialize_map(Object)
    }
}

async fn unknown_route(Extension(trace): Extension<OperationId>) -> Failure {
    Failure::new(
        trace,
        ApiError::new(ErrorCode::NotFound, "Unknown API route"),
    )
}

async fn wrong_method(Extension(trace): Extension<OperationId>) -> Failure {
    Failure::invalid(
        trace,
        StatusCode::METHOD_NOT_ALLOWED,
        "Method not allowed on this route",
    )
}

async fn call(
    State(api): State<Arc<Api>>,
    Extension(mut ctx): Extension<Context>,
    headers: HeaderMap,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<OperationBody>, JsonRejection>,
) -> Result<Response, Failure> {
    let trace = ctx.request_id;
    let Path(name) =
        path.map_err(|e| Failure::invalid(trace, e.status(), "Invalid operation name"))?;
    let Json(OperationBody(request)) = body.map_err(|e| Failure::json(trace, e))?;
    if let Some(key) = request.idempotency_key {
        if request.mode != Mode::Apply {
            return Err(Failure::new(
                trace,
                invalid("Idempotency keys require apply"),
            ));
        }
        ctx.request_id = key;
    }
    let trace = ctx.request_id;
    invoke(&api, api.operation_context(ctx), &name, &headers, request)
        .await
        .map_err(|e| Failure::new(trace, e))
}

async fn invoke(
    api: &Api,
    mut ctx: Context,
    name: &str,
    headers: &HeaderMap,
    request: CallRequest,
) -> Result<Response, ApiError> {
    if let Some(digest) = access::header(headers, "x-atoll-confirm-plan")? {
        if ctx.principal.kind() != PrincipalKind::Staff || request.mode != Mode::Apply {
            let operation = api
                .registry
                .descriptor(name)
                .map_or("rest.authorize", |op| op.name);
            access::Attempt::Identified(ctx.principal.clone())
                .audit(api, operation, ctx.request_id, ErrorCode::Forbidden)
                .await?;
            return Err(access::denied(
                "Only a staff session can confirm a plan with X-Atoll-Confirm-Plan, and only with mode apply. With another credential, ask a staff member to confirm the plan with plan.approve.",
            ));
        }
        let plan = request
            .plan_id
            .ok_or_else(|| invalid("Confirmation requires a plan"))?;
        let reviewer = ctx.principal.clone();
        ctx = ctx.with_confirmation(plan, digest, &reviewer);
    }
    // The single-use token returned with a plan issued on an agent surface,
    // such as Tern in Studio. The registry checks it against the stored plan,
    // its input and this caller at commit.
    if let Some(token) = access::header(headers, "x-atoll-approval-token")? {
        if request.mode != Mode::Apply || request.plan_id.is_none() {
            return Err(invalid("Approval tokens require apply with a plan"));
        }
        ctx = ctx.with_approval_token(token);
    }
    let mut summary = String::new();
    let mut pages = None;
    let call = Call {
        input: request.input,
        mode: request.mode,
        plan_id: request.plan_id,
    };
    let mut output = api
        .registry
        .dispatch_with_input(&ctx, name, call, |descriptor, input| {
            summary = descriptor.summary.to_owned();
            if descriptor.risk == Risk::Read {
                let query = Pages::new(
                    &ctx.principal,
                    name,
                    input,
                    request.cursor.as_ref(),
                    &api.limits,
                )?;
                query.prepare(descriptor, input)?;
                pages = Some((query, pages::domain_page(descriptor)));
            } else if request.cursor.is_some() {
                return Err(invalid("Only reads accept a continuation"));
            }
            Ok(())
        })
        .await?;
    let (next_cursor, result_ref) = if let Some((pages, domain)) = pages {
        pages.finish(domain, &mut output)?
    } else {
        (None, None)
    };
    let cookie = if request.mode == Mode::Apply && headers.contains_key(ORIGIN) {
        let secure = if api
            .origin
            .as_deref()
            .is_some_and(|o| o.starts_with("https://"))
        {
            "; Secure"
        } else {
            ""
        };
        let attributes = format!("Path=/v1; HttpOnly; SameSite=Strict{secure}");
        // Both answer with the secret of the caller's session.
        if [Login::NAME, ChangePassword::NAME].contains(&name) {
            let token = output
                .as_object_mut()
                .and_then(|o| o.remove("token"))
                .ok_or_else(internal)?;
            Some(format!(
                "atoll_session={}; {attributes}",
                token.as_str().ok_or_else(internal)?
            ))
        } else if name == Logout::NAME {
            Some(format!("atoll_session=; Max-Age=0; {attributes}"))
        } else {
            None
        }
    } else {
        None
    };
    let mut response = Json(CallResponse {
        output,
        trace_id: ctx.request_id,
        summary,
        next_cursor,
        result_ref,
    })
    .into_response();
    if let Some(cookie) = cookie {
        let mut value = HeaderValue::from_str(&cookie).map_err(|_| internal())?;
        value.set_sensitive(true);
        response.headers_mut().insert(SET_COOKIE, value);
    }
    trace_header(&mut response, ctx.request_id);
    Ok(response)
}

fn trace_header(response: &mut Response, id: OperationId) {
    if let Ok(value) = HeaderValue::from_str(&id.to_string()) {
        response.headers_mut().insert("x-trace-id", value);
    }
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn internal() -> ApiError {
    ApiError::new(ErrorCode::Internal, "API request could not be completed")
}

struct Failure(StatusCode, ApiError);

impl Failure {
    fn new(trace: OperationId, error: ApiError) -> Self {
        let status = match error.code {
            ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::Conflict => StatusCode::CONFLICT,
            ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Self(status, error.with_trace(trace))
    }

    fn invalid(trace: OperationId, status: StatusCode, message: &'static str) -> Self {
        Self(status, invalid(message).with_trace(trace))
    }

    fn json(trace: OperationId, error: JsonRejection) -> Self {
        // Axum rejection text can include submitted values.
        let message = match error.status() {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => "Use Content-Type application/json",
            StatusCode::PAYLOAD_TOO_LARGE => "Reduce the request body size",
            _ => "Send a JSON object matching the request schema",
        };
        Self::invalid(trace, error.status(), message)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let trace = self.1.trace_id();
        let mut response = (self.0, Json(self.1)).into_response();
        if let Some(trace) = trace {
            trace_header(&mut response, trace);
        }
        response
    }
}
