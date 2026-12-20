//! Versioned presentation, item, block, font and HUD schemas for Kraken.
//!
//! Install [Kraken::register_builtins] once per network. The schema describes
//! the JSON shape and pins the allowed bindings. Saves, [preview] and the
//! consumer compiler all run the same semantic checks. The `client` feature
//! adds matching registration on the consumer's compiler and reads on its view.
//! See `docs/development/kraken-presentations.md` for the authoring contract.
//! Install [Kraken::register_items] for custom items and use [Kraken::item_content]
//! to build from the exact revisions frozen for review.
//! With [Kraken::register_blocks], use [Kraken::block_content] to build both
//! item and block registries from the same release graph.
//! [Kraken::register_huds] installs font and HUD schemas. [Kraken::hud_content]
//! includes these visual definitions in the same frozen pack input.

mod block;
#[cfg(feature = "client")]
mod client;
mod content;
mod hud;
mod item;
mod locale;
mod player;
mod status;

use std::collections::BTreeMap;

use atoll_content::rich_text::{Diagnostic, valid_placeholder};
use atoll_store::Storage;
use atoll_types::{ApiError, ContentId, ErrorCode};
use schemars::schema_for;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value as Json, json};

use crate::{Kraken, Schema, canonical_json};

pub use atoll_content::rich_text::{Kind, Rendered, Value, Values};
pub use block::BLOCK;
pub(crate) use content::check_key;
pub use hud::{FONT, HUD};
pub use item::ITEM;
pub use locale::{CompiledMessage, LocalePolicy, Localized, Message};
pub use player::*;
pub use status::*;

/// Version shared by the first five built-in presentation schemas.
pub const VERSION: u32 = 1;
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
    fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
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

    fn error(self) -> ApiError {
        let mut error = ApiError::new(ErrorCode::InvalidInput, self.message);
        error.details = json!({"path": self.path, "offset": self.offset});
        error
    }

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

/// Type signatures only. Values always come from the caller at render time.
#[derive(Clone, Debug)]
pub struct BindingCatalog {
    viewer: Types,
    public: Types,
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
        Self { viewer, public }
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

    /// Self-contained editor schemas, including the binding signatures for
    /// each surface. A message declares its own signature in its payload.
    pub fn schemas(&self) -> [Schema; 5] {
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

impl<S: Storage> Kraken<S> {
    /// Install all five built-ins atomically. Safe to repeat on startup with
    /// identical schemas. A conflicting schema or binding catalog is an error.
    pub fn register_builtins(&self, catalog: &BindingCatalog) -> crate::Result<()> {
        self.install_schemas(&catalog.schemas(), true)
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
            .schemas()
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

pub(crate) fn validate(
    schema: &Schema,
    id: ContentId,
    payload: &Json,
) -> crate::Result<Vec<crate::Dependency>> {
    if schema.version == atoll_content::SCHEMA_VERSION {
        match schema.id.as_str() {
            ITEM => return item::dependencies(id, payload),
            BLOCK => return block::dependencies(id, payload),
            FONT => return hud::font_dependencies(id, payload),
            HUD => return hud::hud_dependencies(id, payload),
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
