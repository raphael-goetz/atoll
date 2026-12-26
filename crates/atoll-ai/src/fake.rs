//! A deterministic OpenAI-compatible chat completions server for tests.
//!
//! It listens on an ephemeral loopback port, answers each request with the
//! next scripted [Reply] and records what it received, so tests can check
//! headers and request bodies. It never contacts a real model.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

/// One scripted answer.
#[derive(Clone, Debug)]
pub enum Reply {
    /// A chat completion with this content and derived usage.
    Answer(String),
    /// A chat completion without a usage report.
    Unmetered(String),
    /// An error status with a body that echoes the request headers, to
    /// prove that error bodies are never shown.
    Status(u16),
    /// Take the request and never answer.
    Stall,
    /// This chat completion, once the test calls `notify_one`.
    Held(Arc<Notify>, String),
}

/// A request as received.
#[derive(Clone, Debug)]
pub struct Recorded {
    /// The `Authorization` header, if any.
    pub authorization: Option<String>,
    /// The JSON body.
    pub body: Value,
}

#[derive(Default)]
struct Script {
    replies: VecDeque<Reply>,
    requests: Vec<Recorded>,
}

type Shared = Arc<Mutex<Script>>;

/// A running fake provider. The server stops when this value is dropped.
pub struct FakeProvider {
    endpoint: String,
    script: Shared,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeProvider {
    /// Start the server with scripted replies. Once they run out it answers
    /// with status 503.
    pub async fn start(replies: impl IntoIterator<Item = Reply>) -> std::io::Result<Self> {
        let script: Shared = Arc::new(Mutex::new(Script {
            replies: replies.into_iter().collect(),
            requests: Vec::new(),
        }));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let endpoint = format!("http://{}/v1", listener.local_addr()?);
        let app = Router::new()
            .route("/v1/chat/completions", post(complete))
            .with_state(script.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            endpoint,
            script,
            task,
        })
    }

    /// Base URL to configure, such as `http://127.0.0.1:41234/v1`.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Append more replies.
    pub fn push(&self, reply: Reply) {
        lock(&self.script).replies.push_back(reply);
    }

    /// Requests received so far.
    pub fn requests(&self) -> Vec<Recorded> {
        lock(&self.script).requests.clone()
    }
}

fn lock(script: &Shared) -> std::sync::MutexGuard<'_, Script> {
    script.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn complete(
    State(script): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let prompt_tokens = (body.to_string().len() as u64).div_ceil(4);
    let model = body["model"].as_str().unwrap_or("fake").to_owned();
    let reply = {
        let mut script = lock(&script);
        script.requests.push(Recorded {
            authorization: authorization.clone(),
            body,
        });
        script.replies.pop_front()
    };
    let answer = |content: String, usage: bool| {
        let mut value = json!({
            "id": "fake",
            "object": "chat.completion",
            "model": model,
            "choices": [{"index": 0, "finish_reason": "stop",
                "message": {"role": "assistant", "content": content}}],
        });
        if usage {
            value["usage"] = json!({
                "prompt_tokens": prompt_tokens,
                "completion_tokens": (content.len() as u64).div_ceil(4),
            });
        }
        Json(value).into_response()
    };
    match reply {
        Some(Reply::Answer(content)) => answer(content, true),
        Some(Reply::Unmetered(content)) => answer(content, false),
        Some(Reply::Stall) => std::future::pending().await,
        Some(Reply::Held(release, content)) => {
            release.notified().await;
            answer(content, true)
        }
        Some(Reply::Status(code)) => {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (
                status,
                format!("rejected {}", authorization.unwrap_or_default()),
            )
                .into_response()
        }
        None => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
