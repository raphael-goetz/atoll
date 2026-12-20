//! Browser-owned cookies and Origin. Keep callbacks alive exactly as long as
//! their socket, and close on local queue overflow to trigger cursor replay.

use atoll_types::{ApiError, EventFrame};
use futures_channel::mpsc::{Receiver, channel};
use futures_util::{
    StreamExt,
    future::{Either, select},
};
use gloo_timers::future::TimeoutFuture;
use js_sys::Array;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{MessageEvent, WebSocket};

use crate::{protocol, unavailable};

pub(super) async fn sleep(ms: u32) {
    TimeoutFuture::new(ms).await;
}

pub(super) struct Socket {
    ws: WebSocket,
    frames: Receiver<Result<EventFrame, ApiError>>,
    _message: Closure<dyn FnMut(MessageEvent)>,
    _close: Closure<dyn FnMut()>,
}

impl Socket {
    pub(super) async fn connect(
        url: &str,
        ticket: &str,
        _: Option<&str>,
    ) -> Result<Self, ApiError> {
        let protocols = Array::of2(&"atoll.v1".into(), &format!("ticket.{ticket}").into());
        let ws = WebSocket::new_with_str_sequence(url, &protocols).map_err(|_| unavailable())?;
        let (mut tx, frames) = channel(64);
        let mut closed = tx.clone();
        let (mut ready, mut opened) = channel(1);
        let mut failed = ready.clone();
        let open = Closure::<dyn FnMut()>::new(move || {
            let _ = ready.try_send(());
        });
        let close = Closure::<dyn FnMut()>::new(move || {
            failed.close_channel();
            closed.close_channel();
        });
        let source = ws.clone();
        let message = Closure::<dyn FnMut(MessageEvent)>::new(move |event: MessageEvent| {
            let frame = event
                .data()
                .as_string()
                .and_then(|text| serde_json::from_str(&text).ok())
                .ok_or_else(protocol);
            if tx.try_send(frame).is_err() {
                tx.close_channel();
                let _ = source.close();
            }
        });
        ws.set_onopen(Some(open.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(message.as_ref().unchecked_ref()));
        ws.set_onclose(Some(close.as_ref().unchecked_ref()));
        ws.set_onerror(Some(close.as_ref().unchecked_ref()));
        let socket = Self {
            ws,
            frames,
            _message: message,
            _close: close,
        };
        let result = select(opened.next(), TimeoutFuture::new(10_000)).await;
        socket.ws.set_onopen(None);
        if !matches!(result, Either::Left((Some(()), _))) {
            return Err(unavailable());
        }
        if socket.ws.protocol() != "atoll.v1" {
            return Err(protocol());
        }
        Ok(socket)
    }

    pub(super) async fn recv(&mut self) -> Result<EventFrame, ApiError> {
        self.frames
            .next()
            .await
            .unwrap_or_else(|| Err(unavailable()))
    }

    pub(super) async fn send(&mut self, text: &str) -> Result<(), ApiError> {
        self.ws.send_with_str(text).map_err(|_| unavailable())
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.ws.set_onopen(None);
        self.ws.set_onclose(None);
        self.ws.set_onerror(None);
        self.ws.set_onmessage(None);
        let _ = self.ws.close();
    }
}
