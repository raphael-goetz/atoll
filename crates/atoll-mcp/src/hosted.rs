//! A hosted profile bridges the two rmcp transports. Only the API host opens
//! the store and makes authorization decisions. No registry is mirrored here.

use std::{collections::HashMap, time::Duration};

use atoll_types::Scope;
use futures_util::{StreamExt, stream::FuturesUnordered};
use reqwest::{
    Client,
    header::{HeaderName, HeaderValue},
    redirect::Policy,
};
use rmcp::transport::{
    StreamableHttpClientTransport, Transport,
    streamable_http_client::StreamableHttpClientTransportConfig,
};
use url::{Host, Url};

use crate::{FRAME_BYTES, ServeError, stdio_transport};

const MAX_IN_FLIGHT: usize = 8;

fn endpoint(origin: &str) -> Result<String, ServeError> {
    let mut url = Url::parse(origin).map_err(|_| ServeError::Initialize)?;
    let local = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if !(url.scheme() == "https" || url.scheme() == "http" && local)
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ServeError::Initialize);
    }
    url.set_path("/v1/mcp");
    Ok(url.into())
}

fn relay_client() -> Result<Client, ServeError> {
    Client::builder()
        .redirect(Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(35))
        // Include connection time, the 240-second upload.finish budget and the reply.
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|_| ServeError::Initialize)
}

/// Relay a local client's MCP frames to an authenticated, stateless Atoll host.
/// The bearer remains in the HTTP transport and never enters MCP arguments,
/// results or diagnostics. Session recovery must never replay a write.
pub async fn serve_hosted_stdio(
    origin: &str,
    token: String,
    scope: &Scope,
) -> Result<(), ServeError> {
    let client = relay_client()?;
    let scope = serde_json::to_string(scope).map_err(|_| ServeError::Initialize)?;
    let mut header = HeaderValue::from_str(&scope).map_err(|_| ServeError::Initialize)?;
    header.set_sensitive(true);
    let config = StreamableHttpClientTransportConfig::with_uri(endpoint(origin)?)
        .auth_header(token)
        .custom_headers(HashMap::from([(
            HeaderName::from_static("x-atoll-scope"),
            header,
        )]))
        .max_concurrent_requests(MAX_IN_FLIGHT)
        .max_json_response_size(FRAME_BYTES)
        .max_sse_event_size(FRAME_BYTES)
        .max_error_response_size(0)
        .reinit_on_expired_session(false);
    let mut host = StreamableHttpClientTransport::with_client(client, config);
    let mut local = stdio_transport();

    // Check the handshake before reading ahead on stdin. A bad credential or
    // disabled endpoint must not leave the client waiting for a response.
    let Some(first) = local.receive().await else {
        return Ok(());
    };
    host.send(first).await.map_err(|_| ServeError::Initialize)?;
    let reply = host.receive().await.ok_or(ServeError::Initialize)?;
    local.send(reply).await.map_err(|_| ServeError::Service)?;

    // HTTP sends may wait for a response. Keep draining both sides so that a
    // cancellation or an earlier reply can pass another outstanding POST.
    let mut pending = FuturesUnordered::new();
    let mut eof = false;
    loop {
        tokio::select! {
            biased;
            response = host.receive() => {
                let response = response.ok_or(ServeError::Service)?;
                local.send(response).await.map_err(|_| ServeError::Service)?;
            }
            Some(result) = pending.next(), if !pending.is_empty() => {
                Result::map_err(result, |_| ServeError::Service)?;
            }
            // A piped client can close stdin before reading the last response.
            // An HTTP JSON reply is queued before the corresponding send ends.
            _ = std::future::ready(()), if eof && pending.is_empty() => break,
            request = local.receive(), if !eof && pending.len() < MAX_IN_FLIGHT => {
                match request {
                    Some(request) => pending.push(host.send(request)),
                    None => eof = true,
                }
            }
        }
    }
    host.close().await.map_err(|_| ServeError::Service)?;
    local.close().await.map_err(|_| ServeError::Service)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relay_waits_for_the_world_finish_budget() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1/mcp", listener.local_addr().unwrap());
        let reply = tokio::spawn(relay_client().unwrap().post(url).send());
        let (mut peer, _) = listener.accept().await.unwrap();
        assert!(peer.read(&mut [0; 1024]).await.unwrap() > 0);
        tokio::time::pause();
        tokio::time::sleep(Duration::from_secs(240)).await;
        tokio::time::resume();
        peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        assert_eq!(reply.await.unwrap().unwrap().status(), 200);
    }

    #[test]
    fn only_connects_to_secure_origins_and_loopback() {
        assert_eq!(
            endpoint("http://localhost:9000").unwrap(),
            "http://localhost:9000/v1/mcp"
        );
        assert_eq!(
            endpoint("https://example.test/").unwrap(),
            "https://example.test/v1/mcp"
        );
        for bad in [
            "http://example.test",
            "https://example.test/path",
            "https://example.test/?other",
        ] {
            assert!(endpoint(bad).is_err());
        }
    }
}
