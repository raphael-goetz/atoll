//! Typed access to Atoll's v1 management API from Tokio and the browser.
//!
//! Use [Client::discover_page] for bounded discovery. Call [Client::plan],
//! review the effects, then use [Client::apply] with the same input and an
//! idempotency key saved before the first attempt. Only the caller decides
//! whether to retry a write. [EventStream] reconnects automatically.

mod events;
#[cfg(target_arch = "wasm32")]
#[path = "browser.rs"]
mod transport;
#[cfg(not(target_arch = "wasm32"))]
#[path = "native.rs"]
mod transport;

use std::{borrow::Cow, time::Duration};

use atoll_types::{
    ApiError, CallRequest, CallResponse, CsrfToken, Cursor, ErrorCode, Impact, Mode, NetworkId,
    OperationDescriptor, OperationId, Page, Plan, PlanId, Scope,
};
use reqwest::{RequestBuilder, header::HeaderValue};
use serde::{Serialize, de::DeserializeOwned};
use url::{Host, Url};

pub use events::EventStream;

#[derive(Clone, Default)]
enum Auth {
    #[default]
    Default,
    Bearer(String),
    #[cfg(not(target_arch = "wasm32"))]
    Cookie(String),
}

/// What the current session may call, and whose session it is.
#[derive(Clone, Debug)]
pub struct DiscoveredSession {
    /// Every visible operation.
    pub operations: Vec<OperationDescriptor>,
    /// The sign-in name, for a staff session only.
    pub handle: Option<String>,
    /// The session began with a temporary password. The host refuses
    /// everything except choosing another one and signing out.
    pub choose_password: bool,
    /// The current owner session can confirm erasure in the selected network.
    /// Older hosts and non-session credentials give no such assurance.
    pub can_erase: bool,
    /// Networks that this session may read through a role for just them.
    pub networks: Vec<NetworkId>,
}

/// A connection pool with one authentication method and optional target scope.
/// The default is same-origin browser cookies on WASM and anonymous on native.
/// Credentials are never included in a URL or transport error.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: Url,
    auth: Auth,
    scope: Option<Scope>,
    confirmation: Option<String>,
    approval_token: Option<String>,
    timeout: Duration,
    pause: Option<fn() -> bool>,
}

impl Client {
    /// Connect to an HTTPS origin. Plain HTTP is restricted to loopback and
    /// never uses a configured proxy.
    pub fn new(base: &str) -> Result<Self, ApiError> {
        let invalid = || invalid("Use an HTTPS server origin or a loopback HTTP origin");
        let base = Url::parse(base).map_err(|_| invalid())?;
        let local = match base.host() {
            Some(Host::Domain("localhost")) => true,
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !(base.scheme() == "https" || base.scheme() == "http" && local)
            || !base.username().is_empty()
            || base.password().is_some()
            || base.path() != "/"
            || base.query().is_some()
            || base.fragment().is_some()
        {
            return Err(invalid());
        }
        let builder = reqwest::Client::builder();
        #[cfg(not(target_arch = "wasm32"))]
        let builder = builder.redirect(reqwest::redirect::Policy::none());
        // Plain HTTP is always this machine. A configured proxy would receive
        // the password and the session in clear text.
        #[cfg(not(target_arch = "wasm32"))]
        let builder = if base.scheme() == "http" {
            builder.no_proxy()
        } else {
            builder
        };
        Ok(Self {
            base,
            http: builder.build().map_err(|_| unavailable())?,
            auth: Auth::default(),
            scope: None,
            confirmation: None,
            approval_token: None,
            timeout: Duration::from_secs(35),
            pause: None,
        })
    }

    /// Defer reads and subscriptions while the caller is in the background.
    /// The predicate runs before each page and reconnect. Waiting is outside
    /// the request timeout and is cancelled by dropping the future. Plans and
    /// writes are never queued.
    pub fn pause_reads_while(mut self, paused: fn() -> bool) -> Self {
        self.pause = Some(paused);
        self
    }

    async fn wait_for_reads(&self) {
        while self.pause.is_some_and(|paused| paused()) {
            transport::sleep(1_000).await;
        }
    }

    /// Use a delegated API credential and omit ambient cookies.
    pub fn bearer(mut self, token: impl Into<String>) -> Self {
        self.auth = Auth::Bearer(token.into());
        self
    }

    /// Use a raw staff session value. Browser clients leave the HttpOnly cookie
    /// with the browser and never need to supply this value.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn cookie(mut self, session: impl Into<String>) -> Self {
        self.auth = Auth::Cookie(session.into());
        self
    }

