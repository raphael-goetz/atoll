//! Versioned schemas for presentations, content, network policy and gameplay.
//!
//! Call [Kraken::register_builtins] once per network. The schema describes
//! the JSON shape and pins the allowed bindings. Saves, [preview] and the
//! consumer compiler all run the same semantic checks. The `client` feature
//! adds matching registration on the consumer's compiler and reads on its view.
//! See `docs/development/kraken-gameplay.md` for registration and examples.
//! Use [Kraken::item_content], [Kraken::block_content] or [Kraken::hud_content]
//! to build pack inputs from the exact revisions frozen for review.

#[cfg(not(target_arch = "wasm32"))]
mod block;
#[cfg(all(feature = "client", not(target_arch = "wasm32")))]
mod client;
#[cfg(not(target_arch = "wasm32"))]
mod content;
mod equipment;
mod furniture;
mod game;
#[cfg(not(target_arch = "wasm32"))]
mod hud;
mod interactions;
#[cfg(not(target_arch = "wasm32"))]
mod item;
mod locale;
#[cfg(not(target_arch = "wasm32"))]
mod mob;
mod network;
mod player;
#[cfg(not(target_arch = "wasm32"))]
mod sound;
mod status;
pub mod validation;

use std::collections::BTreeMap;

use atoll_content::rich_text::{Diagnostic, valid_placeholder};
#[cfg(not(target_arch = "wasm32"))]
use atoll_store::{ReadTransaction, Storage};
#[cfg(not(target_arch = "wasm32"))]
use atoll_types::{ApiError, ContentId, ErrorCode};
use schemars::schema_for;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value as Json, json};

#[cfg(not(target_arch = "wasm32"))]
use crate::Kraken;
use crate::{Schema, canonical_json};

pub use atoll_content::rich_text::{Kind, Rendered, Value, Values};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use content::check_key;
pub use equipment::*;
pub use furniture::*;
pub use game::*;
pub use interactions::*;
pub use locale::{CompiledMessage, LocalePolicy, Localized, Message};
pub use network::*;
pub use player::*;
pub use status::*;

/// First version of the built-in schemas.
pub const VERSION: u32 = 1;
/// Version of the menu schema. Version 1 could not name an operation and
/// needed grants that no built-in role holds. Version 3 can show the list of
/// an installed part. Earlier entries stay valid.
pub const INTERACTION_VERSION: u32 = 3;
/// Version 3 adds places, a view range and slim arms, and makes the skin optional.
pub const NPC_PACK_VERSION: u32 = 3;
/// Version 4 lets a character turn its head towards nearby viewers.
pub const NPC_VERSION: u32 = 4;
/// Version 2 adds an optional count of players at a route's destination.
pub const HOLOGRAM_VERSION: u32 = 2;
/// Version 2 also describes a map without a game, such as the one of a lobby.
pub const MAP_VERSION: u32 = 2;
/// Permanent custom item identity.
pub const ITEM: &str = "atoll.item";
/// Custom block definition.
pub const BLOCK: &str = "atoll.block";
/// Bitmap font with named glyphs.
pub const FONT: &str = "atoll.font";
/// HUD referencing fonts by permanent ID and glyphs by name.
pub const HUD: &str = "atoll.hud";
/// Sound event with weighted recordings.
pub const SOUND: &str = "atoll.sound";
/// Placed sound with an area and a schedule.
pub const SOUND_EMITTER: &str = "atoll.sound_emitter";
/// Vanilla events and optional delays between starts. Released IDs still play as before.
pub const SOUND_EMITTER_VERSION: u32 = 2;
/// A private, cancellable timeline with references to released actors and sounds.
pub const SCENE: &str = "atoll.scene";
/// A fixed world origin and automatic starts. Older timelines remain manual.
pub const SCENE_VERSION: u32 = 2;
/// Custom mob with stats, hitboxes, goals, drops and spawn rules.
pub const MOB: &str = "atoll.mob";
/// Animated Blockbench model that mobs refer to by permanent ID.
pub const RIG: &str = "atoll.rig";
/// Schemas whose definitions become part of a Java pack. See [in_pack] for
/// NPCs and furniture, which only join it since [NPC_PACK_VERSION] and
/// [FURNITURE_VERSION].
pub const PACK_SCHEMAS: [&str; 9] = [
    FONT,
    HUD,
    BLOCK,
    ITEM,
    RIG,
    MOB,
    SOUND,
    SOUND_EMITTER,
    SCENE,
];
/// Whether an entry of this schema and version becomes part of a Java pack.
/// A release without any of them needs no pack.
pub fn in_pack(schema: &str, version: u32) -> bool {
    PACK_SCHEMAS.contains(&schema)
        || schema == NPC && version >= NPC_PACK_VERSION
        || schema == FURNITURE && version >= FURNITURE_VERSION
}

