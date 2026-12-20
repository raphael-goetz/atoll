use atoll_types::{ContentId, PlayerId, ReleaseId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::rich_text::Values;

atoll_types::define_id!(HudScopeId, "hsc");
atoll_types::define_id!(HudHandleId, "hud");

/// Session and owner association minted by the engine. A fresh scope is
/// required on reconnect, match change or instance replacement.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct HudHandle {
    /// Viewer who owns this presentation.
    pub viewer: PlayerId,
    /// Server-owned scope whose exit releases this handle.
    pub scope: HudScopeId,
    /// Distinct presentation within the scope.
    pub id: HudHandleId,
}

/// Complete inputs for a single viewer. Resolve the matching release and
/// check its pack has been applied before rendering.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HudView {
    /// Frozen pack and metrics revision.
    pub release: ReleaseId,
    /// Active HUD definition in that revision.
    pub hud: ContentId,
    /// Current viewer locale, normalized by layout.
    pub locale: String,
    /// Viewer-local substitutions.
    #[serde(default)]
    pub values: Values,
}

/// Presentation commands for the engine adapter. The handle is never
/// authorization. Check the owning scope and viewer on every command.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HudCommand {
    /// Begin a new presentation, optionally covering another until expiry.
    Create {
        /// Fresh, server-issued identity.
        handle: HudHandle,
        /// Initial rendering inputs.
        view: HudView,
    },
    /// Replace the inputs for a still-live handle.
    Update {
        /// Must match the complete original identity.
        handle: HudHandle,
        /// New locale, values or definition.
        view: HudView,
    },
    /// Release only this presentation and restore any covered one.
    Remove {
        /// Must match the complete original identity.
        handle: HudHandle,
    },
}
