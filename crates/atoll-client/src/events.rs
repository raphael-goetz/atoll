use atoll_types::{ApiError, EventAck, EventEnvelope, EventFrame, EventSubscription, EventTicket};

use crate::{
    Client, protocol,
    transport::{Socket, sleep},
    unavailable,
};

const INITIAL_DELAY_MS: u32 = 100;
const MAX_RETRIES: u32 = 7;

impl Client {
    /// Subscribe to committed applications of one operation, strictly after
    /// `after`. Pass zero to replay from the beginning of the outbox.
    pub async fn events(&self, operation: &str, after: u64) -> Result<EventStream, ApiError> {
        let subscription = EventSubscription {
            operation: operation.into(),
            after,
        };
        let socket = self.connect(&subscription).await?;
        Ok(EventStream {
            client: self.clone(),
            subscription,
            socket: Some(socket),
            terminal: None,
        })
    }

    async fn connect(&self, subscription: &EventSubscription) -> Result<Socket, ApiError> {
        self.wait_for_reads().await;
        // Obtain a new single-use ticket on every reconnect. Credentials and
        // subscription data stay out of request URLs and browser history.
        let request = self.post("/v1/events/ticket", false).await?;
        self.wait_for_reads().await;
        let ticket: EventTicket = self.send(request.json(subscription)).await?;
        let mut endpoint = self.endpoint("/v1/events");
        let scheme = if endpoint.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        endpoint.set_scheme(scheme).map_err(|_| protocol())?;
        let origin = self
            .uses_cookie()
            .then(|| self.base.origin().ascii_serialization());
        Socket::connect(endpoint.as_str(), &ticket.ticket, origin.as_deref()).await
    }
}

/// A resumable subscription. Each call to [Self::recv] advances the cursor
/// only when returning an event. Persist that cursor after processing the event
/// to resume across process restarts. Drop the stream to disconnect.
pub struct EventStream {
    client: Client,
    subscription: EventSubscription,
    socket: Option<Socket>,
    terminal: Option<ApiError>,
}

impl EventStream {
    /// Last event returned, or the cursor supplied at subscription time.
    pub fn cursor(&self) -> u64 {
        self.subscription.after
    }

    /// Wait for one event. Reconnect on disconnect or an exhausted server
    /// delivery window. Retry failures with exponential backoff for up to
    /// seven attempts per call. Revocation is terminal.
    pub async fn recv(&mut self) -> Result<EventEnvelope, ApiError> {
        if let Some(error) = &self.terminal {
            return Err(error.clone());
        }
        let mut retries = 0;
        loop {
            if self.client.pause.is_some_and(|paused| paused()) {
                self.socket = None;
                self.client.wait_for_reads().await;
            }
            let Some(socket) = self.socket.as_mut() else {
                if retries >= MAX_RETRIES {
                    return Err(unavailable());
                }
                sleep(INITIAL_DELAY_MS << retries).await;
                retries += 1;
                match self.client.connect(&self.subscription).await {
                    Ok(socket) => self.socket = Some(socket),
                    Err(error) if error.retryable && retries < MAX_RETRIES => continue,
                    Err(error) if error.retryable => return Err(error),
                    Err(error) => return Err(self.stop(error)),
                }
                continue;
            };
            let event = match socket.recv().await {
                Ok(EventFrame::Event(event)) if event.operation == self.subscription.operation => {
                    event
                }
                Ok(EventFrame::Event(_)) => return Err(self.stop(protocol())),
                Ok(EventFrame::Error(error)) => return Err(self.stop(error)),
                Err(error) if !error.retryable => return Err(self.stop(error)),
                Ok(EventFrame::Reset { .. }) | Err(_) => {
                    self.socket = None;
                    continue;
                }
            };
            // If visibility changed during recv, reconnect at the last
            // delivered cursor instead of consuming a background stream.
            if self.client.pause.is_some_and(|paused| paused()) {
                self.socket = None;
                continue;
            }
            let ack = serde_json::to_string(&EventAck {
                cursor: event.cursor,
            })
            .map_err(|_| protocol())?;
            // If cancelled during this send, discard the socket and replay
            // from the previous cursor on the next call. The ack is flow
            // control only, so losing it cannot skip an event.
            if let Some(mut socket) = self.socket.take()
                && socket.send(&ack).await.is_ok()
            {
                self.socket = Some(socket);
            }
            if event.cursor > self.cursor() {
                self.subscription.after = event.cursor;
                return Ok(event);
            }
        }
    }

    fn stop(&mut self, error: ApiError) -> ApiError {
        self.socket = None;
        self.terminal = Some(error.clone());
        error
    }
}
