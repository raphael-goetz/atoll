//! Bedrock resources and server-side definitions for a frozen release.
//!
//! The index stays on the server. Resolve the permanent content ID first,
//! then use the name or number from this particular connection's index.
//! The network adapter owns packet framing and conversion to binary tags.

mod allocation;
mod index;

pub use index::{
    BedrockAllocations, BedrockEntry, BedrockIndex, BlockDefinition, EntityDefinition, Picture,
};
