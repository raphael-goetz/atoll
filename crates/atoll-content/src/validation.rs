use std::collections::{BTreeMap, BTreeSet};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    AssetHash, AssetRef, Block, ContentId, ContentSet, Definition, Font, Furniture, Glyph,
    GlyphRef, Hud, Item, JAVA_VERSION, Key, Kind, Mob, RichText, Rig, SCHEMA_VERSION, Scene,
    SceneActor, Sound, SoundEmitter, Track, Vec3,
};

/// Whether a finding blocks publication.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Publication cannot proceed.
    Error,
    /// Informational finding for review.
    Warning,
}

/// Stable machine-readable reason. Match on the code instead of the prose.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticCode {
    /// Multiple declarations of the same permanent ID.
    DuplicateId,
    /// Multiple entries claim the same editable key.
    DuplicateKey,
    /// A retired ID cannot also be active.
    RetiredId,
    /// Unsupported definition schema version.
    UnsupportedSchema,
    /// The referenced definition or named glyph is absent.
    UnresolvedReference,
    /// The target exists but is of the wrong kind.
    WrongReferenceKind,
    /// An edge closes a dependency cycle.
    DependencyCycle,
    /// No asset is available at the requested logical path.
    MissingAsset,
    /// The available asset has a different digest.
    AssetMismatch,
    /// A field falls outside its allowed domain.
    InvalidRange,
    /// The selected Java profile cannot represent these settings together.
    UnsupportedCombination,
    /// A prior reservation is inconsistent with the pool or requested family.
    CarrierConflict,
    /// No unused slot is available in the requested family.
    CarrierExhausted,
}

/// A validation finding with a location in the input JSON document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Diagnostic {
    /// Publication impact.
    pub severity: Severity,
    /// Machine-readable classification.
    pub code: DiagnosticCode,
    /// RFC 6901 JSON Pointer from the input root.
    pub path: String,
    /// Explanation for editors.
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn error(
        code: DiagnosticCode,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: Severity::Error,
            code,
            path: path.into(),
            message: message.into(),
        }
    }
}

/// One typed edge, including its original location even when resolution fails.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// Permanent target ID as authored.
    pub target: ContentId,
    /// Required target kind.
    pub expected: Kind,
    /// JSON Pointer to the ID within the source set.
    pub path: String,
}

/// Direct dependencies of one entry.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dependencies {
    /// One edge per field, including repeated uses of the same target.
    pub references: Vec<Reference>,
    /// Distinct logical asset bindings.
    pub assets: BTreeSet<AssetRef>,
}

/// Dependency information for a candidate release.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DependencyGraph {
    /// Outgoing dependencies indexed by source ID, including isolated entries.
    pub nodes: BTreeMap<ContentId, Dependencies>,
}

impl DependencyGraph {
    /// Direct users of a definition in permanent ID order.
    pub fn dependents(&self, id: ContentId) -> impl Iterator<Item = ContentId> + '_ {
        self.nodes.iter().filter_map(move |(&source, deps)| {
            deps.references
                .iter()
                .any(|edge| edge.target == id)
                .then_some(source)
        })
    }

    /// Report back edges in deterministic depth-first order. An explicit stack
    /// keeps long chains of authored references off the native and WASM stacks.
    pub fn cycles(&self) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        let mut visited = BTreeSet::new();
        let mut active = BTreeSet::new();
        for (&root, deps) in &self.nodes {
            if !visited.insert(root) {
                continue;
            }
            active.insert(root);
            let mut stack = vec![(root, deps.references.iter())];
            while let Some((source, edges)) = stack.last_mut() {
                let Some(edge) = edges.next() else {
                    active.remove(source);
                    stack.pop();
                    continue;
                };
                if active.contains(&edge.target) {
                    errors.push(Diagnostic::error(
                        DiagnosticCode::DependencyCycle,
                        &edge.path,
                        format!(
                            "Reference from {source} to {} closes a dependency cycle",
                            edge.target
                        ),
                    ));
                } else if let Some(next) = self.nodes.get(&edge.target)
                    && visited.insert(edge.target)
                {
                    active.insert(edge.target);
                    stack.push((edge.target, next.references.iter()));
                }
            }
        }
        errors
    }
}

