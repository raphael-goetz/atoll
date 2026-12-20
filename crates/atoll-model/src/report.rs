use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Failure to produce a faithful rig. No partial IR is returned.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    /// Malformed JSON or an exceeded parsing budget.
    #[error("{reason} at line {line}, column {column}")]
    Json {
        /// One-based line number.
        line: usize,
        /// Column in the input.
        column: usize,
        /// Explanation without source values.
        reason: &'static str,
    },
    /// A malformed field or broken reference.
    #[error("{reason} at {path}")]
    Invalid {
        /// RFC 6901 JSON Pointer from the input root.
        path: String,
        /// Explanation without source values.
        reason: &'static str,
    },
    /// All unsupported element types found during preflight.
    #[error("unsupported Blockbench geometry: {0}")]
    Unsupported(CompatibilityReport),
}

impl ImportError {
    pub(crate) fn invalid(path: impl Into<String>, reason: &'static str) -> Self {
        Self::Invalid {
            path: path.into(),
            reason,
        }
    }
}

/// Source-level issues. Element bounds and rotation warnings describe direct
/// export to the Java 1.21.4 pack fixture. More recent targets may support
/// additional rotations. The importer keeps original values for the baker.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    /// Polygon meshes cannot be represented as rigid cuboids.
    UnsupportedMesh,
    /// A texture mesh requires geometry generation.
    UnsupportedTextureMesh,
    /// The element is neither a cube nor a locator.
    UnsupportedElement,
    /// At least one inflated endpoint, after centering the bone at (8, 8, 8),
    /// is outside [-16, 32] on some axis. The maximum possible span is 48.
    CubeOutOfBounds,
    /// Direct legacy item elements permit only -45, -22.5, 0, 22.5 and 45 degrees.
    UnsupportedRotationAngle,
    /// Direct legacy item elements permit at most one nonzero rotation axis.
    MultiAxisRotation,
    /// The rig exceeds the configured bone budget.
    TooManyBones,
    /// An asset could not be resolved or an enabled face lacks a valid slot.
    MissingTexture,
    /// Empty group metadata exists outside the active outliner.
    UnusedGroup,
}

/// One finding in the original document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Diagnostic {
    /// Stable machine-readable classification.
    pub code: DiagnosticCode,
    /// RFC 6901 JSON Pointer from the input root.
    pub path: String,
}

/// Ordered findings. A rejected geometry import also returns a report via
/// [`ImportError::Unsupported`], so editors can highlight all offending objects.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CompatibilityReport {
    /// Issues in deterministic traversal order.
    pub diagnostics: Vec<Diagnostic>,
}

impl CompatibilityReport {
    pub(crate) fn push(&mut self, code: DiagnosticCode, path: impl Into<String>) {
        self.diagnostics.push(Diagnostic {
            code,
            path: path.into(),
        });
    }
}

impl std::fmt::Display for CompatibilityReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, finding) in self.diagnostics.iter().enumerate() {
            if i != 0 {
                f.write_str(", ")?;
            }
            write!(f, "{:?} at {}", finding.code, finding.path)?;
        }
        Ok(())
    }
}
