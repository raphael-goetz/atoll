//! Binary views of the registry reads. Reauthorize even conditional requests.
//! A digest never grants direct access to the shared object store.
use std::sync::Arc;

use atoll_ops::{Call, Context};
use axum::{
    Extension,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use crate::{Api, Failure, internal};

pub(super) const TILE: &str = "/v1/maps/{map}/{revision}/tiles/{report}/{key}";
pub(super) const THUMBNAIL: &str = "/v1/maps/{map}/{revision}/thumbnail";
pub(super) const ATLAS: &str = "/v1/maps/{map}/{revision}/atlas/{report}";

#[derive(Clone)]
pub(super) struct Immutable;

pub(super) async fn atlas(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    Path((map, revision, report)): Path<(String, String, String)>,
) -> Result<Response, Failure> {
    let input = json!({"map":map,"revision":revision,"report":report});
    let value = read(&api, &ctx, "tiles.atlas", input).await?;
    tokio::task::spawn_blocking(move || artifact(&value, "application/octet-stream", None))
        .await
        .map_err(|_| Failure::new(ctx.request_id, internal()))?
        .ok_or_else(|| Failure::new(ctx.request_id, internal()))
}

pub(super) async fn get(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    Path((map, revision, report, key)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Result<Response, Failure> {
    let input = json!({"map":map,"revision":revision,"report":report,"key":key});
    let value = read(&api, &ctx, "tiles.get", input).await?;
    let mut response = tokio::task::spawn_blocking(move || {
        artifact(&value, "application/octet-stream", Some(&headers))
    })
    .await
    .map_err(|_| Failure::new(ctx.request_id, internal()))?
    .ok_or_else(|| Failure::new(ctx.request_id, internal()))?;
    response.extensions_mut().insert(Immutable);
    Ok(response)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ThumbnailQuery {
    preset: Option<String>,
}

pub(super) async fn thumbnail(
    State(api): State<Arc<Api>>,
    Extension(ctx): Extension<Context>,
    Path((map, revision)): Path<(String, String)>,
    query: Result<Query<ThumbnailQuery>, QueryRejection>,
) -> Result<Response, Failure> {
    let Query(query) = query
        .map_err(|_| Failure::new(ctx.request_id, crate::invalid("Invalid thumbnail query")))?;
    let mut input = json!({"map":map,"revision":revision});
    if let Some(preset) = query.preset {
        input["preset"] = json!(preset);
    }
    let value = read(&api, &ctx, "tiles.thumbnail", input).await?;
    artifact(&value, "image/png", None).ok_or_else(|| Failure::new(ctx.request_id, internal()))
}

async fn read(api: &Api, ctx: &Context, op: &str, input: Value) -> Result<Value, Failure> {
    api.registry
        .dispatch(
            ctx,
            op,
            Call {
                input,
                ..Call::default()
            },
        )
        .await
        .map_err(|error| Failure::new(ctx.request_id, error))
}

fn artifact(value: &Value, mime: &'static str, request: Option<&HeaderMap>) -> Option<Response> {
    let digest = value["digest"].as_str()?;
    let etag = format!("\"{digest}\"");
    let mut response = if request
        .and_then(|h| h.get(header::IF_NONE_MATCH))
        .is_some_and(|tag| tag == &etag)
    {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let bytes = STANDARD.decode(value["data_base64"].as_str()?).ok()?;
        if blake3::hash(&bytes).to_hex().as_str() != digest {
            return None;
        }
        ([(header::CONTENT_TYPE, mime)], bytes).into_response()
    };
    response
        .headers_mut()
        .insert(header::ETAG, etag.parse().ok()?);
    response.headers_mut().insert(
        header::VARY,
        "Cookie, Authorization, X-Atoll-Scope".parse().ok()?,
    );
    response
        .headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().ok()?);
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revalidates_by_digest_and_rejects_damaged_binary() {
        let bytes = b"ATMD";
        let value = json!({"digest":blake3::hash(bytes).to_hex().as_str(),"data_base64":STANDARD.encode(bytes)});
        let mut headers = HeaderMap::new();
        let full = artifact(&value, "application/octet-stream", Some(&headers)).unwrap();
        assert_eq!(full.status(), StatusCode::OK);
        headers.insert(header::IF_NONE_MATCH, full.headers()[header::ETAG].clone());
        let cached = artifact(&value, "application/octet-stream", Some(&headers)).unwrap();
        assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
        let mut damaged = value;
        damaged["data_base64"] = json!("AA==");
        assert!(artifact(&damaged, "application/octet-stream", None).is_none());
    }
}