impl Item {
    /// Validate one draft payload and extract all typed dependencies with
    /// payload-relative pointers. The frozen set resolves the edges and assets.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Block {
    /// Validate one draft block and collect its model, texture, loot and
    /// sound dependencies. The release graph resolves their exact revisions.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Furniture {
    /// Validate one draft furnishing and collect its model dependency.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Rig {
    /// Validate one draft rig and collect its model and texture bindings.
    /// The pack compiler reads the bones and clips from the model file.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Mob {
    /// Validate one draft mob and collect its rig and drop dependencies.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Font {
    /// Validate one draft font and collect its bitmap dependencies.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Hud {
    /// Validate the complete localized draft and collect its font references.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Sound {
    /// Validate one draft sound and collect its recordings and nested events.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl SoundEmitter {
    /// Validate one draft emitter and collect its sound reference.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

impl Scene {
    /// Validate one draft scene and collect actor, sound and font references.
    pub fn analyze(&self) -> (Dependencies, Vec<Diagnostic>) {
        analyze_draft(|cx| self.inspect(cx))
    }
}

fn analyze_draft(inspect: impl FnOnce(&mut Inspect<'_>)) -> (Dependencies, Vec<Diagnostic>) {
    let mut dependencies = Dependencies::default();
    let mut diagnostics = Vec::new();
    inspect(&mut Inspect {
        path: String::new(),
        definitions: &BTreeMap::new(),
        available: &BTreeMap::new(),
        dependencies: &mut dependencies,
        diagnostics: &mut diagnostics,
    });
    diagnostics.retain(|d| {
        !matches!(
            d.code,
            DiagnosticCode::UnresolvedReference | DiagnosticCode::MissingAsset
        )
    });
    (dependencies, diagnostics)
}

impl ContentSet {
    /// Check identities, references, asset bindings, ranges, Java compatibility
    /// and cycles. Malformed keys, hashes and IDs fail earlier during decoding.
    #[must_use]
    pub fn validate(&self) -> Vec<Diagnostic> {
        self.analyze().1
    }

    /// Extract both the dependency graph and validation results in one traversal.
    /// Broken edges remain inspectable so an editor can repair incomplete drafts.
    pub fn analyze(&self) -> (DependencyGraph, Vec<Diagnostic>) {
        let mut diagnostics = Vec::new();
        let mut definitions = BTreeMap::new();
        let mut keys = BTreeSet::new();
        for (i, entry) in self.entries.iter().enumerate() {
            if let std::collections::btree_map::Entry::Vacant(slot) = definitions.entry(entry.id) {
                slot.insert(&entry.definition);
            } else {
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::DuplicateId,
                    format!("/entries/{i}/id"),
                    format!("Content ID {} already declared", entry.id),
                ));
            }
            if self.retired.contains(&entry.id) {
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::RetiredId,
                    format!("/entries/{i}/id"),
                    format!("Content ID {} is marked retired", entry.id),
                ));
            }
            if !keys.insert(&entry.key) {
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::DuplicateKey,
                    format!("/entries/{i}/key"),
                    format!("Key {} already declared", entry.key),
                ));
            }
            if entry.schema_version != SCHEMA_VERSION {
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::UnsupportedSchema,
                    format!("/entries/{i}/schema_version"),
                    format!("Expected content schema version {SCHEMA_VERSION}"),
                ));
            }
        }
        definitions.retain(|id, _| !self.retired.contains(id));

        let mut graph = DependencyGraph::default();
        let mut automatic = 0;
        for (i, entry) in self.entries.iter().enumerate() {
            if matches!(&entry.definition, Definition::Scene(scene) if scene.starts.is_some()) {
                automatic += 1;
                if automatic > crate::MAX_AUTOMATIC_SCENES {
                    diagnostics.push(Diagnostic::error(
                        DiagnosticCode::InvalidRange,
                        format!("/entries/{i}/definition/data/starts"),
                        "A release can have up to 32 automatic scenes",
                    ));
                }
            }
            entry.definition.inspect(&mut Inspect {
                path: format!("/entries/{i}/definition/data"),
                definitions: &definitions,
                available: &self.assets,
                dependencies: graph.nodes.entry(entry.id).or_default(),
                diagnostics: &mut diagnostics,
            });
        }
        diagnostics.extend(graph.cycles());
        (graph, diagnostics)
    }

    /// Check the bone every mob hitbox follows. [`Self::validate`] cannot do
    /// this, because bones are inside the model files. `bones` holds the bone
    /// names of each imported rig, repeats included. A rig without an entry
    /// has no bones.
    #[must_use]
    pub fn check_hitbox_bones(&self, bones: &BTreeMap<ContentId, Vec<String>>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let Definition::Mob(mob) = &entry.definition else {
                continue;
            };
            let known = bones
                .get(&mob.model)
                .map_or(&[] as &[String], Vec::as_slice);
            for (j, hitbox) in mob.hitboxes.iter().enumerate() {
                let Some(bone) = &hitbox.bone else {
                    continue;
                };
                let problem = match known.iter().filter(|name| *name == bone).count() {
                    1 => continue,
                    0 => "has no bone",
                    _ => "has more than one bone",
                };
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::UnresolvedReference,
                    format!("/entries/{i}/definition/data/hitboxes/{j}/bone"),
                    format!(
                        "Hitbox {j} of {}: rig {} {problem} named {bone:?}",
                        entry.key, mob.model
                    ),
                ));
            }
        }
        diagnostics
    }

    /// Check the clips every mob names. `clips` holds the clip names of each
    /// imported rig, for the same reason as in [`Self::check_hitbox_bones`].
    #[must_use]
    pub fn check_mob_clips(&self, clips: &BTreeMap<ContentId, Vec<String>>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let Definition::Mob(mob) = &entry.definition else {
                continue;
            };
            let known = clips.get(&mob.model);
            for (field, clip) in mob.animations.named() {
                if known.is_some_and(|names| names.iter().any(|name| name == clip)) {
                    continue;
                }
                diagnostics.push(Diagnostic::error(
                    DiagnosticCode::UnresolvedReference,
                    format!("/entries/{i}/definition/data/animations/{field}"),
                    format!(
                        "Animation of {}: rig {} has no clip named {clip:?}",
                        entry.key, mob.model
                    ),
                ));
            }
        }
        diagnostics
    }

    /// Check each scene clip against the imported rig, including a mob's model.
    /// A skin-only NPC has no animation rig.
    #[must_use]
    pub fn check_scene_clips(&self, clips: &BTreeMap<ContentId, Vec<String>>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        for (i, entry) in self.entries.iter().enumerate() {
            let Definition::Scene(scene) = &entry.definition else {
                continue;
            };
            for (j, track) in scene.tracks.iter().enumerate() {
                let Track::Actor { actor, cues } = track else {
                    continue;
                };
                let path = format!("/entries/{i}/definition/data/tracks/{j}");
                let rig = match actor {
                    SceneActor::Rig(id) => *id,
                    SceneActor::Mob(id) => {
                        let Some(Definition::Mob(mob)) = self.entry(*id).map(|e| &e.definition)
                        else {
                            // ContentSet::validate reports missing and mistyped references.
                            continue;
                        };
                        mob.model
                    }
                    SceneActor::Npc(_) => {
                        diagnostics.push(Diagnostic::error(
                            DiagnosticCode::UnsupportedCombination,
                            format!("{path}/actor/kind"),
                            "NPCs have no animation rig. Use a rig or a mob for a scene actor.",
                        ));
                        continue;
                    }
                };
                let known = clips.get(&rig);
                for (k, cue) in cues.iter().enumerate() {
                    let clip = &cue.value;
                    if !known.is_some_and(|names| names.contains(clip)) {
                        diagnostics.push(Diagnostic::error(
                            DiagnosticCode::UnresolvedReference,
                            format!("{path}/cues/{k}/value"),
                            format!(
                                "Rig {rig} has no clip named {clip:?} for scene {}",
                                entry.key
                            ),
                        ));
                    }
                }
            }
        }
        diagnostics
    }
}