/// Localized rich text with an entry-specific signature.
pub const MESSAGE: &str = "atoll.message";
/// Per-viewer sidebar.
pub const SIDEBAR: &str = "atoll.sidebar";
/// Per-viewer tab list.
pub const TAB_LIST: &str = "atoll.tab_list";
/// Standalone two-line description.
pub const MOTD: &str = "atoll.motd";
/// Network status presentation.
pub const SERVER_LIST: &str = "atoll.server_list";

const BINDINGS: &str = "x-atoll-bindings";
const ACTIONS: &str = "x-atoll-actions";
const GROUPS: &str = "x-atoll-groups";
type Types = BTreeMap<String, Kind>;

/// A diagnostic relative to the authored payload, without substituted values.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, thiserror::Error)]
#[error("{path}: {message}")]
pub struct Problem {
    /// JSON Pointer to the field.
    pub path: String,
    /// Corrective guidance.
    pub message: String,
    /// Zero-based UTF-8 byte in the source markup, when applicable.
    pub offset: Option<usize>,
}

impl Problem {
    pub(crate) fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
            offset: None,
        }
    }

    fn markup(path: impl Into<String>, err: Diagnostic) -> Self {
        Self {
            path: path.into(),
            offset: Some(err.offset),
            message: err.to_string(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn error(self) -> ApiError {
        let mut error = ApiError::new(ErrorCode::InvalidInput, self.message);
        error.details = json!({"path": self.path, "offset": self.offset});
        error
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn api(self, id: ContentId) -> ApiError {
        let mut error = self.error();
        error.details["id"] = json!(id);
        error
    }
}

/// Data available at render time. Public data may be exposed before login.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    /// Available for a known player only.
    Viewer,
    /// Available to an anonymous status request and to a known player.
    Public,
}

/// Trusted signatures, route groups and action policies. Values and effective
/// actor permissions come from the caller and never enter the schema.
#[derive(Clone, Debug)]
pub struct BindingCatalog {
    viewer: Types,
    public: Types,
    // None accepts every group ID. The router refuses one that is unknown.
    groups: Option<std::collections::BTreeSet<atoll_types::GroupId>>,
    actions: ActionCatalog,
}

impl Default for BindingCatalog {
    fn default() -> Self {
        use Kind::{Bool, Int, Text};
        let public = Types::from([
            ("online".into(), Int),
            ("server_online".into(), Int),
            ("group_online".into(), Int),
            ("server".into(), Text),
            ("group".into(), Text),
            ("time".into(), Text),
            ("maintenance".into(), Bool),
        ]);
        let mut viewer = public.clone();
        viewer.extend([
            ("player".into(), Text),
            ("rank".into(), Text),
            ("queue_position".into(), Int),
            ("spectator".into(), Bool),
        ]);
        Self {
            viewer,
            public,
            groups: None,
            actions: ActionCatalog::default(),
        }
    }
}

impl BindingCatalog {
    /// Register a distinct provider before installing the schemas or compiler.
    pub fn register(&mut self, name: &str, kind: Kind, scope: Scope) -> Result<(), Problem> {
        if !valid_placeholder(name) || self.viewer.contains_key(name) || self.viewer.len() >= 256 {
            return Err(Problem::new(
                "/bindings",
                "use a distinct placeholder name and at most 256 bindings",
            ));
        }
        self.viewer.insert(name.into(), kind);
        if scope == Scope::Public {
            self.public.insert(name.into(), kind);
        }
        Ok(())
    }

    /// The exact placeholders an editor may offer for this audience.
    pub fn types(&self, scope: Scope) -> &BTreeMap<String, Kind> {
        match scope {
            Scope::Public => &self.public,
            Scope::Viewer => &self.viewer,
        }
    }

    /// Configure the closed vocabulary before installing schemas.
    pub fn actions_mut(&mut self) -> &mut ActionCatalog {
        &mut self.actions
    }

    /// Inspect the installed action signatures.
    pub fn actions(&self) -> &ActionCatalog {
        &self.actions
    }

    /// All editor schemas in the atomic network installation. The existing
    /// presentations and pack schemas retain their exact definitions.
    pub fn schemas(&self) -> Vec<Schema> {
        let mut schemas = Vec::from(self.presentation_schemas());
        schemas.extend([
            item_schema(),
            block_schema(),
            font_schema(),
            hud_schema(),
            rig_schema(),
            mob_schema(),
            sound_schema(),
            sound_emitter_schema(),
            scene_schema(),
            furniture_schema(&self.actions),
            game_schema(),
            map_schema(),
            definition::<Kit>(KIT, "Kit"),
            definition::<Reward>(REWARD, "Reward"),
        ]);
        let mut network = definition::<NetworkSettings>(NETWORK_SETTINGS, "Network settings");
        network.json_schema[GROUPS] = json!(self.groups);
        schemas.push(network);
        for (mut schema, version) in [
            (definition::<Menu>(MENU, "Menu"), INTERACTION_VERSION),
            (definition::<Npc>(NPC, "NPC"), NPC_VERSION),
            (
                definition::<Hologram>(HOLOGRAM, "Hologram"),
                HOLOGRAM_VERSION,
            ),
        ] {
            schema.version = version;
            schema.migrations = (VERSION..version)
                .map(|older| (older, "unchanged".into()))
                .collect();
            // The action type is shared, and its text belongs to the installed
            // menu schema, which must not change.
            let clickers = match schema.id.as_str() {
                NPC => Some("click the NPC or choose the reply in its dialogue"),
                HOLOGRAM => Some("click the hologram"),
                _ => None,
            };
            if let Some(clickers) = clickers {
                describe_approval(&mut schema.json_schema, clickers);
            }
            schema.json_schema[BINDINGS] = json!(self.viewer);
            schema.json_schema[ACTIONS] = json!(self.actions);
            schemas.push(schema);
        }
        schemas
    }

    /// The original presentation-only installation has no network-specific
    /// group or interaction policy to provision.
    pub fn presentation_schemas(&self) -> [Schema; 5] {
        let schema = |id, label: &str, body: schemars::Schema, types: &Types| {
            let mut def = Schema::new(id, VERSION, body.into());
            def.editor.label = label.into();
            def.json_schema[BINDINGS] = json!(types);
            def
        };
        [
            schema(MESSAGE, "Message", schema_for!(Message), &Types::new()),
            schema(SIDEBAR, "Sidebar", schema_for!(Sidebar), &self.viewer),
            schema(TAB_LIST, "Tab list", schema_for!(TabList), &self.viewer),
            schema(MOTD, "MOTD", schema_for!(Motd), &self.public),
            schema(
                SERVER_LIST,
                "Server list",
                schema_for!(ServerList),
                &self.public,
            ),
        ]
    }
}

/// Say in the field text of `run_operation` who an approval covers.
fn describe_approval(schema: &mut Json, clickers: &str) {
    let variants = schema.pointer_mut("/$defs/Action/oneOf");
    for variant in variants.and_then(Json::as_array_mut).into_iter().flatten() {
        if variant["properties"]["kind"]["const"] == "run_operation" {
            variant["description"] = json!(format!(
                "Invoke an explicitly approved operation with exactly its declared inputs. The approval holds for every player who can {clickers}."
            ));
        }
    }
}

fn definition<T: schemars::JsonSchema>(id: &str, label: &str) -> Schema {
    let mut schema = Schema::new(id, VERSION, schema_for!(T).into());
    schema.editor.label = label.into();
    schema
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn pack_schemas() -> [Schema; 10] {
    [
        item_schema(),
        block_schema(),
        font_schema(),
        hud_schema(),
        rig_schema(),
        mob_schema(),
        sound_schema(),
        sound_emitter_schema(),
        scene_schema(),
        furniture_schema(&ActionCatalog::default()),
    ]
}

fn furniture_schema(actions: &ActionCatalog) -> Schema {
    let mut schema = definition::<Furniture>(FURNITURE, "Furniture");
    schema.version = FURNITURE_VERSION;
    schema.json_schema[ACTIONS] = json!(actions);
    schema
}

fn sound_schema() -> Schema {
    definition::<atoll_content::Sound>(SOUND, "Sound")
}

fn sound_emitter_schema() -> Schema {
    let mut schema = definition::<atoll_content::SoundEmitter>(SOUND_EMITTER, "Placed sound");
    schema.version = SOUND_EMITTER_VERSION;
    schema.migrations.insert(VERSION, "unchanged".into());
    schema
}

fn game_schema() -> Schema {
    let mut schema = definition::<Game>(GAME, "Game");
    schema.version = GAME_VERSION;
    schema
        .migrations
        .insert(VERSION, "qualify-game-references".into());
    schema
}

fn map_schema() -> Schema {
    let mut schema = definition::<Map>(MAP, "Released map");
    schema.version = MAP_VERSION;
    schema.migrations.insert(VERSION, "unchanged".into());
    schema
}

fn scene_schema() -> Schema {
    let mut schema = definition::<atoll_content::Scene>(SCENE, "Scene");
    schema.version = SCENE_VERSION;
    schema.migrations.insert(VERSION, "unchanged".into());
    schema
}

/// Does a stored built-in schema have the fields this build installs? A
/// network may still hold an earlier definition under the same version. The
/// bindings, actions and groups are left out, as a network may customise
/// them, and so are descriptions, which change no field. Any other schema
/// family counts as current.
pub fn is_current(stored: &Schema) -> bool {
    let mut installed = BindingCatalog::default().schemas();
    let Some(installed) = installed.iter_mut().find(|s| s.id == stored.id) else {
        return true;
    };
    let mut stored = stored.clone();
    for schema in [&mut *installed, &mut stored] {
        if let Some(body) = schema.json_schema.as_object_mut() {
            for key in [BINDINGS, ACTIONS, GROUPS] {
                body.remove(key);
            }
        }
        strip_descriptions(&mut schema.json_schema);
    }
    *installed == stored
}

/// Remove the `description` annotation of a schema and everything below it.
/// A field that is called `description` stays, and so does literal data.
fn strip_descriptions(schema: &mut Json) {
    match schema {
        Json::Array(schemas) => schemas.iter_mut().for_each(strip_descriptions),
        Json::Object(keywords) => {
            keywords.remove("description");
            for (keyword, value) in keywords {
                match (keyword.as_str(), value) {
                    ("properties" | "patternProperties" | "$defs", Json::Object(named)) => {
                        named.values_mut().for_each(strip_descriptions);
                    }
                    ("default" | "const" | "enum" | "examples", _) => {}
                    (_, value) => strip_descriptions(value),
                }
            }
        }
        _ => {}
    }
}

fn rig_schema() -> Schema {
    definition::<atoll_content::Rig>(RIG, "Animated model")
}

fn mob_schema() -> Schema {
    definition::<atoll_content::Mob>(MOB, "Mob")
}

fn item_schema() -> Schema {
    definition::<atoll_content::Item>(ITEM, "Custom item")
}

fn block_schema() -> Schema {
    definition::<atoll_content::Block>(BLOCK, "Custom block")
}

fn font_schema() -> Schema {
    definition::<atoll_content::Font>(FONT, "Bitmap font")
}

fn hud_schema() -> Schema {
    definition::<atoll_content::Hud>(HUD, "HUD")
}

#[cfg(not(target_arch = "wasm32"))]
impl<S: Storage> Kraken<S> {
    /// Install the complete set atomically. Safe to repeat on startup with
    /// identical schemas. A saved version may differ in editor metadata only.
    /// Any other difference is a conflict that names the schema.
    pub fn register_builtins(&self, catalog: &BindingCatalog) -> crate::Result<()> {
        self.install_schemas(&catalog.schemas(), true)
    }

    /// Install the families of this catalog that the network does not have.
    /// Installed versions are immutable, so the ones that differ from this
    /// build stay in place and are only named.
    pub fn install_missing_builtins(&self, catalog: &BindingCatalog) -> crate::Result<BuiltinSync> {
        let sync = self
            .store
            .read(|tx| BuiltinSync::compare(tx, self.network, catalog.schemas()))?;
        if !sync.missing.is_empty() {
            self.install_schemas(&sync.missing, true)?;
        }
        Ok(sync)
    }
}

/// Difference between the built-in types of this build and a network.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, Default)]
pub struct BuiltinSync {
    pub(crate) missing: Vec<Schema>,
    /// IDs of types that the network has in this version with another
    /// definition, usually from an earlier build. Editor metadata alone does
    /// not count.
    pub differing: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl BuiltinSync {
    /// IDs of the types that the network did not have.
    pub fn added(&self) -> Vec<String> {
        self.missing.iter().map(|def| def.id.clone()).collect()
    }

    pub(crate) fn compare(
        tx: &impl ReadTransaction,
        network: atoll_types::NetworkId,
        schemas: Vec<Schema>,
    ) -> atoll_store::Result<Self> {
        let mut sync = Self::default();
        for schema in schemas {
            let key = (network, schema.id.clone(), schema.version);
            match tx.get(crate::storage::SCHEMAS, &key)? {
                None => sync.missing.push(schema),
                Some(saved) if !schema.matches_saved(&saved.value) => {
                    sync.differing.push(schema.id);
                }
                Some(_) => {}
            }
        }
        Ok(sync)
    }
}

/// An editor preview contains only resolved values, in display order.
#[derive(Clone, Debug, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(tag = "kind", content = "preview", rename_all = "snake_case")]
pub enum Preview {
    /// A message with all arguments substituted.
    Message(#[schemars(with = "RenderedSchema")] Rendered),
    /// Absent if the viewer fails the sidebar condition.
    Sidebar(Option<SidebarPreview>),
    /// Tab list and the player's sort position.
    TabList(TabListPreview),
    /// Selected two-line description.
    Motd(MotdPreview),
    /// Selected status presentation.
    ServerList(ServerListPreview),
}

/// Validated, parsed presentation. An editor can reuse one compilation across
/// many locale and sample changes without parsing the authored JSON again.
#[derive(Clone, Debug)]
pub enum Presentation {
    /// Message and placeholder signature.
    Message(Box<CompiledMessage>),
    /// Sidebar with visibility conditions.
    Sidebar(Box<CompiledSidebar>),
    /// Tab list with rank ordering.
    TabList(Box<CompiledTabList>),
    /// Two-line description with maintenance variant.
    Motd(Box<CompiledMotd>),
    /// Network status including optional icon and displayed counts.
    ServerList(Box<CompiledServerList>),
}

fn decode<T: DeserializeOwned>(payload: &Json) -> Result<T, Problem> {
    T::deserialize(payload)
        .map_err(|_| Problem::new("", "use the fields and types in the presentation schema"))
}

impl Presentation {
    // Both callers check the structural schema before this semantic pass.
    pub(crate) fn compile(schema: &Schema, payload: &Json) -> Result<Self, Problem> {
        let types = Types::deserialize(&schema.json_schema[BINDINGS])
            .map_err(|_| Problem::new("/schema", "install the corresponding built-in schema"))?;
        Ok(match schema.id.as_str() {
            MESSAGE => Self::Message(Box::new(decode::<Message>(payload)?.compile()?)),
            SIDEBAR => Self::Sidebar(Box::new(decode::<Sidebar>(payload)?.compile(&types)?)),
            TAB_LIST => Self::TabList(Box::new(decode::<TabList>(payload)?.compile(&types)?)),
            MOTD => Self::Motd(Box::new(decode::<Motd>(payload)?.compile(&types)?)),
            SERVER_LIST => {
                Self::ServerList(Box::new(decode::<ServerList>(payload)?.compile(&types)?))
            }
            _ => {
                return Err(Problem::new(
                    "/schema",
                    "select a built-in presentation schema",
                ));
            }
        })
    }

    /// Render exactly the selected locale, audience and maintenance variant.
    pub fn render(&self, locale: &str, values: &Values) -> Result<Preview, Problem> {
        Ok(match self {
            Self::Message(m) => Preview::Message(m.render(locale, values)?),
            Self::Sidebar(s) => Preview::Sidebar(s.render(locale, values)?),
            Self::TabList(t) => Preview::TabList(t.render(locale, values)?),
            Self::Motd(m) => Preview::Motd(m.render(locale, values)?),
            Self::ServerList(s) => Preview::ServerList(s.render(locale, values)?),
        })
    }
}

impl BindingCatalog {
    /// Compile one candidate payload with the same normalization, schema and
    /// semantic checks as a save, without touching the authoring store.
    pub fn compile(&self, schema: &str, payload: &Json) -> Result<Presentation, Problem> {
        let def = self
            .presentation_schemas()
            .into_iter()
            .find(|def| def.id == schema)
            .ok_or_else(|| Problem::new("/schema", "select a built-in presentation schema"))?;
        let bytes =
            canonical_json(payload).map_err(|_| Problem::new("", "cannot encode payload"))?;
        let payload = serde_json::from_slice(&bytes)
            .map_err(|_| Problem::new("", "cannot decode payload"))?;
        def.validate_shape(&payload)
            .map_err(|e| Problem::new(e.details["path"].as_str().unwrap_or_default(), e.message))?;
        Presentation::compile(&def, &payload)
    }
}

/// Validate and render one v1 payload with sample data, without reading a store,
/// clock or network. Pass the same catalog used to install the schemas.
pub fn preview(
    schema: &str,
    payload: &Json,
    catalog: &BindingCatalog,
    locale: &str,
    values: &Values,
) -> Result<Preview, Problem> {
    catalog.compile(schema, payload)?.render(locale, values)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn validate(
    schema: &Schema,
    id: ContentId,
    payload: &Json,
    allows: &dyn Fn(&str) -> bool,
) -> crate::Result<Vec<crate::Dependency>> {
    if validation::supported(&schema.id, schema.version) {
        return validation::local(schema, payload, allows).map_err(|e| e.api(id));
    }
    if schema.id == SOUND_EMITTER && (VERSION..=SOUND_EMITTER_VERSION).contains(&schema.version) {
        return sound::emitter_dependencies(id, payload);
    }
    if schema.id == SCENE && (VERSION..=SCENE_VERSION).contains(&schema.version) {
        let scene = atoll_content::Scene::deserialize(payload).map_err(|_| {
            crate::schema::field_error(id, "", "use the fields in the scene schema")
        })?;
        return content::dependencies(id, scene.analyze());
    }
    if schema.version == atoll_content::SCHEMA_VERSION {
        match schema.id.as_str() {
            ITEM => return item::dependencies(id, payload),
            BLOCK => return block::dependencies(id, payload),
            FONT => return hud::font_dependencies(id, payload),
            HUD => return hud::hud_dependencies(id, payload),
            RIG => return mob::rig_dependencies(id, payload),
            MOB => return mob::mob_dependencies(id, payload),
            SOUND => return sound::dependencies(id, payload),
            _ => {}
        }
    }
    if schema.version == VERSION
        && matches!(
            schema.id.as_str(),
            MESSAGE | SIDEBAR | TAB_LIST | MOTD | SERVER_LIST
        )
    {
        Presentation::compile(schema, payload).map_err(|e| e.api(id))?;
    }
    Ok(Vec::new())
}

#[derive(Clone, Copy, Debug)]
struct Limits {
    lines: usize,
    units: usize,
    pixels: usize,
    component_bytes: usize,
}

impl Limits {
    const MESSAGE: Self = Self::new(16, 1024, 4096);
    const MOTD: Self = Self {
        component_bytes: 8192,
        ..Self::new(1, 64, 270)
    };

    const fn new(lines: usize, units: usize, pixels: usize) -> Self {
        Self {
            lines,
            units,
            pixels,
            component_bytes: 65_536,
        }
    }

    fn check(self, rendered: &Rendered, path: &str) -> Result<(), Problem> {
        for (index, line) in rendered.plain.split('\n').enumerate() {
            if index >= self.lines {
                return Err(Problem::new(
                    path,
                    format!("use at most {} lines", self.lines),
                ));
            }
            if line.encode_utf16().count() > self.units {
                return Err(Problem::new(
                    path,
                    format!("limit each line to {} UTF-16 units", self.units),
                ));
            }
        }
        if rendered.pixels > self.pixels {
            return Err(Problem::new(
                path,
                format!(
                    "line measures {} px, maximum {} px",
                    rendered.pixels, self.pixels
                ),
            ));
        }
        let bytes = serde_json::to_vec(&rendered.component)
            .map_err(|_| Problem::new(path, "cannot encode the component"))?;
        if bytes.len() > self.component_bytes {
            return Err(Problem::new(
                path,
                format!(
                    "reduce component formatting to {} bytes",
                    self.component_bytes
                ),
            ));
        }
        Ok(())
    }
}

fn check_refresh(ticks: u16, minimum: u16) -> Result<(), Problem> {
    if !(minimum..=1200).contains(&ticks) {
        return Err(Problem::new(
            "/refresh_ticks",
            format!("refresh every {minimum} to 1200 ticks"),
        ));
    }
    Ok(())
}

// Mirror the serializable component from atoll-content, which exposes no
// JsonSchema implementation for its render result.
#[derive(schemars::JsonSchema)]
#[schemars(rename = "Rendered")]
#[allow(dead_code)]
struct RenderedSchema {
    component: Json,
    plain: String,
    pixels: usize,
}
