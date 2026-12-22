//! Kraken `atoll.menu` entries of the pinned release as engine windows, the
//! reserved `menu.open` and `menu.close` console lines (`atoll:menu `) and
//! the click actions they bind.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

use anyhow::{Context, Result, ensure};
use atoll_content::{
    ContentId, HudRegistry, ItemRegistry, SPACE_FONT,
    rich_text::{Values, normalize_locale},
    space_advances,
};
use atoll_kraken::{
    builtin::{Action, Menu, RenderedPage},
    client::View,
};
use atoll_ops::{
    actors::REGISTRY_ARTIFACT,
    menu_live::{Command, PREFIX},
};
use atoll_pack::compiler::{release_hud_registry, release_registries};
use atoll_pumpkin::{MenuEvent, MenuEventKind, MenuStack, MenuView, Menus, RunningEngine};
use atoll_types::{PlayerId, ReleaseId};
use serde_json::{Value as Json, json};
use tracing::{info, warn};

struct Open {
    menu: ContentId,
    page: usize,
    locale: String,
    revision: u64,
}

struct State {
    view: View,
    items: Option<ItemRegistry>,
    huds: Option<HudRegistry>,
    open: BTreeMap<PlayerId, Open>,
}

/// Menu runtime of one managed generation.
#[derive(Default)]
pub(crate) struct Commands {
    runtime: Option<(Menus, Arc<Mutex<State>>)>,
}

/// A signed cursor movement in the shared space font.
fn shift(mut pixels: f32) -> Json {
    let mut table: Vec<(char, f32)> = space_advances().into_iter().collect();
    table.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let mut text = String::new();
    for (ch, advance) in table {
        while pixels != 0.0 && advance.signum() == pixels.signum() && advance.abs() <= pixels.abs()
        {
            text.push(ch);
            pixels -= advance;
        }
    }
    json!({"font": SPACE_FONT, "text": text})
}

/// Turn a rendered page into an engine window. Each clickable slot reports
/// its own index as the action ID. The background bitmap is drawn from the
/// title's origin, eight pixels left of the label like the vanilla chest
/// title, then the cursor returns for the localized title.
fn window(
    page: &RenderedPage,
    items: Option<&ItemRegistry>,
    huds: Option<&HudRegistry>,
    locale: &str,
) -> MenuView {
    let mut title = vec![];
    if let Some(background) = &page.background
        && let Some(font) = huds.and_then(|h| h.font(background.font))
        && let Some(glyph) = font.glyphs.get(&background.glyph)
    {
        title.push(shift(-8.0));
        title
            .push(json!({"font": font.key, "text": glyph.character.to_string(), "color": "white"}));
        title.push(shift(8.0 - glyph.advance as f32));
    }
    title.push(page.title.component.clone());
    let slots = page
        .slots
        .iter()
        .map(|slot| {
            let stack = items.and_then(|r| r.stack(slot.item, 1, locale).ok());
            MenuStack {
                index: slot.index,
                item: stack
                    .as_ref()
                    .map_or_else(|| "minecraft:paper".to_owned(), |s| s.material.to_string()),
                model: stack.as_ref().map(|s| s.item_model.to_string()),
                count: 1,
                name: slot.label.component.clone(),
                action: slot.action.is_some().then_some(u32::from(slot.index)),
            }
        })
        .collect();
    MenuView {
        title: json!({"text": "", "extra": title}),
        rows: page.rows,
        slots,
    }
}

impl State {
    fn page(&self, menu: ContentId, page: usize, locale: &str) -> Result<RenderedPage> {
        let menu = self
            .view
            .get::<Menu>(menu)
            .context("menu not in the active release")?;
        menu.render_page(page, locale, &Values::new())
            .map_err(|_| anyhow::anyhow!("menu page cannot be rendered"))
    }

