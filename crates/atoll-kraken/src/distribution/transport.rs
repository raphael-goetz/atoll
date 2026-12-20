use atoll_store::Storage;
use atoll_types::{ApiError, ErrorCode};
use futures_util::{Sink, SinkExt, Stream, StreamExt};

use super::{ClientMessage, Grant, Hub, ServerMessage};
use crate::{Result, schema::invalid};

fn disconnected<E>(_: E) -> ApiError {
    ApiError::new(ErrorCode::Unavailable, "Kraken transport failed")
}

/// Drive one authenticated subscription until the peer disconnects.
///
/// Pass the grant obtained from the authenticated principal independently of
/// the peer's hello. Only one outbound message is in flight. Backpressure
/// stalls this connection alone and the hub detects lag on the next poll.
/// The transport owns framing, liveness deadlines and the close handshake.
pub async fn drive<S: Storage, E>(
    hub: &Hub<S>,
    grant: Grant,
    incoming: impl Stream<Item = std::result::Result<ClientMessage, E>>,
    outgoing: impl Sink<ServerMessage>,
) -> Result<()> {
    run(
        hub,
        grant,
        incoming.map(|frame| frame.map_err(disconnected)),
        outgoing.sink_map_err(disconnected),
    )
    .await
}

async fn run<S: Storage>(
    hub: &Hub<S>,
    grant: Grant,
    incoming: impl Stream<Item = Result<ClientMessage>>,
    outgoing: impl Sink<ServerMessage, Error = ApiError>,
) -> Result<()> {
    let mut revoked = grant.revoked.subscribe();
    grant.check()?;
    let exchange = async move {
        tokio::pin!(incoming, outgoing);
        let Some(ClientMessage::Hello(hello)) = incoming.next().await.transpose()? else {
            return Err(invalid("expected a Kraken hello"));
        };
        let mut subscription = hub.subscribe(grant, hello).await?;
        // A pipelined fetch must never precede the initial subscription response.
        outgoing.send(subscription.next().await?).await?;
        loop {
            let response = tokio::select! {
                update = subscription.next() => update?,
                frame = incoming.next() => {
                    let Some(message) = frame.transpose()? else { return Ok(()) };
                    let Some(response) = subscription.receive(message).await? else { continue };
                    response
                }
            };
            outgoing.send(response).await?;
        }
    };
    // Include blocked writes in the revocation scope. Waiting for the next
    // subscription poll could leave a stalled socket authorized indefinitely.
    tokio::select! {
        biased;
        _ = revoked.changed() => Err(super::grant::denied()),
        result = exchange => result,
    }
}

#[cfg(feature = "websocket")]
pub use websocket::{drive_websocket, websocket_config};

#[cfg(feature = "websocket")]
mod websocket {
    use std::{future::ready, io};

    use tokio::io::{AsyncRead, AsyncWrite};
    use tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{Message, protocol::WebSocketConfig},
    };

    use super::*;

    const CLIENT_LIMIT: usize = 64 * 1024;
    const SERVER_LIMIT: usize = 16 * 1024 * 1024;

    /// Use at upgrade time to cap incoming frames and fragmented messages
    /// before allocation. The driver also checks complete messages before JSON
    /// decoding if the caller supplied a different handshake configuration.
    pub fn websocket_config() -> WebSocketConfig {
        WebSocketConfig::default()
            .max_message_size(Some(CLIENT_LIMIT))
            .max_frame_size(Some(CLIENT_LIMIT))
            .max_write_buffer_size(SERVER_LIMIT + 256 * 1024)
    }

    /// Run the Kraken protocol over an already upgraded WebSocket.
    ///
    /// Use one UTF-8 JSON text message per envelope. Client messages are
    /// limited to 64 KiB, server messages to 16 MiB including encoding.
    /// Use [Hub::artifact] through a separate authenticated download route for
    /// larger artifacts. Pass [websocket_config] to the server handshake.
    pub async fn drive_websocket<S: Storage, T: AsyncRead + AsyncWrite + Unpin>(
        hub: &Hub<S>,
        grant: Grant,
        socket: WebSocketStream<T>,
    ) -> Result<()> {
        let (writer, reader) = socket.split();
        let incoming = reader.filter_map(|frame| {
            ready(match frame {
                Ok(Message::Text(text)) if text.len() <= CLIENT_LIMIT => {
                    Some(serde_json::from_str(&text).map_err(|_| invalid("invalid Kraken JSON")))
                }
                // Tungstenite queues replies to ping and close. Polling the
                // reader again flushes them and completes the close handshake.
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Close(_)) => None,
                Ok(_) => Some(Err(invalid("expected a bounded Kraken text message"))),
                Err(error) => Some(Err(disconnected(error))),
            })
        });
        let outgoing = writer
            .sink_map_err(disconnected)
            .with(|message| async move {
                tokio::task::spawn_blocking(move || encode(message))
                    .await
                    .map_err(disconnected)?
            });
        run(hub, grant, incoming, outgoing).await
    }

    // Stop serialization as soon as the encoded message exceeds the budget.
    struct Frame(Vec<u8>);

    impl io::Write for Frame {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > SERVER_LIMIT - self.0.len() {
                return Err(io::Error::other("Kraken message too large"));
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn encode(message: ServerMessage) -> Result<Message> {
        // The base64 serializer allocates its string before writing to Frame.
        if let ServerMessage::Artifact { bytes, .. } = &message
            && bytes.len() > SERVER_LIMIT / 4 * 3
        {
            return Err(invalid("artifact requires a separate download"));
        }
        let mut buffer = Frame(Vec::new());
        serde_json::to_writer(&mut buffer, &message)
            .map_err(|_| invalid("Kraken message exceeds the WebSocket encoding budget"))?;
        let text = String::from_utf8(buffer.0)
            .map_err(|_| ApiError::new(ErrorCode::Internal, "invalid Kraken encoding"))?;
        Ok(Message::Text(text.into()))
    }
}

#[cfg(test)]
mod tests {
    use atoll_store::Store;
    use atoll_types::NetworkId;
    use futures_util::{sink, stream};

    use super::*;
    use crate::{Kraken, distribution::ConsumerKind};

    #[tokio::test]
    async fn typed_stream_requires_exactly_one_initial_hello()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
        let hub = Hub::new(cms, "dev", 1)?;
        let grant = Grant::new("edge", ConsumerKind::Proxy, "dev");
        let hello = ClientMessage::Hello(grant.hello());
        for messages in [vec![ClientMessage::Resync], vec![hello.clone(), hello]] {
            let incoming = stream::iter(messages.into_iter().map(Ok::<_, ()>));
            let error = drive(&hub, grant.clone(), incoming, sink::drain())
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
        }
        Ok(())
    }

    #[tokio::test]
    async fn revocation_interrupts_a_stalled_writer()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let cms = Kraken::new(Store::open(dir.path())?, NetworkId::generate());
        let hub = Hub::new(cms, "dev", 1)?;
        let grant = Grant::new("edge", ConsumerKind::Proxy, "dev");
        let hello = ClientMessage::Hello(grant.hello());
        let incoming = stream::iter([Ok::<_, ()>(hello)]);
        let handle = grant.clone();
        let stalled = sink::unfold((), move |(), _| {
            handle.revoke();
            std::future::pending::<Result<()>>()
        });
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            drive(&hub, grant, incoming, stalled),
        )
        .await?
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden);
        Ok(())
    }
}
