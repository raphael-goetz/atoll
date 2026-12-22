//! Optional model providers and the bounded session loop behind Tern, the
//! Studio assistant, and AI moderation assist.
//!
//! Atoll never needs a model. When an operator configures one, it is either
//! a remote service speaking the OpenAI-compatible chat completions protocol
//! with an operator-supplied key ([ProviderKind::Remote]) or a local server
//! speaking the same protocol on this machine or a private network
//! ([ProviderKind::Local]).
//!
//! - [provider] sends one bounded request and never reveals the key.
//! - [limits] reserves token and cost budget before every request and
//!   settles the reported usage afterwards.
//! - [proposal] parses an untrusted model answer into a typed draft or
//!   operation proposal, with a precise rejection reason.
//! - [session] bounds rounds and repairs and stops on repeated failures.
//! - [triage] builds the strict, advisory classification call of AI
//!   moderation assist and validates its answer.
//!
//! This crate knows nothing about the operation registry. `atoll-ops`
//! registers the `assistant.*` operations that call it and routes every
//! proposed change through plan and apply.

pub mod limits;
pub mod proposal;
pub mod provider;
pub mod session;
pub mod triage;

#[cfg(feature = "fake")]
pub mod fake;

pub use limits::{Estimate, Ledger, LimitError, Limits, Pricing, Reservation};
pub use proposal::{DraftKind, DraftProposal, OperationProposal, Rejection};
pub use provider::{
    ApiKey, ChatRequest, Completion, Message, OpenAiCompatible, Provider, ProviderError,
    ProviderKind, ProviderSettings, Role, SettingsError, Usage,
};
pub use session::{Meter, MeterError, Outcome, Step, StepResult, TurnError, run};