    fn show(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        menu: ContentId,
        page: usize,
        locale: String,
    ) -> Result<()> {
        let rendered = self.page(menu, page, &locale)?;
        let view = window(&rendered, self.items.as_ref(), self.huds.as_ref(), &locale);
        let revision = match self.open.get(&player) {
            Some(_) => menus
                .update(player, &view)
                .or_else(|_| menus.open(player, &view))?,
            None => menus.open(player, &view)?,
        };
        self.open.insert(
            player,
            Open {
                menu,
                page,
                locale,
                revision,
            },
        );
        Ok(())
    }

    // Each event refers to the revision it was made against. Anything for
    // an older view is ignored; the engine already refused stale clicks.
    fn event(&mut self, menus: &Menus, event: MenuEvent) -> Result<()> {
        let Some(open) = self.open.get(&event.player) else {
            return Ok(());
        };
        if open.revision != event.revision {
            return Ok(());
        }
        match event.kind {
            MenuEventKind::Closed => {
                self.open.remove(&event.player);
            }
            MenuEventKind::Refused => {}
            MenuEventKind::Action(index) => {
                let rendered = self.page(open.menu, open.page, &open.locale)?;
                let action = rendered
                    .slots
                    .iter()
                    .find(|slot| u32::from(slot.index) == index)
                    .and_then(|slot| slot.action.clone())
                    .context("action not bound at this revision")?;
                match action {
                    Action::OpenMenu { menu } => {
                        let locale = open.locale.clone();
                        self.show(menus, event.player, menu, 0, locale)?;
                    }
                    other => {
                        // Operation, game event, kit and reward dispatch are
                        // not wired to the menu runtime yet.
                        info!(action = ?std::mem::discriminant(&other), "menu action not dispatched");
                    }
                }
            }
        }
        Ok(())
    }
}

/// Start the menu runtime for the pinned release. Item icons and window
/// backgrounds come from the release's registry artifact.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
) -> Result<Commands> {
    let Some((view, _)) = active else {
        return Ok(Commands::default());
    };
    let registry = view.artifact(REGISTRY_ARTIFACT);
    let items = registry
        .map(release_registries)
        .transpose()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?
        .map(|(_, items, _)| items);
    let huds = registry
        .map(release_hud_registry)
        .transpose()
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let (menus, mut events) = engine.install_menus();
    let state = Arc::new(Mutex::new(State {
        view: view.clone(),
        items,
        huds,
        open: BTreeMap::new(),
    }));
    let (pump, shared) = (menus.clone(), Arc::clone(&state));
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if let Err(error) = state.event(&pump, event) {
                warn!(%error, "menu action rejected");
            }
        }
    });
    Ok(Commands {
        runtime: Some((menus, state)),
    })
}

impl Commands {
    /// Only lines outside the reserved prefix return false. A malformed
    /// reserved line never reaches the game command dispatcher.
    pub(crate) fn handle(
        &mut self,
        line: &str,
        locale: impl Fn(PlayerId) -> Option<String>,
    ) -> Result<bool> {
        let Some(payload) = line.strip_prefix(PREFIX) else {
            ensure!(line != PREFIX.trim_end(), "missing menu command");
            return Ok(false);
        };
        let command = serde_json::from_str::<Command>(payload).context("invalid menu command")?;
        let (menus, state) = self.runtime.as_ref().context("no content release")?;
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        match command {
            Command::Open {
                player,
                menu,
                page,
                locale: requested,
            } => {
                let locale = requested
                    .or_else(|| locale(player))
                    .and_then(|l| normalize_locale(&l))
                    .unwrap_or_else(|| "en".into());
                state.show(menus, player, menu, usize::from(page), locale)?;
            }
            Command::Close { player } => {
                state.open.remove(&player);
                menus.close(player)?;
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shifts_compose_exact_signed_movements() {
        let advances = space_advances();
        for pixels in [-8.0_f32, 8.0, -175.5, 3.0] {
            let text = shift(pixels)["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let total: f32 = text.chars().map(|c| advances[&c]).sum();
            assert_eq!(total, pixels);
        }
    }
}
