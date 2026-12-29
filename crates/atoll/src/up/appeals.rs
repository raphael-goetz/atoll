//! Dedicated loopback listener behind the owner's HTTPS reverse proxy. The
//! router has no management state, authentication middleware or Studio assets.

mod page;
#[cfg(test)]
mod tests;

use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use atoll_moderation::appeals::{
    self,
    web::{Issuer, Status},
};
use atoll_ops::{
    Applied, AuditSink, PrincipalKind, Risk,
    audit::{AuditMetadata, AuditRow, Outcome},
};
use atoll_store::{Storage, Store, WriteTransaction};
use atoll_types::{ApiError, ErrorCode, NetworkId, OperationId, Timestamp};
use axum::{
    Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    response::{Html, IntoResponse, Response},
};
use clap::ArgMatches;
use tokio::{
    net::TcpListener,
    time::{Instant, sleep, sleep_until, timeout},
};
use url::{Url, form_urlencoded};

use super::{Seed, invalid, listen, socket};
use page::Screen;

const WINDOW: Duration = Duration::from_secs(60);
const FLOOR: Duration = Duration::from_millis(150);
// Even 1,000 four-byte characters fit after percent encoding.
const MAX_BODY: usize = 12 * 1024;

pub(super) fn address(value: &str) -> Result<SocketAddr, &'static str> {
    let addr = socket(value)?;
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err("Use a loopback address and a fixed port, such as 127.0.0.1:8082");
    }
    Ok(addr)
}

pub(super) fn origin(value: &str) -> Result<String, &'static str> {
    let error = "Use an HTTPS address such as https://appeals.example.org without a path";
    let url = Url::parse(value).map_err(|_| error)?;
    let canonical = url.origin().ascii_serialization();
    if url.scheme() != "https"
        || url
            .domain()
            .is_none_or(|host| !host.contains('.') || host.ends_with(".localhost"))
        || url.port() == Some(0)
        || canonical.len() > 128
        || !value
            .strip_suffix('/')
            .unwrap_or(value)
            .eq_ignore_ascii_case(&canonical)
    {
        return Err(error);
    }
    Ok(canonical)
}

pub(super) struct Door {
    listener: TcpListener,
    desk: Arc<Desk>,
}

impl Door {
    pub(super) fn issuer(&self) -> Issuer {
        self.desk.issuer.clone()
    }
}

pub(super) async fn open(
    args: &ArgMatches,
    store: &Store,
    seed: &Seed,
) -> Result<Option<Door>, ApiError> {
    let Some(&address) = args.get_one::<SocketAddr>("listen-appeals") else {
        return Ok(None);
    };
    let origin = args
        .get_one::<String>("appeal-origin")
        .ok_or_else(|| invalid("Set --appeal-origin"))?;
    let (listener, _) = listen(
        address,
        "Cannot open the appeal page. Check --listen-appeals",
    )
    .await?;
    Ok(Some(Door {
        listener,
        desk: Arc::new(Desk::new(
            store.clone(),
            seed.network_id,
            seed.appeal_key,
            origin.clone(),
        )),
    }))
}

pub(super) async fn serve(door: Option<Door>) -> std::io::Result<()> {
    let Some(Door { listener, desk }) = door else {
        return std::future::pending().await;
    };
    let router = Router::new()
        .fallback(only_appeals)
        .with_state(desk.clone());
    let sweep = async {
        loop {
            sleep(WINDOW).await;
            if let Ok(mut limits) = desk.limits.lock() {
                limits.expire(Instant::now());
            }
        }
    };
    tokio::select! {
        result = axum::serve(listener, router) => result,
        () = sweep => Ok(()),
    }
}

// One bounded sliding window for form submissions and another for page loads.
// IPv4-mapped addresses share their IPv4 budget. Treat an IPv6 /64 as one peer.
#[derive(Default)]
struct Limits {
    reads: VecDeque<(Instant, IpAddr)>,
    posts: VecDeque<(Instant, IpAddr)>,
}

impl Limits {
    fn expire(&mut self, now: Instant) {
        for queue in [&mut self.reads, &mut self.posts] {
            while queue
                .front()
                .is_some_and(|(at, _)| now.duration_since(*at) >= WINDOW)
            {
                queue.pop_front();
            }
        }
    }

    fn take(&mut self, ip: IpAddr, post: bool, now: Instant) -> bool {
        self.expire(now);
        let ip = match ip.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
            v4 => v4,
        };
        let (queue, own, total) = if post {
            (&mut self.posts, 10, 120)
        } else {
            (&mut self.reads, 30, 300)
        };
        if queue.len() >= total || queue.iter().filter(|(_, peer)| *peer == ip).count() >= own {
            return false;
        }
        queue.push_back((now, ip));
        true
    }
}

struct Desk {
    store: Store,
    network: NetworkId,
    origin: String,
    issuer: Issuer,
    limits: Mutex<Limits>,
}

impl Desk {
    fn new(store: Store, network: NetworkId, key: [u8; 32], origin: String) -> Self {
        Self {
            issuer: Issuer::new(store.clone(), network, key, origin.clone()),
            store,
            network,
            origin,
            limits: Mutex::default(),
        }
    }

    fn status(&self, code: &str, german: bool) -> Result<Status, ApiError> {
        let locale = if german { "de" } else { "en" };
        Ok(self
            .store
            .read(|tx| Ok(self.issuer.status(tx, code, locale, Timestamp::now())?))?)
    }

