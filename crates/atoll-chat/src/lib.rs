//! Engine-independent final chat policy.
//!
#![doc = include_str!("../../../docs/architecture/chat.md")]

pub mod config;
pub mod evidence;
pub mod filter;
mod limits;
mod pipeline;
pub mod privacy;

pub use pipeline::{Audience, Enforcement, Pipeline, Preference};