    /// Select the exact scope for requests, including event authorization.
    pub fn with_scope(mut self, scope: Scope) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Wait up to `timeout` for each request instead of 35 seconds, for
    /// example to send a file part over a slow link.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Attach an explicitly reviewed digest to apply requests. Use only after
    /// an interactive staff member has approved the displayed plan.
    pub fn confirm(mut self, digest: &str) -> Self {
        self.confirmation = Some(digest.into());
        self
    }

    /// Present the single-use `approval_token` returned with a plan issued
    /// on an agent surface, such as the Studio assistant, on apply. The
    /// header is marked sensitive and never sent with other modes.
    pub fn approval_token(mut self, token: &str) -> Self {
        self.approval_token = Some(token.into());
        self
    }

    /// Retrieve one page of operations visible under the current authority.
    pub async fn discover_page(
        &self,
        cursor: Option<&Cursor>,
    ) -> Result<Page<OperationDescriptor>, ApiError> {
        self.wait_for_reads().await;
        let mut url = self.endpoint("/v1/operations");
        if let Some(cursor) = cursor {
            url.query_pairs_mut().append_pair("cursor", cursor.as_str());
        }
        self.send(self.http.get(url)).await
    }

    /// Collect all visible operations, following server-issued page handles.
    pub async fn discover(&self) -> Result<Vec<OperationDescriptor>, ApiError> {
        self.finish_discovery(self.discover_page(None).await?).await
    }

    /// Restore the staff name alongside the catalog, without a second request.
    /// Older hosts and non-session credentials return no handle.
    pub async fn discover_session(&self) -> Result<DiscoveredSession, ApiError> {
        if !self.uses_cookie() {
            return Ok(DiscoveredSession {
                operations: self.discover().await?,
                handle: None,
                choose_password: false,
                can_erase: false,
                networks: Vec::new(),
            });
        }
        self.wait_for_reads().await;
        let request = self
            .http
            .get(self.endpoint("/v1/operations"))
            .header("x-atoll-include-handle", "1");
        let response = self.send_response(request).await?;
        let handle = response
            .headers()
            .get("x-atoll-handle")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let choose_password = response.headers().contains_key("x-atoll-choose-password");
        let can_erase = response
            .headers()
            .get("x-atoll-can-erase")
            .is_some_and(|v| v == "1");
        let networks = response
            .headers()
            .get("x-atoll-networks")
            .and_then(|value| value.to_str().ok())
            .map(|ids| ids.split(',').filter_map(|id| id.parse().ok()).collect())
            .unwrap_or_default();
        let bytes = response.bytes().await.map_err(|_| unavailable())?;
        let page = serde_json::from_slice(&bytes).map_err(|_| protocol())?;
        Ok(DiscoveredSession {
            operations: self.finish_discovery(page).await?,
            handle,
            choose_password,
            can_erase,
            networks,
        })
    }

    async fn finish_discovery(
        &self,
        first: Page<OperationDescriptor>,
    ) -> Result<Vec<OperationDescriptor>, ApiError> {
        let mut items = first.items;
        let mut cursor = first.next_cursor;
        while let Some(next) = &cursor {
            let page = self.discover_page(Some(next)).await?;
            items.extend(page.items);
            if cursor == page.next_cursor {
                return Err(protocol());
            }
            cursor = page.next_cursor;
        }
        Ok(items)
    }

