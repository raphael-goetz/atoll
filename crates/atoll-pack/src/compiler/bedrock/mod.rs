//! Bedrock resources and server-side definitions for a frozen release.
//!
//! The index stays on the server. Resolve the permanent content ID first,
//! then use the name or number from this particular connection's index.
//! The network adapter owns packet framing and conversion to binary tags.

mod allocation;
mod entities;
mod hud;
mod index;
mod items;
mod media;
mod pack;
mod validate;

use entities::bake;
pub use hud::{BedrockHud, BedrockLine};
pub use index::{
    BedrockAllocations, BedrockEntry, BedrockIndex, BlockDefinition, EntityDefinition, Picture,
};
pub use items::block_state_token;

use std::collections::BTreeMap;

use atoll_content::{ContentId, ContentSet, Severity};
use serde_json::Value;

use super::{
    Diagnostic, DiagnosticCode, Files, PackManifest, TargetProfile, canonical_json,
    render::Renderer,
};
pub use pack::{BedrockManifest, BedrockPack, VERSION};

/// A Bedrock capacity failure must not invalidate a working Java release or
/// let its successor reuse a number that was already issued.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BedrockOmission {
    /// Last successful assignments, with no partially allocated numbers.
    pub allocations: BedrockAllocations,
    /// Why the companion pack could not be offered.
    pub warning: Diagnostic,
}

impl PackManifest {
    /// The reservations to pass to the next dual-edition build.
    pub fn bedrock_allocations(&self) -> Option<&BedrockAllocations> {
        self.bedrock
            .as_ref()
            .map(|m| &m.allocations)
            .or_else(|| self.bedrock_omission.as_ref().map(|m| &m.allocations))
    }
}

pub(super) struct Builder<'a> {
    index: BedrockIndex,
    files: Files,
    profile: &'a TargetProfile,
    size: u64,
    warnings: BTreeMap<ContentId, Vec<String>>,
}

impl Builder<'_> {
    fn put(&mut self, name: String, bytes: Vec<u8>) -> Result<(), Diagnostic> {
        if !pack::safe(&name) {
            return Err(Diagnostic::error(
                DiagnosticCode::OutputConflict,
                "/bedrock/files",
                "A Bedrock file name is unsafe or longer than 80 characters.",
            ));
        }
        super::render::put(
            &mut self.files,
            &mut self.size,
            self.profile,
            name,
            bytes,
            "/bedrock/files",
        )
    }

    fn json(&mut self, name: String, value: &Value) -> Result<(), Diagnostic> {
        let bytes = canonical_json(value)?;
        validate::check_size(value, bytes.len())?;
        self.put(name, bytes)
    }

    fn warn(&mut self, id: ContentId, message: impl Into<String>) {
        let messages = self.warnings.entry(id).or_default();
        let message = message.into();
        if !messages.contains(&message) {
            messages.push(message);
        }
    }
}

impl BedrockManifest {
    /// Resolve saved findings against the caller's entry order.
    pub fn diagnostics(&self, content: &ContentSet) -> Vec<Diagnostic> {
        let mut findings = Vec::new();
        for (i, entry) in content.entries.iter().enumerate() {
            if let Some(messages) = self.warnings.get(&entry.id) {
                for message in messages {
                    findings.push(Diagnostic {
                        severity: Severity::Warning,
                        code: DiagnosticCode::UnsupportedFeature,
                        path: format!("/entries/{i}/definition/data"),
                        message: message.clone(),
                    });
                }
            }
        }
        findings
    }
}

pub(super) fn generate<'a>(
    source: &Renderer<'a>,
    previous: &BedrockAllocations,
) -> Result<(Builder<'a>, BedrockAllocations), Diagnostic> {
    let (allocations, index) = previous.plan(source.content)?;
    let mut out = Builder {
        index,
        files: Files::new(),
        profile: source.profile,
        size: 0,
        warnings: BTreeMap::new(),
    };
    media::generate(&mut out, source)?;
    items::generate(&mut out, source)?;
    entities::generate(&mut out, source)?;
    hud::check(&mut out, source.content);
    Ok((out, allocations))
}
