//! Streaming upload routes beside the operation registry. Requests pass the
//! same session, origin, CSRF and rate checks as every other route. Bodies
//! stream into the upload blob namespace and are never held in memory.

use std::{io, sync::Arc};

use atoll_ops::{
    Call, Context,
    uploads::{FileUploadId, UploadKind},
};
use atoll_store::{BlobId, Storage};
use atoll_types::{ApiError, ErrorCode};
use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::json;

use crate::{Api, Failure, internal};

pub(super) const UPLOADS: &str = "/v1/uploads";
pub(super) const PARTS: &str = "/v1/uploads/{upload}/parts";
pub(super) const ASSET: &str = "/v1/assets/{hash}";
const STALL: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UploadQuery {
    kind: UploadKind,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PartQuery {
    offset: u64,
}

/// A blocking reader over body chunks forwarded from the async side.
struct Channel {
    rx: tokio::sync::mpsc::Receiver<Option<Bytes>>,
    current: Bytes,
}

impl io::Read for Channel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.current.is_empty() {
            match self.rx.blocking_recv() {
                Some(Some(chunk)) => self.current = chunk,
                Some(None) => return Ok(0),
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
        let n = buf.len().min(self.current.len());
        buf[..n].copy_from_slice(&self.current.split_to(n));
        Ok(n)
    }
}

fn failure(ctx: &Context, error: ApiError) -> Failure {
    if error.details.get("limit_bytes").is_some() {
        return Failure(
            StatusCode::PAYLOAD_TOO_LARGE,
            error.with_trace(ctx.request_id),
        );
    }
    Failure::new(ctx.request_id, error)
}

/// Forward the body to a blocking worker; stop as soon as the worker is done.
async fn stream<T: Send + 'static>(
    body: Body,
    work: impl FnOnce(Channel) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    let worker = tokio::task::spawn_blocking(move || {
        work(Channel {
            rx,
            current: Bytes::new(),
        })
    });
    let mut body = body.into_data_stream();
    // Only the body's own EOF completes a file or part. Cancellation, a
    // stalled body and a read error all close the channel without that marker.
    while let Ok(next) = tokio::time::timeout(STALL, body.next()).await {
        let Ok(item) = next.transpose() else { break };
        let finished = item.is_none();
        if tx.send(item).await.is_err() || finished {
            break;
        }
    }
    drop(tx);
    worker.await.map_err(|_| internal())?
}

pub(super) async fn upload(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    query: Result<Query<UploadQuery>, QueryRejection>,
    body: Body,
) -> Result<Response, Failure> {
    let Query(query) = query.map_err(|_| {
        Failure::new(
            ctx.request_id,
            crate::invalid("Add ?kind=asset, ?kind=world or ?kind=part and an optional name"),
        )
    })?;
    // Refuse before reading any byte of the body.
    atoll_ops::uploads::authorize(&ctx.principal, query.kind).map_err(|e| failure(&ctx, e))?;
    let uploads = api.uploads.clone();
    let store = api.store.clone();
    let principal = ctx.principal.clone();
    let receipt = stream(body, move |reader| {
        uploads.receive(&store, &principal, query.kind, query.name, reader)
    })
    .await
    .map_err(|e| failure(&ctx, e))?;
    Ok((StatusCode::CREATED, Json(receipt)).into_response())
}

pub(super) async fn part(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    Path(upload): Path<String>,
    query: Result<Query<PartQuery>, QueryRejection>,
    body: Body,
) -> Result<Response, Failure> {
    let upload: FileUploadId = upload
        .parse()
        .map_err(|_| Failure::new(ctx.request_id, crate::invalid("Invalid upload handle")))?;
    let Query(query) = query.map_err(|_| {
        Failure::new(
            ctx.request_id,
            crate::invalid("Add ?offset= with the part's byte offset"),
        )
    })?;
    let uploads = api.uploads.clone();
    let store = api.store.clone();
    let principal = ctx.principal.clone();
    let state = stream(body, move |reader| {
        uploads.receive_part(&store, &principal, upload, query.offset, reader)
    })
    .await
    .map_err(|e| failure(&ctx, e))?;
    Ok(Json(state).into_response())
}

/// Serve a library asset's bytes after the same scope check as `asset.get`.
pub(super) async fn asset(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    Path(hash): Path<String>,
) -> Result<Response, Failure> {
    let trace = ctx.request_id;
    let id: BlobId = hash
        .parse()
        .map_err(|_| Failure::new(trace, crate::invalid("Invalid asset hash")))?;
    let ctx = api.operation_context(ctx);
    let detail = api
        .registry
        .dispatch(
            &ctx,
            "asset.get",
            Call {
                input: json!({ "hash": id }),
                ..Call::default()
            },
        )
        .await
        .map_err(|e| Failure::new(trace, e))?;
    let mime = match detail["asset"]["kind"].as_str() {
        Some("texture" | "font_bitmap") => "image/png",
        Some("sound") => "audio/ogg",
        Some("model" | "blockbench") => "application/json",
        _ => return Err(Failure::new(trace, internal())),
    };
    let store = api.store.clone();
    let bytes = tokio::task::spawn_blocking(move || store.blobs().get(id))
        .await
        .map_err(|_| Failure::new(trace, internal()))?
        .map_err(|_| {
            Failure::new(
                trace,
                ApiError::new(ErrorCode::Unavailable, "Asset bytes are unavailable"),
            )
        })?;
    let mut response = ([(header::CONTENT_TYPE, mime)], bytes).into_response();
    let headers = response.headers_mut();
    for (name, value) in [
        (header::ETAG, format!("\"{id}\"")),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox".into(),
        ),
        (header::VARY, "Cookie, Authorization, X-Atoll-Scope".into()),
    ] {
        if let Ok(value) = value.parse() {
            headers.insert(name, value);
        }
    }
    response.extensions_mut().insert(crate::tiles::Immutable);
    Ok(response)
}

#[cfg(test)]
#[tokio::test]
async fn cancelled_forwarder_is_not_a_complete_upload() {
    use std::io::Read;
    use tokio::sync::oneshot;

    let first = Ok::<_, io::Error>(Bytes::from_static(&[1]));
    let body = Body::from_stream(
        futures_util::stream::iter([first]).chain(futures_util::stream::pending()),
    );
    let (seen, ready) = oneshot::channel();
    let (sent, result) = oneshot::channel();
    let task = tokio::spawn(stream(body, move |mut reader| {
        reader.read_exact(&mut [0]).unwrap();
        seen.send(()).unwrap();
        sent.send(reader.read(&mut [0])).unwrap();
        Ok(())
    }));
    ready.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(
        result.await.unwrap().unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}