    /// Dispatch any operation and decode its output, retaining trace and paging
    /// metadata. For schema-driven callers, use `serde_json::Value` as `T`.
    /// Applying without an explicit key reuses the plan's ULID as the request
    /// ID so a lost response can be recovered on either target.
    pub async fn invoke<T: DeserializeOwned>(
        &self,
        operation: &str,
        call: &CallRequest,
    ) -> Result<CallResponse<T>, ApiError> {
        if operation.split('.').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        }) {
            return Err(invalid("Use a dotted operation name"));
        }
        let path = format!("/v1/operations/{operation}");
        if call.mode == Mode::DryRun {
            self.wait_for_reads().await;
        }
        let mut request = self.post(&path, operation == "auth.login").await?;
        // A tab can be hidden during the browser's proof request.
        if call.mode == Mode::DryRun && self.uses_cookie() {
            self.wait_for_reads().await;
        }
        if call.mode == Mode::Apply
            && let Some(digest) = &self.confirmation
        {
            request = request.header("x-atoll-confirm-plan", digest);
        }
        if call.mode == Mode::Apply
            && let Some(token) = &self.approval_token
        {
            let mut value = HeaderValue::from_str(token)
                .map_err(|_| invalid("Use the approval token exactly as returned"))?;
            value.set_sensitive(true);
            request = request.header("x-atoll-approval-token", value);
        }
        let mut call = Cow::Borrowed(call);
        if call.mode == Mode::Apply
            && call.idempotency_key.is_none()
            && let Some(id) = call.plan_id
        {
            call.to_mut().idempotency_key = Some(OperationId::from_ulid(id.into_ulid()));
        }
        self.send(request.json(call.as_ref())).await
    }

    /// Execute a typed query without requesting a mutation.
    pub async fn read<T: DeserializeOwned>(
        &self,
        operation: &str,
        input: &impl Serialize,
    ) -> Result<CallResponse<T>, ApiError> {
        self.invoke(
            operation,
            &CallRequest {
                input: encode(input)?,
                ..CallRequest::default()
            },
        )
        .await
    }

    /// Preview a mutation without creating a plan.
    pub async fn dry_run(
        &self,
        operation: &str,
        input: &impl Serialize,
    ) -> Result<Impact, ApiError> {
        Ok(self.read(operation, input).await?.output)
    }

    /// Prepare a reviewable mutation. This never approves or applies it.
    pub async fn plan(&self, operation: &str, input: &impl Serialize) -> Result<Plan, ApiError> {
        Ok(self
            .invoke(
                operation,
                &CallRequest {
                    input: encode(input)?,
                    mode: Mode::Plan,
                    ..CallRequest::default()
                },
            )
            .await?
            .output)
    }

    /// Apply a reviewed plan. Pass `None` to derive a stable key from the plan.
    /// Reuse the key on an uncertain commit to retrieve its receipt. One-time
    /// credentials cannot be recovered by retry.
    pub async fn apply<T: DeserializeOwned>(
        &self,
        operation: &str,
        input: &impl Serialize,
        plan_id: PlanId,
        idempotency_key: Option<OperationId>,
    ) -> Result<CallResponse<T>, ApiError> {
        self.invoke(
            operation,
            &CallRequest {
                input: encode(input)?,
                mode: Mode::Apply,
                plan_id: Some(plan_id),
                idempotency_key,
                cursor: None,
            },
        )
        .await
    }

    fn endpoint(&self, path: &str) -> Url {
        let mut url = self.base.clone();
        url.set_path(path);
        url
    }

    fn uses_cookie(&self) -> bool {
        match self.auth {
            Auth::Default => cfg!(target_arch = "wasm32"),
            Auth::Bearer(_) => false,
            #[cfg(not(target_arch = "wasm32"))]
            Auth::Cookie(_) => true,
        }
    }

    async fn post(&self, path: &str, login: bool) -> Result<RequestBuilder, ApiError> {
        self.post_url(self.endpoint(path), login).await
    }

    /// Send a whole file to the upload route in one streamed request. `kind`
    /// is `asset` or `world`. Returns the host's receipt (handle, size,
    /// digest, and for a world the staged `map_upload`).
    pub async fn upload<T: DeserializeOwned>(
        &self,
        kind: &str,
        name: Option<&str>,
        bytes: Vec<u8>,
    ) -> Result<T, ApiError> {
        let mut url = self.endpoint("/v1/uploads");
        url.query_pairs_mut().append_pair("kind", kind);
        if let Some(name) = name {
            url.query_pairs_mut().append_pair("name", name);
        }
        let request = self.post_url(url, false).await?;
        self.send(
            request
                .header("content-type", "application/octet-stream")
                .body(bytes),
        )
        .await
    }

    /// Append one raw part to a chunked upload opened with `upload.begin`.
    /// Parts go in order; `offset` is the number of bytes sent before.
    pub async fn upload_part<T: DeserializeOwned>(
        &self,
        upload: &str,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<T, ApiError> {
        if upload.is_empty()
            || !upload
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(invalid("Use the upload handle exactly as returned"));
        }
        let mut url = self.endpoint(&format!("/v1/uploads/{upload}/parts"));
        url.query_pairs_mut()
            .append_pair("offset", &offset.to_string());
        let request = self.post_url(url, false).await?;
        self.send(
            request
                .header("content-type", "application/octet-stream")
                .body(bytes),
        )
        .await
    }

    /// Download a library asset's bytes, checked against the current scope.
    pub async fn asset_bytes(&self, hash: &str) -> Result<Vec<u8>, ApiError> {
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("Use a 64-digit asset hash"));
        }
        let url = self.endpoint(&format!("/v1/assets/{hash}"));
        self.wait_for_reads().await;
        self.send_raw(self.http.get(url)).await
    }

    async fn post_url(&self, url: Url, login: bool) -> Result<RequestBuilder, ApiError> {
        let mut request = self.http.post(url);
        if self.uses_cookie() && !login {
            let csrf: CsrfToken = self
                .send(self.http.get(self.endpoint("/v1/session/csrf")))
                .await?;
            request = request.header("x-atoll-csrf", sensitive(&csrf.csrf)?);
            #[cfg(not(target_arch = "wasm32"))]
            {
                request = request.header("origin", self.base.origin().ascii_serialization());
            }
        }
        Ok(request)
    }

    async fn send<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ApiError> {
        let bytes = self.send_raw(request).await?;
        serde_json::from_slice(&bytes).map_err(|_| protocol())
    }

    async fn send_raw(&self, request: RequestBuilder) -> Result<Vec<u8>, ApiError> {
        let response = self.send_response(request).await?;
        let bytes = response.bytes().await.map_err(|_| unavailable())?;
        Ok(bytes.to_vec())
    }

    async fn send_response(&self, request: RequestBuilder) -> Result<reqwest::Response, ApiError> {
        let mut request = match &self.auth {
            Auth::Bearer(token) => request.bearer_auth(token),
            #[cfg(not(target_arch = "wasm32"))]
            Auth::Cookie(secret) => {
                if !secret
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(invalid("Invalid session cookie"));
                }
                request.header("cookie", sensitive(&format!("atoll_session={secret}"))?)
            }
            Auth::Default => request,
        };
        if let Some(scope) = &self.scope {
            request = request.header(
                "x-atoll-scope",
                serde_json::to_string(scope).map_err(|_| invalid("Invalid scope"))?,
            );
        }
        #[cfg(target_arch = "wasm32")]
        let request = if self.uses_cookie() {
            request.fetch_credentials_same_origin()
        } else {
            request.fetch_credentials_omit()
        };
        let response = request
            .timeout(self.timeout)
            .send()
            .await
            .map_err(|error| {
                if error.is_builder() {
                    invalid("Invalid request")
                } else {
                    unavailable()
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            let bytes = response.bytes().await.map_err(|_| unavailable())?;
            return Err(serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                if status.is_server_error() {
                    unavailable()
                } else {
                    protocol()
                }
            }));
        }
        Ok(response)
    }
}

fn encode(input: &impl Serialize) -> Result<serde_json::Value, ApiError> {
    serde_json::to_value(input).map_err(|_| invalid("Cannot encode operation input"))
}

fn sensitive(value: &str) -> Result<HeaderValue, ApiError> {
    let mut header = HeaderValue::from_str(value).map_err(|_| invalid("Invalid credential"))?;
    header.set_sensitive(true);
    Ok(header)
}

fn invalid(message: &'static str) -> ApiError {
    ApiError::new(ErrorCode::InvalidInput, message)
}

fn protocol() -> ApiError {
    ApiError::new(ErrorCode::Internal, "Unexpected API response")
}

fn unavailable() -> ApiError {
    let mut error = ApiError::new(ErrorCode::Unavailable, "API connection unavailable");
    error.retryable = true;
    error
}
