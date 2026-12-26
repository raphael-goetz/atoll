//! Integration tests of `atoll-server`, one module per area, linked as one program.

#[cfg(feature = "arena")]
mod arena_light;
mod boot;
mod checkpoints;
#[cfg(feature = "dev")]
mod dev;
mod games;
