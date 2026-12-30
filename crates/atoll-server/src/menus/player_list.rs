//! Sidebar and list captions use the same release, viewer bindings and
//! refresh task as menus. Each template keeps its own evaluation interval.
use super::{Commands, Instant, Menus, PlayerId, State, Timestamp, Values, View, bindings, lock};
use atoll_kraken::builtin::{CompiledSidebar, CompiledTabList};
use atoll_pumpkin::{Huds, MenuViewer};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Captions {
    list: Option<CompiledTabList>,
    sidebar: Option<CompiledSidebar>,
    target: Option<Huds>,
    arrivals: u64,
    list_due: Option<Instant>,
    sidebar_due: Option<Instant>,
}

fn first<T: Send + Sync + Clone + 'static>(view: &View) -> Option<T> {
    // Each surface has a single owner. As for duplicate item bindings the
    // lowest content ID wins, independent of manifest iteration order.
    view.iter::<T>()
        .min_by_key(|(id, _)| *id)
        .map(|(_, template)| template.clone())
}

impl Captions {
    pub(super) fn load(&mut self, view: &View) {
        self.list = first(view);
        self.sidebar = first(view);
        self.list_due = self.list.as_ref().map(|_| Instant::now());
        self.sidebar_due = self.sidebar.as_ref().map(|_| Instant::now());
    }

    pub(super) fn replace(&mut self, next: &mut Self) {
        // An absent replacement still needs one refresh to withdraw old text.
        // Preserve pending withdrawals even across two rapid activations.
        std::mem::swap(&mut self.list, &mut next.list);
        std::mem::swap(&mut self.sidebar, &mut next.sidebar);
        if self.list.is_some() || self.list_due.is_some() {
            self.list_due = Some(Instant::now());
        }
        if self.sidebar.is_some() || self.sidebar_due.is_some() {
            self.sidebar_due = Some(Instant::now());
        }
    }
}

impl Commands {
    pub(crate) fn bind_captions(&self, huds: &Huds) {
        if let Some((_, state)) = &self.runtime {
            lock(state).captions.target = Some(huds.clone());
        }
    }
}

impl State {
    fn caption_values(
        &self,
        mut viewer: MenuViewer,
        at: Timestamp,
        player: PlayerId,
    ) -> (String, Values) {
        let locale = viewer.locale.take().unwrap_or_else(|| "en".into());
        (locale, bindings(viewer, at, player, self))
    }

    pub(super) fn refresh_captions(&mut self, menus: &Menus) {
        let now = Instant::now();
        let Some(huds) = self.captions.target.clone() else {
            return;
        };
        // A newly connected player has no prior frame. Coalesce arrivals in
        // this tick and let the HUD diffs suppress unchanged rows for others.
        let arrivals = huds.arrivals();
        let joined = arrivals != self.captions.arrivals;
        self.captions.arrivals = arrivals;
        let due = |deadline| joined || now >= deadline;
        let later = |ticks: u16| now + Duration::from_millis(u64::from(ticks) * 50);
        // One lazy count across both surfaces, even on an arrival tick.
        let viewer = menus.viewer_batch();
        if self.captions.list_due.is_some_and(due) {
            let at = Timestamp::now();
            let template = self.captions.list.as_ref();
            let result = huds.update_player_lists(|player| {
                let template = template?;
                let (locale, values) = self.caption_values(viewer(player).ok()?, at, player);
                let lines = template.captions(&locale, &values).ok()?;
                Some(lines.map(|text| text.component))
            });
            if let Err(error) = result {
                tracing::warn!(%error, "Player list update failed");
            }
            self.captions.list_due = template.map(|t| later(t.refresh_ticks()));
        }
        if self.captions.sidebar_due.is_some_and(due) {
            let at = Timestamp::now();
            let template = self.captions.sidebar.as_ref();
            let result = huds.update_sidebars(|player| {
                let template = template?;
                let (locale, values) = self.caption_values(viewer(player).ok()?, at, player);
                let board = template.render(&locale, &values).ok()??;
                Some((
                    board.title.component,
                    board.lines.into_iter().map(|line| line.component).collect(),
                ))
            });
            if let Err(error) = result {
                tracing::warn!(%error, "Sidebar update failed");
            }
            self.captions.sidebar_due = template.map(|t| later(t.refresh_ticks()));
        }
    }
}
