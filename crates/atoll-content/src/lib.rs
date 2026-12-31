//! Schema-versioned content for Kraken, the pack compiler, Studio and the runtime.
//!
//! An [`Entry`] binds an editable [`Key`] to a permanent [`ContentId`]. All
//! inter-entry references use the ID, so renaming a key or replacing an asset
//! cannot retarget a saved reference. [`ContentSet::analyze`] checks a frozen
//! snapshot without accessing a filesystem, database or engine registry.
//!
//! Publication requires no [`Severity::Error`] diagnostics and a successful
//! [`ContentSet::plan_carriers`] for the world profile. The asset pipeline verifies
//! blob contents, and the operation registry authorizes actions at execution.
//!
//! A [BlockRegistry] resolves permanent IDs and property sets for one world.
//! [BlockChunk] keeps committed logical states and carriers together and
//! supplies the shared encoder for chunk and block updates.
//!
//! [HudRegistry] joins published bitmap metrics and signed spaces with
//! localized layer definitions. [HudRegistry::preview] produces the Java
//! component and the same drawing instructions on native and WASM targets.
//!
//! [SoundRegistry] indexes the placed sounds of a release by chunk, and
//! [SoundDirector] decides per viewer and tick which of them start and stop.

mod actors;
mod blocks;
mod carrier;
mod furniture;
mod game;
mod hud;
mod identity;
mod items;
mod media;
pub mod rich_text;
mod sounds;
mod validation;

use std::collections::{BTreeMap, BTreeSet};

pub use actors::*;
pub use atoll_types::ContentId;
pub use blocks::*;
pub use carrier::*;
pub use furniture::*;
pub use game::{GAME_VERSION, game_payload};
pub use hud::*;
pub use identity::*;
pub use items::*;
pub use media::*;
use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};
pub use sounds::*;
pub use validation::{
    Dependencies, DependencyGraph, Diagnostic, DiagnosticCode, Reference, Severity,
};
use validation::{Inspect, escape};

/// Current version of the authored entry format.
pub const SCHEMA_VERSION: u32 = 1;

/// Java client profile used by the semantic checks in this version.
pub const JAVA_VERSION: &str = "26.4.1";

/// Ordered rich text. A run contains either literal text or a translation key.
pub type RichText = Vec<TextSpan>;

/// A styled run of text. Colors use six hexadecimal RGB digits after `#`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(extend("oneOf" = [
    {"required": ["text"], "properties": {"text": {"type": "string"}}},
    {"required": ["translate"], "properties": {"translate": {"type": "string"}}}
]))]
pub struct TextSpan {
    /// Literal text.
    pub text: Option<String>,
    /// Localization key, mutually exclusive with `text`.
    #[schemars(extend("pattern" = "\\S"))]
    pub translate: Option<String>,
    /// Optional RGB foreground.
    #[schemars(extend("pattern" = "^#[0-9A-Fa-f]{6}$"))]
    pub color: Option<String>,
    /// Use a bold face.
    #[serde(default)]
    pub bold: bool,
    /// Use an italic face.
    #[serde(default)]
    pub italic: bool,
    /// Custom font, or the default client font when absent.
    pub font: Option<ContentId>,
}

/// One versioned document in a frozen content set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Stable identity assigned once by the authoring service.
    pub id: ContentId,
    /// Unique current name within this set.
    pub key: Key,
    /// Version of the definition schema, independent of the content revision.
    #[schemars(extend("const" = SCHEMA_VERSION))]
    pub schema_version: u32,
    /// Typed body of this revision.
    pub definition: Definition,
}

/// A candidate release. An ordered list preserves duplicate declarations and
/// their source locations for validation. Only active entries resolve.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContentSet {
    /// Active documents in source order.
    pub entries: Vec<Entry>,
    /// Previously issued IDs without an active definition in this snapshot.
    #[serde(default)]
    pub retired: BTreeSet<ContentId>,
    /// Verified assets available to this snapshot, by full logical path.
    #[serde(default)]
    pub assets: BTreeMap<Key, AssetHash>,
}

impl ContentSet {
    /// Resolve a current name to its permanent ID in a validated set.
    pub fn id_for(&self, key: &Key) -> Option<ContentId> {
        self.entries
            .iter()
            .find(|entry| &entry.key == key && !self.retired.contains(&entry.id))
            .map(|entry| entry.id)
    }

    /// Find a definition in a validated set. Retired IDs remain unresolved.
    pub fn entry(&self, id: ContentId) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.id == id && !self.retired.contains(&id))
    }
}

// Keep the wire tags, reference kinds, inspection dispatch and exported
// payload schemas in sync as the document catalog grows.
macro_rules! definitions {
    ($($name:ident),+ $(,)?) => {
        /// The expected type of a content reference.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum Kind {
            $(
                #[doc = concat!("A [`", stringify!($name), "`] document.")]
                $name,
            )+
        }

        /// A kind tag and its corresponding authored payload.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "kind", content = "data", rename_all = "snake_case", deny_unknown_fields)]
        pub enum Definition {
            $(
                #[doc = concat!("A [`", stringify!($name), "`] document.")]
                $name($name),
            )+
        }

        impl Definition {
            /// The kind used to check incoming references.
            pub fn kind(&self) -> Kind {
                match self {
                    $(Self::$name(_) => Kind::$name,)+
                }
            }

            fn inspect(&self, cx: &mut Inspect<'_>) {
                match self {
                    $(Self::$name(body) => body.inspect(cx),)+
                }
            }
        }

        /// Standalone JSON Schemas keyed by Rust type name. Each schema has
        /// a versioned `$id` and resolves its references within that document.
        pub fn schemas() -> BTreeMap<&'static str, Schema> {
            let mut schemas = BTreeMap::from([
                $((stringify!($name), schema_for!($name)),)+
                ("ContentSet", schema_for!(ContentSet)),
                ("Entry", schema_for!(Entry)),
                ("Definition", schema_for!(Definition)),
                ("ContentId", schema_for!(ContentId)),
                ("Key", schema_for!(Key)),
                ("AssetHash", schema_for!(AssetHash)),
                ("AssetRef", schema_for!(AssetRef)),
                ("DependencyGraph", schema_for!(DependencyGraph)),
                ("Diagnostic", schema_for!(Diagnostic)),
                ("CarrierPools", schema_for!(CarrierPools)),
                ("AllocationManifest", schema_for!(AllocationManifest)),
            ]);
            for (name, schema) in &mut schemas {
                schema.insert("$id".into(), format!("urn:atoll:content:v{SCHEMA_VERSION}:{name}").into());
            }
            schemas
        }
    };
}

definitions!(
    Item,
    Block,
    Furniture,
    Rig,
    Mob,
    Npc,
    Sound,
    Font,
    Hud,
    Menu,
    Scene,
    SoundEmitter
);
