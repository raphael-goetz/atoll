//! Versioned REST discovery and dispatch for the Atoll operation registry.

use std::sync::Arc;

use atoll_ops::{Call, Context, Registry};
use atoll_types::{ApiError, ErrorCode};
use axum::{
    Extension, Json, Router,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor, value::MapAccessDeserializer};

/// Expose operations under `/v1/operations` without opening a listener.
///
/// Authentication middleware can supply a fresh [Context] in each request's
/// extensions. Without one, the local demo grants only `system.read`.
pub fn router(registry: impl Into<Arc<Registry>>) -> Router {
    Router::new()
        .route("/v1/operations", get(list))
        .route("/v1/operations/{name}", post(call))
        .method_not_allowed_fallback(wrong_method)
        .fallback(unknown_route)
        .with_state(registry.into())
}

fn request_context(extension: Option<Extension<Context>>) -> Context {
    extension.map_or_else(Context::local, |Extension(ctx)| ctx)
}

async fn list(
    State(registry): State<Arc<Registry>>,
    context: Option<Extension<Context>>,
) -> Result<impl IntoResponse, Failure> {
    let ctx = request_context(context);
    registry
        .export(&ctx.principal)
        .map(Json)
        .map_err(|error| failure(ctx.annotate(error)))
}

type Failure = (StatusCode, Json<ApiError>);

// Serde also accepts positional arrays (including `[]`) as a struct. Require
// an object on the wire and let Call reject duplicate and unknown fields.
struct OperationBody(Call);

impl<'de> Deserialize<'de> for OperationBody {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;

        impl<'de> Visitor<'de> for Object {
            type Value = OperationBody;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("an operation request object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                Call::deserialize(MapAccessDeserializer::new(map)).map(OperationBody)
            }
        }

        deserializer.deserialize_map(Object)
    }
}

async fn unknown_route(context: Option<Extension<Context>>) -> Failure {
    let error = ApiError::new(ErrorCode::NotFound, "Unknown API route");
    failure(request_context(context).annotate(error))
}

async fn wrong_method(context: Option<Extension<Context>>) -> Failure {
    let error = ApiError::new(ErrorCode::InvalidInput, "Method not allowed on this route");
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(request_context(context).annotate(error)),
    )
}

async fn call(
    State(registry): State<Arc<Registry>>,
    context: Option<Extension<Context>>,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<OperationBody>, JsonRejection>,
) -> Result<impl IntoResponse, Failure> {
    let ctx = request_context(context);
    let invalid = |status, message| {
        (
            status,
            Json(ctx.annotate(ApiError::new(ErrorCode::InvalidInput, message))),
        )
    };
    let Path(name) = path.map_err(|e| invalid(e.status(), "Invalid operation name"))?;
    // Axum's rejection text can include submitted values. Keep diagnostics safe.
    let Json(OperationBody(call)) = body.map_err(|e| {
        let message = match e.status() {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => "Use Content-Type application/json",
            StatusCode::PAYLOAD_TOO_LARGE => "Reduce the request body size",
            _ => "Send a JSON object with valid input, mode and optional plan_id",
        };
        invalid(e.status(), message)
    })?;
    registry
        .dispatch(&ctx, &name, call)
        .await
        .map(Json)
        .map_err(failure)
}

fn failure(error: ApiError) -> Failure {
    let status = match error.code {
        ErrorCode::InvalidInput => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorCode::Forbidden => StatusCode::FORBIDDEN,
        ErrorCode::NotFound => StatusCode::NOT_FOUND,
        ErrorCode::Conflict => StatusCode::CONFLICT,
        ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ErrorCode::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, Json(error))
}
