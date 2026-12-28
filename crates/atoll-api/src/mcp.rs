//! Stateless Streamable HTTP. A fresh server is bound to the authenticated
//! identity for each request. No client-supplied session can select a principal.

use std::{net::SocketAddr, sync::Arc};

use atoll_mcp::OperationServer;
use atoll_ops::PrincipalKind;
use atoll_types::{ApiError, OperationId, Scope};
use axum::{
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{
        HeaderValue, Method, Uri,
        header::{AUTHORIZATION, CACHE_CONTROL, COOKIE},
    },
    response::{IntoResponse, Response},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};

use crate::{Api, access, internal, invalid, trace_header};

pub(super) struct Listener {
    tls: bool,
    host: String,
}

// Stateless MCP authenticates every request. Only inspect the tool name after
// authentication and quota admission. Leave the original bytes and all call
// validation to rmcp. This hint can only suppress a credential usage refresh.
async fn write_free_scan(api: &Api, request: &mut Request) -> Result<bool, ApiError> {
    #[derive(serde::Deserialize)]
    struct Tool {
        name: String,
    }
    #[derive(serde::Deserialize)]
    struct Envelope {
        method: String,
        params: Tool,
    }
    let bytes = to_bytes(std::mem::take(request.body_mut()), api.limits.body_bytes)
        .await
        .map_err(|_| invalid("Invalid MCP request body"))?;
    let scan = serde_json::from_slice::<Envelope>(&bytes)
        .ok()
        .filter(|rpc| rpc.method == "tools/call")
        .and_then(|rpc| api.registry.descriptor_by_tool(&rpc.params.name))
        .is_some_and(|op| api.registry.write_free_scan(op.name));
    *request.body_mut() = Body::from(bytes);
    Ok(scan)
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
    let mut attempt = access::Attempt::Anonymous;
    let result = async {
        let listener = api.mcp.as_ref().ok_or_else(|| access::denied("MCP is off on this host. Start it with atoll up or atoll api serve --mcp."))?;
        if !listener.tls
            && !request
                .extensions()
                .get::<ConnectInfo<SocketAddr>>()
                .is_some_and(|peer| peer.0.ip().is_loopback())
        {
            return Err(access::denied(
                "Remote MCP needs TLS. Connect from this machine, or start the host with --tls-cert and --tls-key.",
            ));
        }
        // Native clients may omit Origin. Any supplied Origin must match exactly.
        access::origin(&api, request.headers(), false)?;
        if request.headers().contains_key(COOKIE)
            || request.headers().contains_key("x-atoll-confirm-plan")
            || request.headers().contains_key("x-atoll-approval-token")
        {
            return Err(access::denied(
                "MCP takes an agent credential in Authorization. Remove the session cookie and the confirmation headers; pass approval_token as a tool argument.",
            ));
        }
        let scope: Scope = access::header(request.headers(), "x-atoll-scope")?
            .and_then(|value| serde_json::from_str(value).ok())
            .ok_or_else(|| {
                access::denied(
                    "Send the exact JSON scope of the agent credential in X-Atoll-Scope, for example {\"network\":\"<network ID>\"}.",
                )
            })?;
        let (_, secret) = access::header(request.headers(), AUTHORIZATION.as_str())?
            .and_then(|header| header.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .ok_or_else(access::unauthorized)?;
        let secret = secret.to_owned();
        request.headers_mut().remove(AUTHORIZATION);
        let auth = api.auth.clone();
        let registry = api.registry.clone();
        let network_post = matches!(scope, Scope::Network(_)) && request.method() == Method::POST;
        attempt = access::Attempt::Credential;
        let (mut context, usage) = tokio::task::spawn_blocking(move || {
            if network_post {
                let principal =
                    auth.authenticate_request(&secret, PrincipalKind::Agent, Some(scope.clone()), trace, true)?;
                if registry
                    .all_descriptors()
                    .any(|op| registry.write_free_scan(op.name) && principal.allows(op.capability))
                {
                    return Ok((auth.context(principal), Some((auth, secret, scope))));
                }
            }
            auth.authenticate_request(&secret, PrincipalKind::Agent, Some(scope), trace, false)
                .map(|p| (auth.context(p), None))
        })
        .await
        .map_err(|_| internal())??;
        attempt = access::Attempt::Identified(context.principal.clone());
        let _permit = api.quotas.enter(&context.principal, access::peer(&request), &api)?;
        if let Some((auth, secret, scope)) = usage
            && !write_free_scan(&api, &mut request).await?
        {
            attempt = access::Attempt::Credential;
            context = tokio::task::spawn_blocking(move || {
                auth.authenticate_request(&secret, PrincipalKind::Agent, Some(scope), trace, false)
                    .map(|p| auth.context(p))
            })
            .await
            .map_err(|_| internal())??;
            attempt = access::Attempt::Identified(context.principal.clone());
        }
        let context = api.operation_context(context);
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
        let response = service.handle(request).await.into_response();
        attempt.status(&api, "mcp.authorize", trace, response.status()).await?;
        Ok::<_, ApiError>(response)
    }
    .await;
    let mut response = attempt.finish(&api, "mcp.authorize", trace, result).await;
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    trace_header(&mut response, trace);
    response
}
