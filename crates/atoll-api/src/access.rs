//! HTTP credential framing, browser policy and quotas shared by the routes.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_ops::{
    Context, Principal, PrincipalKind,
    auth::{Contract, Login},
    control::{NODE_ARTIFACT, NODE_ASSIGNMENTS, NODE_ENROLL, NODE_HEARTBEAT, NODE_REPORT},
};
use atoll_types::{ApiError, ErrorCode, OperationId, Scope};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{
        HeaderMap, Method, StatusCode,
        header::{AUTHORIZATION, CACHE_CONTROL, COOKIE, HeaderValue, ORIGIN},
    },
    middleware::Next,
    response::{IntoResponse, Response},
};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::{Api, Failure, internal, invalid};

pub(super) fn denied(next_step: &str) -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Access denied").with_guidance(next_step)
}

pub(super) fn unauthorized() -> ApiError {
    ApiError::new(ErrorCode::Unauthorized, "Authentication required")
}

pub(super) fn limited() -> ApiError {
    let mut error = ApiError::new(ErrorCode::RateLimited, "Request limit exceeded");
    error.retryable = true;
    error
}

struct Bucket {
    last: Instant,
    available: f64,
    slots: Arc<Semaphore>,
}

#[derive(Default)]
pub(super) struct Quotas(Mutex<HashMap<String, Bucket>>);

impl Quotas {
    pub(super) fn enter(&self, subject: &str, api: &Api) -> Result<OwnedSemaphorePermit, ApiError> {
        let now = Instant::now();
        let limit = f64::from(api.limits.requests_per_minute);
        let concurrency = api.limits.concurrent.min(Semaphore::MAX_PERMITS);
        let mut buckets = self.0.lock().map_err(|_| internal())?;
        if !buckets.contains_key(subject) {
            buckets.retain(|_, bucket| {
                now.duration_since(bucket.last) < Duration::from_secs(60)
                    || bucket.slots.available_permits() != concurrency
            });
        }
        let bucket = buckets.entry(subject.into()).or_insert_with(|| Bucket {
            last: now,
            available: limit,
            slots: Arc::new(Semaphore::new(concurrency)),
        });
        bucket.available = (bucket.available
            + now.duration_since(bucket.last).as_secs_f64() * limit / 60.0)
            .min(limit);
        bucket.last = now;
        if bucket.available < 1.0 {
            return Err(limited());
        }
        bucket.available -= 1.0;
        bucket
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| limited())
    }
}

pub(super) fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>, ApiError> {
    let mut all = headers.get_all(name).iter();
    let value = all
        .next()
        .map(|h| h.to_str().map_err(|_| invalid("Invalid header encoding")))
        .transpose()?;
    if all.next().is_some() {
        return Err(invalid("Duplicate request header"));
    }
    Ok(value)
}

fn session(headers: &HeaderMap) -> Result<Option<&str>, ApiError> {
    let mut found = None;
    for cookie in headers.get_all(COOKIE) {
        for pair in cookie.to_str().map_err(|_| unauthorized())?.split(';') {
            if let Some(value) = pair.trim().strip_prefix("atoll_session=")
                && found.replace(value).is_some()
            {
                return Err(unauthorized());
            }
        }
    }
    Ok(found)
}

pub(super) fn csrf(headers: &HeaderMap) -> Result<String, ApiError> {
    let cookie = session(headers)?.ok_or_else(unauthorized)?;
    // The session has 256 bits of entropy. Rotation changes the proof, and a
    // proof alone is not a credential. Never expose the HttpOnly cookie to JS.
    Ok(hex::encode(blake3::derive_key(
        "atoll session csrf v1",
        cookie.as_bytes(),
    )))
}

pub(super) fn origin(api: &Api, headers: &HeaderMap, required: bool) -> Result<(), ApiError> {
    match header(headers, ORIGIN.as_str())? {
        None if !required => Ok(()),
        Some(value) if value != "null" && api.origin.as_deref() == Some(value) => Ok(()),
        _ => Err(denied(
            "Send this host's own origin in the Origin header. In a browser, open Studio on the address the host was started with (--origin).",
        )),
    }
}

