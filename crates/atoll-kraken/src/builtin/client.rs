use atoll_types::{ApiError, ContentId, ErrorCode};
use serde::de::IgnoredAny;

use super::{
    BLOCK, BindingCatalog, CompiledMessage, CompiledSidebar, FONT, FURNITURE, FURNITURE_VERSION,
    Furniture, GAME, Game, HOLOGRAM, HUD, Hologram, INTERACTION_VERSION, ITEM, KIT, Kit, MAP, MENU,
    MESSAGE, MOB, MOTD, Map, Menu, Message, Motd, NETWORK_SETTINGS, NPC, NPC_VERSION,
    NetworkSettings, Npc, Problem, REWARD, RIG, Rendered, Reward, SCENE, SERVER_LIST, SIDEBAR,
    SOUND, SOUND_EMITTER, ServerList, ShapeOnlyFurniture, Sidebar, SidebarPreview, TAB_LIST,
    TabList, VERSION, Values,
};
use crate::{
    Result,
    client::{Boundary, Compiler, View},
    release::conflict,
};

impl Compiler {
    /// Managed servers read the complete granted graph. Native readers
    /// additionally compile the values they use. The proxy delivers packs.
    pub fn server(catalog: &BindingCatalog) -> Result<Self> {
        let mut compiler = Self::default();
        compiler.register_builtins(catalog)?;
        compiler.accept_projected_types();
        compiler.external_packs();
        Ok(compiler)
    }

    /// Stage policy and presentation changes live, gameplay at the next match,
    /// and pack-dependent content after pack acceptance. Install the
    /// bindings this consumer actually provides. Staging and offline recovery
    /// reject revisions that refer to unavailable or differently typed data.
    pub fn register_builtins(&mut self, catalog: &BindingCatalog) -> Result<()> {
        let schemas = catalog.schemas();
        if self.registered(GAME, VERSION)
            || schemas
                .iter()
                .any(|schema| self.registered(&schema.id, schema.version))
        {
            return Err(conflict("built-in schema version already registered"));
        }
        self.register_with(MESSAGE, VERSION, Boundary::Live, |entry: Message| {
            entry.compile().map_err(Problem::error)
        })?;
        let viewer = catalog.viewer.clone();
        self.register_with(SIDEBAR, VERSION, Boundary::Live, move |entry: Sidebar| {
            entry.compile(&viewer).map_err(Problem::error)
        })?;
        let viewer = catalog.viewer.clone();
        self.register_with(TAB_LIST, VERSION, Boundary::Live, move |entry: TabList| {
            entry.compile(&viewer).map_err(Problem::error)
        })?;
        let public = catalog.public.clone();
        self.register_with(MOTD, VERSION, Boundary::Live, move |entry: Motd| {
            entry.compile(&public).map_err(Problem::error)
        })?;
        let public = catalog.public.clone();
        self.register_with(
            SERVER_LIST,
            VERSION,
            Boundary::Live,
            move |entry: ServerList| entry.compile(&public).map_err(Problem::error),
        )?;
        self.register::<NetworkSettings>(NETWORK_SETTINGS, VERSION, Boundary::Live)?;
        self.register_with(
            GAME,
            VERSION,
            Boundary::NextMatch,
            |payload: serde_json::Value| {
                super::validation::decode::<Game>(&super::game_payload(VERSION, &payload))
                    .map_err(Problem::error)
            },
        )?;
        self.register::<Game>(GAME, super::GAME_VERSION, Boundary::NextMatch)?;
        for version in VERSION..=super::MAP_VERSION {
            self.register::<Map>(MAP, version, Boundary::NextMatch)?;
        }
        self.register::<Kit>(KIT, VERSION, Boundary::NextMatch)?;
        self.register::<Reward>(REWARD, VERSION, Boundary::NextMatch)?;
        for version in VERSION..=INTERACTION_VERSION {
            self.register::<Menu>(MENU, version, Boundary::Live)?;
        }
        for version in VERSION..=NPC_VERSION {
            self.register::<Npc>(NPC, version, Boundary::Live)?;
        }
        for version in VERSION..=super::HOLOGRAM_VERSION {
            self.register::<Hologram>(HOLOGRAM, version, Boundary::Live)?;
        }
        for version in VERSION..FURNITURE_VERSION {
            self.register_with(FURNITURE, version, Boundary::Live, |_: IgnoredAny| {
                Ok(ShapeOnlyFurniture)
            })?;
        }
        self.register::<Furniture>(FURNITURE, FURNITURE_VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Item>(ITEM, VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Block>(BLOCK, VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Font>(FONT, VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Hud>(HUD, VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Rig>(RIG, VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Mob>(MOB, VERSION, Boundary::PackReady)?;
        self.register::<atoll_content::Sound>(SOUND, VERSION, Boundary::PackReady)?;
        for version in VERSION..=super::SOUND_EMITTER_VERSION {
            self.register::<atoll_content::SoundEmitter>(
                SOUND_EMITTER,
                version,
                Boundary::PackReady,
            )?;
        }
        for version in VERSION..=super::SCENE_VERSION {
            self.register::<atoll_content::Scene>(SCENE, version, Boundary::PackReady)?;
        }
        self.gameplay_schemas = schemas
            .into_iter()
            .filter(|schema| super::validation::supported(&schema.id, schema.version))
            .map(|schema| (schema.id.clone(), schema))
            .collect();
        Ok(())
    }
}

impl View {
    /// Freeze one match from the already validated, effective dependency set.
    /// Keep a clone of this view for the lifetime of the match.
    pub fn match_pins(&self, id: ContentId) -> Result<super::MatchPins> {
        let absent = || ApiError::new(ErrorCode::NotFound, "game absent from this view");
        let game = self.get::<Game>(id).ok_or_else(absent)?;
        let pin = self.revision(id).ok_or_else(absent)?;
        let release = self.release_for(id).ok_or_else(absent)?;
        let map = self
            .get::<Map>(game.map.id)
            .ok_or_else(|| Problem::new("/map/id", "missing map projection").api(id))?;
        super::MatchPins::collect(pin, game, map, |edge| {
            self.revision(edge.id)
                .filter(|_| self.release_for(edge.id) == Some(release))
                .map(|pin| pin.revision)
        })
        .map_err(|error| error.api(id))
    }

    /// Resolve a localized message directly from this immutable view. Record
    /// [Self::revision] alongside a rendered explanation to retain its terms.
    pub fn message(&self, id: ContentId, locale: &str, values: &Values) -> Result<Rendered> {
        self.get::<CompiledMessage>(id)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "message absent from this view"))?
            .render(locale, values)
            .map_err(|e| e.api(id))
    }

    /// Resolve a sidebar from this immutable view. An audience mismatch is
    /// `Ok(None)`. A missing definition or invalid binding is an error.
    pub fn sidebar(
        &self,
        id: ContentId,
        locale: &str,
        values: &Values,
    ) -> Result<Option<SidebarPreview>> {
        self.get::<CompiledSidebar>(id)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "sidebar absent from this view"))?
            .render(locale, values)
            .map_err(|e| e.api(id))
    }
}
