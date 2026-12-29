//! The bounded loop of one assistant turn.
//!
//! A turn sends the conversation, validates the answer and, if it is
//! invalid, sends the rejection back as repair feedback. It stops after the
//! configured rounds or repairs, on a repeated identical rejection, on an
//! exhausted budget, at the deadline or on a provider failure. It never
//! repeats a request whose outcome is uncertain.

use std::time::Instant;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    ChatRequest, Estimate, LimitError, Limits, Message, Provider, ProviderError, Rejection,
    Reservation, Role, Usage,
};

/// Budget accounting for one network, backed by durable storage.
pub trait Meter: Send + Sync {
    /// Reserve the estimated tokens and cost in a serialized write.
    fn reserve(&self, estimate: Estimate) -> Result<Reservation, MeterError>;
    /// Charge the reported usage, or the whole reservation without a report.
    fn settle(&self, reservation: Reservation, usage: Option<Usage>) -> Result<(), MeterError>;
    /// Return a reservation for a request that was never sent.
    fn release(&self, reservation: Reservation) -> Result<(), MeterError>;
}

/// A refused or failed reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MeterError {
    /// A configured limit refused the request.
    #[error(transparent)]
    Limit(#[from] LimitError),
    /// The ledger could not be read or written.
    #[error("Usage accounting is unavailable")]
    Unavailable,
}

/// What happened in one round.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum StepResult {
    /// The answer passed validation.
    Accepted,
    /// The answer was invalid and sent back for repair.
    Rejected {
        /// Why.
        rejection: Rejection,
    },
    /// The provider failed.
    Failed {
        /// Fixed provider error text.
        message: String,
    },
}

/// One model round, recorded without prompt or answer text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Step {
    /// One-based round number.
    pub round: u8,
    /// Model that answered.
    pub model: String,
    /// Reported usage, absent when unknown.
    pub usage: Option<Usage>,
    /// Result of this round.
    pub result: StepResult,
}

/// A validated answer and the rounds that produced it.
#[derive(Debug)]
pub struct Outcome<T> {
    /// The validated value.
    pub value: T,
    /// Raw accepted answer text, for display. Untrusted.
    pub answer: String,
    /// Every round in order.
    pub steps: Vec<Step>,
}

/// Why a turn ended without an accepted answer.
#[derive(Debug, thiserror::Error)]
pub enum TurnError {
    /// The budget refused the next request.
    #[error("{0}")]
    Meter(MeterError, Vec<Step>),
    /// The provider failed. Never retried.
    #[error("{0}")]
    Provider(ProviderError, Vec<Step>),
    /// The answer stayed invalid after all repairs.
    #[error("The model answer was rejected: {0}")]
    Invalid(Rejection, Vec<Step>),
    /// The same rejection came back twice in a row.
    #[error("The model repeated an invalid answer: {0}")]
    Repeated(Rejection, Vec<Step>),
    /// The turn ran out of time before another round.
    #[error("The assistant ran out of time")]
    Deadline(Vec<Step>),
}

impl TurnError {
    /// Rounds that ran before the turn ended.
    pub fn steps(&self) -> &[Step] {
        match self {
            Self::Meter(_, steps)
            | Self::Provider(_, steps)
            | Self::Invalid(_, steps)
            | Self::Repeated(_, steps)
            | Self::Deadline(steps) => steps,
        }
    }
}

/// Run one bounded turn.
///
/// `validate` receives the untrusted answer text and returns the typed
/// value or a [Rejection] that is sent back to the model.
pub async fn run<T>(
    provider: &dyn Provider,
    meter: &dyn Meter,
    limits: &Limits,
    mut messages: Vec<Message>,
    deadline: Instant,
    mut validate: impl FnMut(&str) -> Result<T, Rejection>,
) -> Result<Outcome<T>, TurnError> {
    let rounds = limits
        .max_rounds
        .min(limits.max_repairs.saturating_add(1))
        .max(1);
    let mut steps = Vec::new();
    let mut previous: Option<Rejection> = None;
    for round in 1..=rounds {
        if Instant::now() >= deadline {
            return Err(TurnError::Deadline(steps));
        }
        let request = ChatRequest {
            messages: messages.clone(),
            max_tokens: limits.max_completion_tokens,
            json: true,
        };
        let prompt_bytes = messages.iter().map(|m| m.content.len() as u64 + 16).sum();
        let reservation = match meter.reserve(Estimate {
            prompt_bytes,
            max_tokens: request.max_tokens,
        }) {
            Ok(reservation) => reservation,
            Err(error) => return Err(TurnError::Meter(error, steps)),
        };
        let model = provider.settings().model.clone();
        // The synchronous budget and permission checks can take the rest of the turn.
        if Instant::now() >= deadline {
            meter
                .release(reservation)
                .map_err(|e| TurnError::Meter(e, steps.clone()))?;
            return Err(TurnError::Deadline(steps));
        }
        let completion =
            match tokio::time::timeout_at(deadline.into(), provider.complete(&request)).await {
                Ok(Ok(completion)) => completion,
                Ok(Err(error)) => {
                    let settled = if error.may_be_charged() {
                        meter.settle(reservation, None)
                    } else {
                        meter.release(reservation)
                    };
                    settled.map_err(|e| TurnError::Meter(e, steps.clone()))?;
                    steps.push(Step {
                        round,
                        model,
                        usage: None,
                        result: StepResult::Failed {
                            message: error.to_string(),
                        },
                    });
                    return Err(TurnError::Provider(error, steps));
                }
                Err(_) => {
                    meter
                        .settle(reservation, None)
                        .map_err(|e| TurnError::Meter(e, steps.clone()))?;
                    steps.push(Step {
                        round,
                        model,
                        usage: None,
                        result: StepResult::Failed {
                            message: ProviderError::Uncertain.to_string(),
                        },
                    });
                    return Err(TurnError::Deadline(steps));
                }
            };
        meter
            .settle(reservation, completion.usage)
            .map_err(|e| TurnError::Meter(e, steps.clone()))?;
        match validate(&completion.content) {
            Ok(value) => {
                steps.push(Step {
                    round,
                    model: completion.model,
                    usage: completion.usage,
                    result: StepResult::Accepted,
                });
                return Ok(Outcome {
                    value,
                    answer: completion.content,
                    steps,
                });
            }
            Err(rejection) => {
                steps.push(Step {
                    round,
                    model: completion.model,
                    usage: completion.usage,
                    result: StepResult::Rejected {
                        rejection: rejection.clone(),
                    },
                });
                if previous.as_ref() == Some(&rejection) {
                    return Err(TurnError::Repeated(rejection, steps));
                }
                if round == rounds {
                    return Err(TurnError::Invalid(rejection, steps));
                }
                messages.push(Message::new(Role::Assistant, completion.content));
                messages.push(Message::new(
                    Role::User,
                    format!(
                        "The answer was rejected. Fix it and answer with the corrected JSON object only. {rejection}"
                    ),
                ));
                previous = Some(rejection);
            }
        }
    }
    Err(TurnError::Deadline(steps))
}