pub(super) fn node_operation(name: &str) -> bool {
    matches!(
        name,
        NODE_ASSIGNMENTS
            | atoll_ops::control::NODE_SECRETS
            | NODE_REPORT
            | NODE_HEARTBEAT
            | NODE_ENROLL
            | NODE_ARTIFACT
            | atoll_ops::control::NODE_MAP
            | atoll_ops::follow::NODE_CONTENT
            | atoll_ops::control::NODE_RESULTS
            | atoll_ops::control::NODE_LIVE
            | atoll_ops::instances::NODE_ACCESS
    )
}

// A credential lookup records its own failure. Other rejections before
// dispatch record only the authenticated subject (if any) and a trusted name.
pub(super) enum Attempt {
    Anonymous,
    Credential,
    Identified(Principal),
}

impl Attempt {
    pub(super) async fn audit(
        &self,
        api: &Api,
        operation: &'static str,
        trace: OperationId,
        reason: ErrorCode,
    ) -> Result<(), ApiError> {
        let principal = match self {
            Self::Anonymous => None,
            Self::Credential => return Ok(()),
            Self::Identified(principal) => Some(principal.clone()),
        };
        let auth = api.auth.clone();
        tokio::task::spawn_blocking(move || {
            auth.record_refusal(principal.as_ref(), operation, trace, reason)
        })
        .await
        .map_err(|_| internal())?
    }

    pub(super) async fn finish(
        &self,
        api: &Api,
        operation: &'static str,
        trace: OperationId,
        result: Result<Response, ApiError>,
    ) -> Response {
        match result {
            Ok(response) => response,
            Err(error) => {
                let error = if matches!(error.code, ErrorCode::Internal | ErrorCode::Unavailable) {
                    error
                } else {
                    self.audit(api, operation, trace, error.code)
                        .await
                        .err()
                        .unwrap_or(error)
                };
                Failure::new(trace, error).into_response()
            }
        }
    }

    pub(super) async fn status(
        &self,
        api: &Api,
        operation: &'static str,
        trace: OperationId,
        status: StatusCode,
    ) -> Result<(), ApiError> {
        let reason = match status {
            StatusCode::UNAUTHORIZED => ErrorCode::Unauthorized,
            StatusCode::FORBIDDEN => ErrorCode::Forbidden,
            StatusCode::TOO_MANY_REQUESTS => ErrorCode::RateLimited,
            _ => return Ok(()),
        };
        self.audit(api, operation, trace, reason).await
    }
}

