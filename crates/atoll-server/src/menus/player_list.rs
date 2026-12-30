//! The player list uses the same view of the network and the same per-viewer
//! bindings as an open menu. No new task, listener or source of player data.
use super::{Commands, Instant, Menus, State, Timestamp, View, bindings, lock};
use atoll_kraken::builtin::CompiledTabList;
use atoll_pumpkin::Huds;
use std::time::Duration;

#[derive(Default)]
pub(super) struct Captions {
    template: Option<CompiledTabList>,
    target: Option<Huds>,
    due: Option<Instant>,
}

impl Captions {
    pub(super) fn load(&mut self, view: &View) {
        // There is one native list. As for duplicate item bindings the
        // lowest content ID wins, independent of manifest iteration order.
        self.template = view
            .iter::<CompiledTabList>()
            .min_by_key(|(id, _)| *id)
            .map(|(_, template)| template.clone());
        self.due = self.template.as_ref().map(|_| Instant::now());
    }

    pub(super) fn replace(&mut self, next: &mut Self) {
        std::mem::swap(&mut self.template, &mut next.template);
        // An absent replacement still needs one refresh to withdraw old text.
        if self.template.is_some() || next.template.is_some() {
            self.due = Some(Instant::now());
        }
    }
}

impl Commands {
    pub(crate) fn bind_player_list(&self, huds: &Huds) {
        if let Some((_, state)) = &self.runtime {
            lock(state).list.target = Some(huds.clone());
        }
    }
}

impl State {
    pub(super) fn refresh_captions(&mut self, menus: &Menus) {
        let now = Instant::now();
        if self.list.due.is_none_or(|due| now < due) {
            return;
        }
        let Some(huds) = &self.list.target else {
            return;
        };
        let template = self.list.template.as_ref();
        let at = Timestamp::now();
        let result = huds.update_player_lists(|player| {
            let template = template?;
            let viewer = menus.viewer(player).ok()?;
            let locale = viewer.locale.clone().unwrap_or_else(|| "en".into());
            let values = bindings(viewer, at, player, self);
            let lines = template.captions(&locale, &values).ok()?;
            Some(lines.map(|text| text.component))
        });
        if let Err(error) = result {
            tracing::warn!(%error, "Player list update failed");
        }
        self.list.due =
            template.map(|t| now + Duration::from_millis(u64::from(t.refresh_ticks()) * 50));
    }
}
