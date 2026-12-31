//! Deterministic resource pack compiler for multiple target versions and an embedded pack host.
//!
//! Roadmap steps 32–35, 37, 42 and 50.
//!
#![doc = include_str!("../README.md")]

pub mod assets;
pub mod compiler;
pub mod host;
pub mod offer;
pub mod parts;

pub use compiler::bedrock;
