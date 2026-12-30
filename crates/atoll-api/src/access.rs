//! HTTP credential framing, browser policy and quotas shared by the routes.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_ops::{
    Context, Principal, PrincipalKind,
    auth::{ChangePassword, Contract, Login, Logout, NetworkDirectory},
    control::{NODE_ARTIFACT, NODE_ASSIGNMENTS, NODE_ENROLL, NODE_HEARTBEAT, NODE_REPORT},
};
use atoll_types::{ApiError, ErrorCode, OperationId, Scope, TokenId};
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
}

struct Subject {
    rates: HashMap<Option<TokenId>, Bucket>,
    places: usize,
    slots: Arc<Semaphore>,
}

#[derive(Default)]
pub(super) struct Quotas(Mutex<HashMap<String, Subject>>);

/// Everybody without a credential together may send this many times what one
/// address may, so one address cannot keep the others from signing in.
const ANONYMOUS_SHARE: u32 = 10;
/// Addresses counted at a time. Above it, a new one waits for a free place.
const MAX_SUBJECTS: usize = 4096;
const ANONYMOUS: &str = "anonymous";

/// Places among the requests at work, held until the answer is out.
pub(super) struct Permit {
    _places: [Option<OwnedSemaphorePermit>; 2],
}

/// Callers without a credential are told apart by their address. One person
/// has a whole /64 network of version 6 addresses.
fn network_of(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(address) => IpAddr::V6((u128::from(address) & !u128::from(u64::MAX)).into()),
        address => address,
    }
}

pub(super) fn peer(request: &Request) -> Option<IpAddr> {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>()?;
    Some(peer.0.ip())
}

impl Quotas {
    pub(super) fn enter(
        &self,
        principal: &Principal,
        peer: Option<IpAddr>,
        api: &Api,
    ) -> Result<Permit, ApiError> {
        let now = Instant::now();
        if principal.kind() == PrincipalKind::Anonymous {
            return self.anonymous(peer, api.limits, now);
        }
        // Only the authenticator can grant the interactive budget. Scope
        // changes, tabs and event tickets all retain the same credential.
        let session = principal
            .credential()
            .filter(|_| principal.kind() == PrincipalKind::Staff);
        let place = self.take(&principal.id, session, api.limits, now)?;
        Ok(Permit {
            _places: [Some(place), None],
        })
    }

    // Charge the address first. What it is refused costs the others nothing.
    fn anonymous(
        &self,
        peer: Option<IpAddr>,
        limits: crate::Limits,
        now: Instant,
    ) -> Result<Permit, ApiError> {
        let own = match peer {
            Some(peer) => {
                let id = format!("{ANONYMOUS}/{}", network_of(peer));
                Some(self.take(&id, None, limits, now)?)
            }
            None => None,
        };
        let share = usize::try_from(ANONYMOUS_SHARE).unwrap_or(usize::MAX);
        let all = crate::Limits {
            requests_per_minute: limits.requests_per_minute.saturating_mul(ANONYMOUS_SHARE),
            concurrent: limits.concurrent.saturating_mul(share),
            ..limits
        };
        let common = self.take(ANONYMOUS, None, all, now)?;
        Ok(Permit {
            _places: [own, Some(common)],
        })
    }

