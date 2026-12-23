use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::OperationId;

/// Stable, transport-independent failure categories.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The requested resource does not exist.
    NotFound,
    /// The current state conflicts with the request or expected revision.
    Conflict,
    /// The request failed validation.
    InvalidInput,
    /// Authentication is required or failed.
    Unauthorized,
    /// The principal lacks the required capability.
    Forbidden,
    /// A request quota was exceeded.
    RateLimited,
    /// A required service is unavailable.
    Unavailable,
    /// An unexpected internal failure prevented completion.
    Internal,
}

impl ErrorCode {
    /// The same stable spelling used in serialized responses.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::InvalidInput => "invalid_input",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::RateLimited => "rate_limited",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Shared failure response for every operation surface.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    /// Stable category for programmatic handling.
    pub code: ErrorCode,
    /// A human-readable explanation safe to disclose to the caller.
    pub message: String,
    /// Operation-specific, redacted diagnostic data, or `null` if absent.
    #[schemars(schema_with = "details_schema")]
    pub details: Value,
    /// Whether retrying the same request may succeed.
    pub retryable: bool,
}

fn details_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": ["object", "null"],
        "properties": {
            "trace_id": generator.subschema_for::<OperationId>(),
            "guidance": {"type": "string"},
            "path": {"type": "string"},
            "field_paths": {"type": "array", "items": {"type": "string"}}
        }
    })
}

impl ApiError {
    /// Create a non-retryable error with no additional details.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Value::Null,
            retryable: false,
        }
    }

    /// Name the caller's next step. It replaces the generic advice that
    /// [`Self::with_trace`] adds for the error category.
    pub fn with_guidance(mut self, next_step: impl Into<String>) -> Self {
        if !self.details.is_object() {
            self.details = if self.details.is_null() {
                json!({})
            } else {
                json!({"cause": self.details})
            };
        }
        self.details["guidance"] = Value::String(next_step.into());
        self
    }

    /// Correlate a wire failure and add corrective guidance, preserving domain diagnostics.
    pub fn with_trace(mut self, id: OperationId) -> Self {
        let guidance = match self.code {
            ErrorCode::InvalidInput => "Check field paths and the operation input schema.",
            ErrorCode::Unauthorized => "Sign in again or replace the credential.",
            ErrorCode::Forbidden => "Check the selected scope and required capability.",
            ErrorCode::Conflict => "Refresh the target and review a new plan.",
            ErrorCode::NotFound => "Check the reference and discover available operations.",
            ErrorCode::RateLimited => "Wait before retrying and reduce parallel requests.",
            ErrorCode::Unavailable => "Check service availability before retrying.",
            ErrorCode::Internal => "Report the trace ID to the operator.",
        };
        if !self.details.is_object() {
            self.details = if self.details.is_null() {
                json!({})
            } else {
                json!({"cause": self.details})
            };
        }
        self.details["trace_id"] = json!(id);
        if self.guidance().is_none() {
            self.details["guidance"] = json!(guidance);
        }
        if let Some(path) = self.details["path"].as_str()
            && self.details["field_paths"].is_null()
        {
            self.details["field_paths"] = json!([path]);
        }
        self
    }

    /// Request correlation, present on errors returned by a transport.
    pub fn trace_id(&self) -> Option<OperationId> {
        self.details["trace_id"].as_str()?.parse().ok()
    }

    /// Safe advice for correcting or reporting this failure.
    pub fn guidance(&self) -> Option<&str> {
        self.details["guidance"].as_str()
    }

    /// Input fields that failed validation, without submitted values.
    pub fn field_paths(&self) -> Vec<&str> {
        match self.details["field_paths"].as_array() {
            Some(paths) => paths.iter().filter_map(Value::as_str).collect(),
            None => self.details["path"].as_str().into_iter().collect(),
        }
    }
}