    fn submit(&self, code: &str, statement: &str, round: u8) -> Result<(), ApiError> {
        self.store.write(|tx| {
            let now = Timestamp::now();
            let id = self.issuer.file(tx, code, statement, round, now)?;
            let event = Applied {
                id: OperationId::generate(),
                operation: "moderation.appeal.file".into(),
                scope: format!("network:{}", self.network),
                subject: Some(String::new()),
                request_id: OperationId::generate(),
            };
            atoll_auth::AuditLog.access(
                tx,
                AuditRow {
                    actor: "ban-code".into(),
                    kind: PrincipalKind::Anonymous,
                    delegation: None,
                    operation: event.operation.clone(),
                    scope: event.scope.clone(),
                    target: appeals::audit_reference(id),
                    request_id: event.request_id,
                    timestamp: now,
                    outcome: Outcome::Success,
                    metadata: AuditMetadata {
                        risk: Some(Risk::Write),
                        ..Default::default()
                    },
                },
            )?;
            tx.append(Applied::TOPIC, event)?;
            Ok(())
        })?;
        Ok(())
    }

    fn process(&self, form: Form, german: bool) -> Result<String, ApiError> {
        // A guess never takes the shared writer. The transaction verifies
        // everything again, including expiry and the exact invitation.
        let mut status = self.status(&form.code, german)?;
        let mut invalid = None;
        if let Some((statement, round)) = &form.filing
            && status.can_file
            && *round == status.round
        {
            match self.submit(&form.code, statement, *round) {
                Ok(()) => {}
                Err(error) if error.code == ErrorCode::Conflict => {}
                Err(error) if error.code == ErrorCode::InvalidInput => {
                    invalid = Some(statement.as_str())
                }
                Err(error) => return Err(error),
            }
            status = self.status(&form.code, german)?;
        }
        Ok(page::render(
            german,
            Screen::Ban {
                code: &form.code,
                status: &status,
                invalid,
            },
        ))
    }
}

struct Form {
    code: String,
    filing: Option<(String, u8)>,
}

fn parse(body: &[u8]) -> Option<Form> {
    let (mut code, mut statement, mut round) = (None, None, None);
    for (key, value) in form_urlencoded::parse(body) {
        if value.contains('\u{fffd}') {
            return None;
        }
        match key.as_ref() {
            "code" if code.is_none() && value.len() <= 32 => code = Some(value.into_owned()),
            "statement" if statement.is_none() => statement = Some(value.into_owned()),
            "round" if round.is_none() => round = Some(value.parse::<u8>().ok()?),
            _ => return None,
        }
    }
    let filing = match (statement, round) {
        (None, None) => None,
        (Some(text), Some(n @ (1 | 2))) => Some((text, n)),
        _ => return None,
    };
    Some(Form {
        code: code?,
        filing,
    })
}

fn single<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn german(headers: &HeaderMap) -> bool {
    let mut best = 0.0;
    let mut german = false;
    for part in single(headers, "accept-language")
        .unwrap_or_default()
        .split(',')
    {
        let mut parts = part.trim().split(';');
        let lang = parts
            .next()
            .unwrap_or_default()
            .split('-')
            .next()
            .unwrap_or_default();
        let weight = parts.next().map_or(1.0, |q| {
            q.trim()
                .strip_prefix("q=")
                .and_then(|n| n.parse::<f32>().ok())
                .unwrap_or_default()
        });
        if weight > best
            && weight <= 1.0
            && (lang.eq_ignore_ascii_case("de") || lang.eq_ignore_ascii_case("en"))
        {
            best = weight;
            german = lang.eq_ignore_ascii_case("de");
        }
    }
    german
}

async fn only_appeals(State(desk): State<Arc<Desk>>, request: Request) -> Response {
    let mut response = handle(desk, request).await;
    for (name, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "same-origin"),
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        ("cross-origin-resource-policy", "same-origin"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; font-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    }
    response
}

async fn handle(desk: Arc<Desk>, request: Request) -> Response {
    if request.uri().path() != "/appeal" || request.uri().query().is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let post = request.method() == Method::POST;
    if !post && request.method() != Method::GET {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    // Only the local TLS terminator may supply the client address. Never
    // pick an address out of a client-controlled forwarding chain.
    let headers = request.headers();
    let Some(ip) = single(headers, "x-real-ip").and_then(|s| s.parse::<IpAddr>().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if single(headers, "host") != desk.origin.strip_prefix("https://")
        || post
            && (single(headers, "origin") != Some(desk.origin.as_str())
                || headers.contains_key("sec-fetch-site")
                    && single(headers, "sec-fetch-site") != Some("same-origin"))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let german = german(headers);
    if !desk
        .limits
        .lock()
        .is_ok_and(|mut limits| limits.take(ip, post, Instant::now()))
    {
        // Keep rejected traffic cheap. In particular, don't send a font.
        let message = if german {
            "Zu viele Versuche. Warte eine Minute und versuche es noch einmal."
        } else {
            "Too many attempts. Wait a minute and try again."
        };
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "60")],
            message,
        )
            .into_response();
    }
    if !post {
        return Html(page::render(german, Screen::Start)).into_response();
    }
    if !single(headers, "content-type").is_some_and(|s| {
        s.split(';').next().is_some_and(|mime| {
            mime.trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        })
    }) {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let body = match timeout(
        Duration::from_secs(5),
        to_bytes(request.into_body(), MAX_BODY),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
    };
    let deadline = Instant::now() + FLOOR;
    let result = tokio::task::spawn_blocking(move || {
        let form = parse(&body).ok_or_else(|| invalid("Invalid appeal form"))?;
        desk.process(form, german)
    })
    .await;
    let response = match result {
        Ok(Ok(html)) => Html(html).into_response(),
        Ok(Err(error)) if matches!(error.code, ErrorCode::NotFound | ErrorCode::InvalidInput) => {
            Html(page::render(german, Screen::Unknown)).into_response()
        }
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Html(page::render(german, Screen::Failure)),
        )
            .into_response(),
    };
    sleep_until(deadline).await;
    response
}
