//! Integration tests of `atoll-server`, one module per area, linked as one program.

mod boot;
#[cfg(feature = "dev")]
mod dev;
mod checkpoints;
mod games;
