use atoll_types::{ApiError, ContentId, ErrorCode};

use super::{
    BindingCatalog, CompiledMessage, CompiledSidebar, MESSAGE, MOTD, Message, Motd, Problem,
    Rendered, SERVER_LIST, SIDEBAR, ServerList, Sidebar, SidebarPreview, TAB_LIST, TabList,
    VERSION, Values,
};
use crate::{
    Result,
    client::{Boundary, Compiler, View},
    release::conflict,
};

impl Compiler {
    /// Allow the five presentation types at the live boundary. Install the
    /// bindings this consumer actually provides. Staging and offline recovery
    /// reject revisions that refer to unavailable or differently typed data.
    pub fn register_builtins(&mut self, catalog: &BindingCatalog) -> Result<()> {
        if [MESSAGE, SIDEBAR, TAB_LIST, MOTD, SERVER_LIST]
            .iter()
            .any(|id| self.registered(id, VERSION))
        {
            return Err(conflict("presentation schema version already registered"));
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
        )
    }
}

impl View {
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