async fn authenticate(
    api: &Api,
    request: &mut Request,
    trace: OperationId,
    attempt: &mut Attempt,
) -> Result<Context, ApiError> {
    let headers = request.headers();
    let post = request.method() == Method::POST;
    let operation = request
        .uri()
        .path()
        .strip_prefix("/v1/operations/")
        .filter(|_| post);
    let bearer = header(headers, AUTHORIZATION.as_str())?;
    // A login can replace an expired cookie. Only this operation receives an
    // anonymous context. Authenticator also limits previews and login attempts.
    if operation == Some(Login::NAME) && bearer.is_none() {
        origin(api, headers, false)?;
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map_or_else(|| "local".into(), |addr| addr.0.ip().to_string());
        return Ok(api.auth.anonymous(&peer));
    }
    let (secret, kind) = match (bearer, session(headers)?) {
        (Some(value), None) => {
            let (_, token) = value
                .split_once(' ')
                .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
                .ok_or_else(unauthorized)?;
            // Select the audience from the endpoint, never a bearer prefix.
            let audience = if operation.is_some_and(node_operation) {
                PrincipalKind::Node
            } else {
                PrincipalKind::Api
            };
            (token, audience)
        }
        (None, Some(value)) => {
            origin(api, headers, post)?;
            if post {
                let expected = csrf(headers)?;
                let proven = header(headers, "x-atoll-csrf")?
                    .is_some_and(|proof| bool::from(proof.as_bytes().ct_eq(expected.as_bytes())));
                if !proven {
                    // A client whose session ended cannot obtain a proof any
                    // more. Tell it to sign in instead of asking for one.
                    let (auth, secret) = (api.auth.clone(), value.to_owned());
                    *attempt = Attempt::Credential;
                    let principal = tokio::task::spawn_blocking(move || {
                        auth.authenticate_request(&secret, PrincipalKind::Staff, None, trace, true)
                    })
                    .await
                    .map_err(|_| internal())??;
                    *attempt = Attempt::Identified(principal);
                    return Err(denied(
                        "Read a proof from GET /v1/session/csrf with the same session cookie and send it in the X-Atoll-CSRF header.",
                    ));
                }
            }
            (value, PrincipalKind::Staff)
        }
        _ => return Err(unauthorized()),
    };
    let scope: Option<Scope> = header(headers, "x-atoll-scope")?
        .map(serde_json::from_str)
        .transpose()
        .map_err(|_| invalid("Invalid scope"))?;
    let secret = secret.to_owned();
    let auth = api.auth.clone();
    // The staff client obtains a stateless CSRF proof before every POST,
    // including a write-free scan. Leave activity tracking to the operation.
    let snapshot = operation.is_some_and(|name| api.registry.write_free_scan(name))
        || (request.method() == Method::GET && request.uri().path() == "/v1/session/csrf");
    *attempt = Attempt::Credential;
    tokio::task::spawn_blocking(move || {
        let principal = auth.authenticate_request(&secret, kind, scope, trace, snapshot)?;
        Ok::<_, ApiError>(auth.context(principal))
    })
    .await
    .map_err(|_| internal())?
}

pub(super) async fn guard(
    State(api): State<Arc<Api>>,
    mut request: Request,
    next: Next,
) -> Response {
    let trace = OperationId::generate();
    let path = request.uri().path();
    let operation = path
        .strip_prefix("/v1/operations/")
        .and_then(|name| api.registry.descriptor(name))
        .map_or_else(
            || match path {
                "/v1/events" => "events.upgrade",
                "/v1/events/ticket" => "events.ticket",
                "/v1/session/csrf" => "auth.csrf",
                "/v1/uploads" => "uploads.create",
                _ if path.starts_with("/v1/uploads/") => "uploads.part",
                _ => "rest.authorize",
            },
            |op| op.name,
        );
    let endpoint = matches!(
        path,
        "/v1/events/ticket" | "/v1/session/csrf" | "/v1/operations" | "/v1/uploads"
    ) || path.starts_with("/v1/uploads/");
    let mut attempt = Attempt::Anonymous;
    request.extensions_mut().insert(trace);
    let result = async {
        // The upgrade authenticates with a single-use ticket and holds its
        // own quota permit for the lifetime of the socket.
        if request.uri().path() == "/v1/events" && request.method() == Method::GET {
            let response = next.run(request).await;
            attempt
                .status(&api, operation, trace, response.status())
                .await?;
            return Ok(response);
        }
        let mut ctx = authenticate(&api, &mut request, trace, &mut attempt).await?;
        ctx.request_id = trace;
        attempt = Attempt::Identified(ctx.principal.clone());
        let _permit = api.quotas.enter(&ctx.principal.id, &api)?;
        request.extensions_mut().insert(ctx);
        let response = next.run(request).await;
        // Registered operations, tiles and assets already audit in dispatch.
        if endpoint {
            attempt
                .status(&api, operation, trace, response.status())
                .await?;
        }
        Ok::<_, ApiError>(response)
    }
    .await;
    let mut response = attempt.finish(&api, operation, trace, result).await;
    // Only the authenticated immutable artifact adapter opts into private
    // caching. Errors and all other management responses remain no-store.
    let cache = if response
        .extensions()
        .get::<crate::tiles::Immutable>()
        .is_some()
    {
        "private, no-cache, immutable"
    } else {
        "no-store"
    };
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    if !response.headers().contains_key("x-trace-id") {
        crate::trace_header(&mut response, trace);
    }
    response
}
