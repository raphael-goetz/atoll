use std::time::Duration;

use atoll_types::{ApiError, EventFrame};
use futures_util::{SinkExt, StreamExt};
use rustls::{ClientConfig, crypto::CryptoProvider};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        Error, Message,
        client::IntoClientRequest,
        http::header::{ORIGIN, SEC_WEBSOCKET_PROTOCOL},
        protocol::WebSocketConfig,
    },
};

use crate::{protocol, sensitive, unavailable};

const TIMEOUT: Duration = Duration::from_secs(10);

pub(super) async fn sleep(ms: u32) {
    tokio::time::sleep(Duration::from_millis(ms.into())).await;
}

pub(super) struct Socket(WebSocketStream<MaybeTlsStream<TcpStream>>);

impl Socket {
    pub(super) async fn connect(
        url: &str,
        ticket: &str,
        origin: Option<&str>,
    ) -> Result<Self, ApiError> {
        let mut request = url.into_client_request().map_err(|_| protocol())?;
        request.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            sensitive(&format!("atoll.v1, ticket.{ticket}"))?,
        );
        if let Some(origin) = origin {
            request
                .headers_mut()
                .insert(ORIGIN, origin.parse().map_err(|_| protocol())?);
        }
        // Match reqwest's trust policy. A host linking both rustls backends
        // cannot rely on rustls selecting a default provider automatically.
        let connector = if url.starts_with("wss:") {
            let provider = CryptoProvider::get_default()
                .cloned()
                .unwrap_or_else(|| rustls::crypto::aws_lc_rs::default_provider().into());
            let tls = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .and_then(|builder| builder.with_platform_verifier())
                .map_err(|_| unavailable())?
                .with_no_client_auth();
            Some(Connector::Rustls(tls.into()))
        } else {
            None
        };
        let config = WebSocketConfig::default().max_message_size(Some(64 * 1024));
        let (socket, response) = timeout(
            TIMEOUT,
            connect_async_tls_with_config(request, Some(config), true, connector),
        )
        .await
        .map_err(|_| unavailable())?
        .map_err(|e| match e {
            Error::Http(response) => response
                .body()
                .as_deref()
                .and_then(|bytes| serde_json::from_slice(bytes).ok())
                .unwrap_or_else(unavailable),
            _ => unavailable(),
        })?;
        if response
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .is_none_or(|value| value != "atoll.v1")
        {
            return Err(protocol());
        }
        Ok(Self(socket))
    }

    pub(super) async fn recv(&mut self) -> Result<EventFrame, ApiError> {
        loop {
            match self.0.next().await {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(&text).map_err(|_| protocol());
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(Message::Binary(_) | Message::Frame(_))) => return Err(protocol()),
                _ => return Err(unavailable()),
            }
        }
    }

    pub(super) async fn send(&mut self, text: &str) -> Result<(), ApiError> {
        timeout(TIMEOUT, self.0.send(Message::Text(text.into())))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())
    }
}
