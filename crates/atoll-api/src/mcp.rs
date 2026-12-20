//! Stateless Streamable HTTP. A fresh server is bound to the authenticated
//! identity for each request. No client-supplied session can select a principal.

use std::{net::SocketAddr, sync::Arc};

use atoll_mcp::OperationServer;
use atoll_types::{ApiError, OperationId, Scope};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{
        HeaderValue, Uri,
        header::{AUTHORIZATION, CACHE_CONTROL, COOKIE},
    },
    response::{IntoResponse, Response},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};

use crate::{Api, Failure, access, internal, invalid, trace_header};

pub(super) struct Listener {
    tls: bool,
    host: String,
}

impl Api {
    /// Opt in after setting the trusted origin. Pass the real bound address and
    /// TLS state of the listener, never values taken from forwarding headers.
    /// Plaintext requires loopback on both ends and socket connect info.
    pub fn with_mcp(mut self, address: SocketAddr, tls: bool) -> Result<Self, ApiError> {
        if !tls && !address.ip().is_loopback() {
            return Err(invalid("Remote MCP requires a TLS listener"));
        }
        let bad_origin = || invalid("Set a trusted MCP origin with the listener scheme");
        let origin = self.origin.as_deref().ok_or_else(bad_origin)?;
        let uri = origin.parse::<Uri>().map_err(|_| bad_origin())?;
        let host = uri.authority().ok_or_else(bad_origin)?.as_str();
        let scheme = if tls { "https" } else { "http" };
        if host.contains('@') || origin != format!("{scheme}://{host}") {
            return Err(bad_origin());
        }
        self.mcp = Some(Listener {
            tls,
            host: host.into(),
        });
        Ok(self)
    }
}

pub(super) async fn handle(State(api): State<Arc<Api>>, mut request: Request) -> Response {
    let trace = OperationId::generate();
    let result = async {
        let listener = api.mcp.as_ref().ok_or_else(access::denied)?;
        if !listener.tls
            && !request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .is_some_and(|peer| peer.0.ip().is_loopback())
        {
            return Err(access::denied());
        }
        // Native clients may omit Origin. Any supplied Origin must match exactly.
        access::origin(&api, request.headers(), false)?;
        if request.headers().contains_key(COOKIE)
            || request.headers().contains_key("x-atoll-confirm-plan")
        {
            return Err(access::denied());
        }
        let scope: Scope = access::header(request.headers(), "x-atoll-scope")?
            .and_then(|value| serde_json::from_str(value).ok())
            .ok_or_else(access::denied)?;
        let (_, secret) = access::header(request.headers(), AUTHORIZATION.as_str())?
            .and_then(|header| header.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .ok_or_else(access::unauthorized)?;
        let secret = secret.to_owned();
        request.headers_mut().remove(AUTHORIZATION);
        let auth = api.auth.clone();
        let context = tokio::task::spawn_blocking(move || {
            auth.authenticate_agent(&secret, scope)
                .map(|p| auth.context(p))
        })
        .await
        .map_err(|_| internal())??;
        let context = api.pack_context(context);
        let _permit = api.quotas.enter(&context.principal.id, &api)?;
        let registry = api.registry.clone();
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_allowed_hosts([listener.host.clone()])
            .with_max_request_body_bytes(api.limits.body_bytes);
        let service = StreamableHttpService::new(
            move || Ok(OperationServer::new(registry.clone(), context.clone())),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        Ok::<_, ApiError>(service.handle(request).await.into_response())
    }
    .await;
    let mut response = result.unwrap_or_else(|error| Failure::new(trace, error).into_response());
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    trace_header(&mut response, trace);
    response
}