/// Escape one dynamic RFC 6901 reference token, before joining it to a path.
pub(crate) fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

// The same walk validates and records every reference, so a newly added edge
// participates in cycle checks even if the draft has other errors.
pub(crate) struct Inspect<'a> {
    path: String,
    definitions: &'a BTreeMap<ContentId, &'a Definition>,
    available: &'a BTreeMap<Key, AssetHash>,
    dependencies: &'a mut Dependencies,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl Inspect<'_> {
    pub(crate) fn at(&mut self, suffix: &str, inspect: impl FnOnce(&mut Self)) {
        let len = self.path.len();
        self.path.push_str(suffix);
        inspect(self);
        self.path.truncate(len);
    }

    fn error(&mut self, code: DiagnosticCode, suffix: &str, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::error(
            code,
            format!("{}{suffix}", self.path),
            message,
        ));
    }

    pub(crate) fn invalid(&mut self, suffix: &str, message: impl Into<String>) {
        self.error(DiagnosticCode::InvalidRange, suffix, message);
    }

    pub(crate) fn unsupported(&mut self, suffix: &str, message: impl Into<String>) {
        self.error(
            DiagnosticCode::UnsupportedCombination,
            suffix,
            format!("Java {JAVA_VERSION}: {}", message.into()),
        );
    }

    pub(crate) fn reference(&mut self, suffix: &str, target: ContentId, expected: Kind) {
        self.dependencies.references.push(Reference {
            target,
            expected,
            path: format!("{}{suffix}", self.path),
        });
        match self.definitions.get(&target) {
            None => self.error(
                DiagnosticCode::UnresolvedReference,
                suffix,
                format!("No active {expected:?} definition for {target}"),
            ),
            Some(found) if found.kind() != expected => self.error(
                DiagnosticCode::WrongReferenceKind,
                suffix,
                format!(
                    "Expected {expected:?}, but {target} is a {:?}",
                    found.kind()
                ),
            ),
            Some(_) => {}
        }
    }

    /// Use the largest legal stack until the draft's items are resolved.
    pub(crate) fn stack_limit(&self, item: ContentId) -> u8 {
        match self.definitions.get(&item) {
            Some(Definition::Item(item)) => item.stack_limit(),
            _ => 99,
        }
    }

    pub(crate) fn asset(&mut self, suffix: &str, asset: &AssetRef) {
        self.dependencies.assets.insert(asset.clone());
        match self.available.get(&asset.path) {
            None => self.error(
                DiagnosticCode::MissingAsset,
                &format!("{suffix}/path"),
                format!("The file {} is not in the asset library", asset.path),
            ),
            Some(hash) if hash != &asset.hash => self.error(
                DiagnosticCode::AssetMismatch,
                &format!("{suffix}/hash"),
                format!(
                    "This entry still uses earlier contents of the file {}. Select the file again",
                    asset.path
                ),
            ),
            Some(_) => {}
        }
    }

    pub(crate) fn textures(&mut self, textures: &BTreeMap<String, AssetRef>) {
        for (name, texture) in textures {
            let path = format!("/textures/{}", escape(name));
            if name.trim().is_empty() {
                self.invalid(&path, "Texture variable must have a name");
            }
            self.asset(&path, texture);
        }
    }

    pub(crate) fn glyph(&mut self, suffix: &str, glyph: &GlyphRef) {
        self.reference(&format!("{suffix}/font"), glyph.font, Kind::Font);
        if let Some(Definition::Font(font)) = self.definitions.get(&glyph.font)
            && !font.has_glyph(&glyph.glyph)
        {
            self.error(
                DiagnosticCode::UnresolvedReference,
                &format!("{suffix}/glyph"),
                format!("Glyph is missing from font {}", glyph.font),
            );
        }
    }

    pub(crate) fn bitmap(&mut self, suffix: &str, glyph: &GlyphRef) {
        self.glyph(suffix, glyph);
        if let Some(Definition::Font(font)) = self.definitions.get(&glyph.font)
            && matches!(font.glyphs.get(&glyph.glyph), Some(Glyph::Space { .. }))
        {
            self.unsupported(
                &format!("{suffix}/glyph"),
                "This field requires a bitmap glyph",
            );
        }
    }

    pub(crate) fn rich_text(&mut self, suffix: &str, text: &RichText) {
        for (i, span) in text.iter().enumerate() {
            self.at(&format!("{suffix}/{i}"), |cx| {
                if span.text.is_some() == span.translate.is_some() {
                    cx.invalid("", "Set exactly one of text or translate");
                }
                if span
                    .translate
                    .as_ref()
                    .is_some_and(|key| key.trim().is_empty())
                {
                    cx.invalid("/translate", "Translation key cannot be blank");
                }
                if let Some(color) = &span.color
                    && !(color.len() == 7
                        && color.starts_with('#')
                        && color[1..].bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    cx.invalid("/color", "Expected an RGB color in #RRGGBB format");
                }
                if let Some(font) = span.font {
                    cx.reference("/font", font, Kind::Font);
                }
            });
        }
    }

    pub(crate) fn position(&mut self, suffix: &str, position: &Vec3) {
        for (axis, coordinate) in position.iter().enumerate() {
            if !coordinate.is_finite() {
                self.invalid(&format!("{suffix}/{axis}"), "Coordinate must be finite");
            }
        }
    }

    pub(crate) fn operation(&mut self, suffix: &str, name: &str) {
        if !name.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        }) {
            self.invalid(
                suffix,
                "Expected a dotted operation name with nonempty identifier segments",
            );
        }
    }
}
