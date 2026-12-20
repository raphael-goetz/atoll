use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub details: Value,
    /// Whether retrying the same request may succeed.
    pub retryable: bool,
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
}