    fn take(
        &self,
        id: &str,
        session: Option<TokenId>,
        limits: crate::Limits,
        now: Instant,
    ) -> Result<OwnedSemaphorePermit, ApiError> {
        let limit = f64::from(if session.is_some() {
            limits.session_requests_per_minute
        } else {
            limits.requests_per_minute
        });
        let concurrency = limits.concurrent.min(Semaphore::MAX_PERMITS);
        let mut subjects = self.0.lock().map_err(|_| internal())?;
        let recent =
            |bucket: &Bucket| now.saturating_duration_since(bucket.last) < Duration::from_secs(60);
        if !subjects.contains_key(id) {
            subjects.retain(|_, subject| {
                subject.slots.available_permits() != subject.places
                    || subject.rates.values().any(recent)
            });
            // Nobody can invent credentials, but addresses are easy to have.
            if subjects.len() >= MAX_SUBJECTS && id.starts_with(ANONYMOUS) && id != ANONYMOUS {
                return Err(limited());
            }
        }
        let subject = subjects.entry(id.into()).or_insert_with(|| Subject {
            rates: HashMap::new(),
            places: concurrency,
            slots: Arc::new(Semaphore::new(concurrency)),
        });
        if !subject.rates.contains_key(&session) {
            subject.rates.retain(|_, bucket| recent(bucket));
        }
        let bucket = subject.rates.entry(session).or_insert(Bucket {
            last: now,
            available: limit,
        });
        bucket.available = (bucket.available
            + now.saturating_duration_since(bucket.last).as_secs_f64() * limit / 60.0)
            .min(limit);
        bucket.last = bucket.last.max(now);
        if bucket.available < 1.0 {
            return Err(limited());
        }
        bucket.available -= 1.0;
        subject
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

/// A session that began with a temporary password reaches nothing else. The
/// registry refuses every other operation as well. This also covers routes
/// that ask for no capability of their own, and says what to do.
fn may_choose_password(method: &Method, path: &str) -> bool {
    if method == Method::GET {
        return matches!(path, "/v1/session/csrf" | "/v1/operations");
    }
    method == Method::POST
        && path
            .strip_prefix("/v1/operations/")
            .is_some_and(|name| [ChangePassword::NAME, Logout::NAME].contains(&name))
}

fn choose_password() -> ApiError {
    ApiError::new(ErrorCode::Forbidden, "Choose your own password first").with_guidance(
        "Somebody else made the password you signed in with. Open Studio and choose your own, or use account.password.change.",
    )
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
        let peer = peer(request).map_or_else(|| "local".into(), |address| address.to_string());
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
                    *attempt = Attempt::Identified(principal.clone());
                    // Each refusal of a known person is on record, so these
                    // count against the limit like any other request.
                    api.quotas.enter(&principal, None, api)?;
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
    let own_directory =
        kind == PrincipalKind::Api && scope.is_none() && operation == Some(NetworkDirectory::NAME);
    *attempt = Attempt::Credential;
    tokio::task::spawn_blocking(move || {
        let principal = if own_directory {
            auth.authenticate_directory(&secret, trace)?
        } else {
            auth.authenticate_request(&secret, kind, scope, trace, true)?
        };
        Ok::<_, ApiError>(auth.context(principal))
    })
    .await
    .map_err(|_| internal())?
}

/// The staff client obtains a stateless CSRF proof before every POST, including
/// a write-free scan. Leave activity tracking to the operation.
fn passive(api: &Api, request: &Request) -> bool {
    let path = request.uri().path();
    match *request.method() {
        Method::POST => path
            .strip_prefix("/v1/operations/")
            .is_some_and(|name| api.registry.write_free_scan(name)),
        Method::GET => path == "/v1/session/csrf",
        _ => false,
    }
}

/// Note the use of a credential once its request passed the limits. A refused
/// request must not keep the writer from everybody else.
pub(super) async fn note_use(api: &Api, principal: &Principal) -> Result<(), ApiError> {
    let (auth, principal) = (api.auth.clone(), principal.clone());
    tokio::task::spawn_blocking(move || auth.note_use(&principal))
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
    let picture = path.starts_with("/v1/maps/") || path.starts_with("/v1/operations/tiles.");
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
        // The limits come first, so that a refused session cannot read on and on.
        let _permit = api.quotas.enter(&ctx.principal, peer(&request), &api)?;
        if !may_choose_password(request.method(), request.uri().path()) {
            let (auth, principal) = (api.auth.clone(), ctx.principal.clone());
            let choosing =
                tokio::task::spawn_blocking(move || auth.must_choose_password(&principal))
                    .await
                    .map_err(|_| internal())?;
            if choosing {
                return Err(choose_password());
            }
        }
        if !passive(&api, &request) {
            note_use(&api, &ctx.principal).await?;
        }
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
    } else if picture && response.status().is_success() {
        "private, no-store"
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

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    #[test]
    fn browser_sessions_have_separate_rates_and_share_the_subjects_slots() {
        let quotas = Quotas::default();
        let limits = crate::Limits::default();
        let now = Instant::now();
        let first = Some(TokenId::generate());
        let second = Some(TokenId::generate());
        for (session, capacity) in [(first, 1_200), (None, 240), (second, 1_200)] {
            for _ in 0..capacity {
                drop(quotas.take("owner", session, limits, now).unwrap());
            }
            assert_eq!(
                quotas.take("owner", session, limits, now).unwrap_err().code,
                ErrorCode::RateLimited
            );
        }
        let later = now + Duration::from_millis(50);
        drop(quotas.take("owner", first, limits, later).unwrap());
        assert!(quotas.take("owner", None, limits, later).is_err());
        let later = now + Duration::from_secs(60);
        let slots: Vec<_> = (0..16)
            .map(|_| quotas.take("owner", first, limits, later).unwrap())
            .collect();
        assert!(quotas.take("owner", second, limits, later).is_err());
        assert!(quotas.take("owner", None, limits, later).is_err());
        drop(slots);
        drop(quotas.take("owner", second, limits, later).unwrap());
    }
    #[test]
    fn one_address_cannot_keep_the_others_from_signing_in() {
        let quotas = Quotas::default();
        let limits = crate::Limits::default();
        let now = Instant::now();
        let enter = |address: &str| {
            let peer = Some(address.parse().unwrap());
            quotas.anonymous(peer, limits, now).map(drop)
        };
        for _ in 0..limits.requests_per_minute {
            enter("203.0.113.7").unwrap();
        }
        // The same machine, also as a version 6 address.
        for address in ["203.0.113.7", "::ffff:203.0.113.7"] {
            assert_eq!(enter(address).unwrap_err().code, ErrorCode::RateLimited);
        }
        enter("203.0.113.8").unwrap();
        // One person has a /64 of version 6 addresses, not a limit for each.
        for host in 0..limits.requests_per_minute {
            enter(&format!("2001:db8::{host:x}")).unwrap();
        }
        assert!(enter("2001:db8::ffff").is_err());
        enter("2001:db8:0:1::1").unwrap();
        // All of them together have a bound too.
        let mut passed = 2 * limits.requests_per_minute + 2;
        for host in 0..4 * limits.requests_per_minute * ANONYMOUS_SHARE {
            passed += u32::from(enter(&Ipv4Addr::from(0x0a00_0000 + host).to_string()).is_ok());
        }
        assert_eq!(passed, limits.requests_per_minute * ANONYMOUS_SHARE);
        assert!(quotas.0.lock().unwrap().len() <= MAX_SUBJECTS + 1);
        // Staff and tokens have limits of their own.
        assert!(quotas.take("owner", None, limits, now).is_ok());
    }
}
