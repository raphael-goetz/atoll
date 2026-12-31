//! Placed `atoll.npc` and `atoll.hologram` entries of the pinned release: who
//! sees which text, dialogues, and the way from a click to its action.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Arc, Mutex, PoisonError},
};

use anyhow::{Context, Result, anyhow, bail};
use atoll_content::{
    ContentId, SoundPlacement,
    rich_text::{Kind, Value, Values},
};
use atoll_control::{DIRECT_CLICK, NAMED_CLICK};
use atoll_kraken::{
    builtin::{
        BindingCatalog, Caption, DESTINATION_ONLINE, Hologram, Npc, Placement, Problem, Scope,
    },
    client::View,
};
use atoll_node::ArenaMap;
use atoll_pumpkin::{
    Body, Dialogue, DialogueToken, EMIT_PERMISSION, FigureContent, FigureError, FigureEvent,
    FigureId, FigureSpec, Figures, Menus, RunningEngine, furniture::FurnitureUse,
};
use atoll_types::{PlayerId, ReleaseId, TemplateId, Timestamp};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::{Signal, Source, State, affected, bindings, same};
use crate::network::Purpose;

/// Blocks per pixel of a text display.
const PIXEL: f32 = 0.025;
/// Pixels per line of text.
const LINE: f32 = 10.;
/// Bounds for the width of a clickable box, which is as deep as it is wide.
const WIDTH: (f32, f32) = (0.5, 2.5);

/// Where this server stands, for entries that name a place, and the uses of the
/// furniture that stands there.
#[derive(Default)]
pub(crate) struct Site<'a> {
    pub(crate) template: Option<TemplateId>,
    pub(crate) map: Option<&'a ArenaMap>,
    pub(crate) furniture: Option<mpsc::Receiver<FurnitureUse>>,
}

enum Role {
    Npc(Npc),
    Hologram(Hologram),
}

struct Member {
    role: Role,
    caption: Caption,
    /// What the engine actually shows, including a hologram's hitbox.
    places: Vec<FigureSpec>,
}

impl Member {
    /// A text without an action of its own can be clicked while an entry of a
    /// part names it. A character always can.
    fn boxed(&self, named: bool) -> Vec<FigureSpec> {
        let mut places = self.places.clone();
        if let Role::Hologram(hologram) = &self.role
            && hologram.on_click.is_none()
            && named
        {
            for spec in &mut places {
                if let Body::Text { clickable, .. } = &mut spec.body {
                    *clickable = Some(extent(&self.caption, hologram.line_width));
                }
            }
        }
        places
    }

    fn compile(role: Role, catalog: &BindingCatalog) -> Result<Self> {
        let types = catalog.types(Scope::Viewer);
        let caption = match &role {
            Role::Npc(npc) => npc.caption(types),
            Role::Hologram(hologram) => hologram.caption(types),
        }
        .map_err(problem)?;
        let places = role
            .placements()
            .iter()
            .map(|placement| role.spec(&caption, placement))
            .collect();
        Ok(Self {
            role,
            caption,
            places,
        })
    }
}

/// What a player reads on a figure, and what it was rendered with.
struct Reading {
    locale: String,
    values: Values,
}

/// An open dialogue screen.
struct Talk {
    token: DialogueToken,
    /// The place the player talks at. The same NPC can stand elsewhere too.
    figure: FigureId,
    npc: ContentId,
    node: usize,
}

/// The figures of each entry, shared with the games that show and hide them.
type Placed = Arc<Mutex<BTreeMap<ContentId, Vec<FigureId>>>>;

/// Every NPC and hologram of the release that has a place this server can have.
#[derive(Default)]
pub(super) struct Cast {
    figures: Option<Figures>,
    template: Option<TemplateId>,
    members: BTreeMap<ContentId, Member>,
    /// Entries of parts that hear a click on these.
    named: BTreeSet<ContentId>,
    shown: BTreeMap<FigureId, ContentId>,
    placed: Placed,
    readings: BTreeMap<(PlayerId, FigureId), Reading>,
    talks: HashMap<PlayerId, Talk>,
}

fn problem(problem: Problem) -> anyhow::Error {
    anyhow!("{}: {}", problem.path, problem.message)
}

fn roles<'a>(
    npcs: impl IntoIterator<Item = (ContentId, &'a Npc)>,
    holograms: impl IntoIterator<Item = (ContentId, &'a Hologram)>,
) -> BTreeMap<ContentId, Role> {
    let npcs = npcs
        .into_iter()
        .filter(|(_, npc)| !npc.placements.is_empty())
        .map(|(id, npc)| (id, Role::Npc(npc.clone())));
    let holograms = holograms
        .into_iter()
        .filter(|(_, hologram)| !hologram.placements.is_empty())
        .map(|(id, hologram)| (id, Role::Hologram(hologram.clone())));
    npcs.chain(holograms).collect()
}

/// Read the placed entries of the release and show them. Without any the
/// server pays nothing.
pub(super) fn install(
    engine: &RunningEngine,
    view: &View,
    release: ReleaseId,
    staged: Option<std::sync::Arc<[u8]>>,
    site: Site<'_>,
) -> Result<(Cast, Option<mpsc::UnboundedReceiver<FigureEvent>>)> {
    let roles = roles(view.iter::<Npc>(), view.iter::<Hologram>());
    if roles.is_empty() {
        return Ok((Cast::default(), None));
    }
    let content = FigureContent {
        template: site.template,
        release: Some(release),
    };
    let (figures, events) = engine
        .install_figures(content)
        .context("installing NPCs and holograms")?;
    if roles
        .values()
        .any(|role| matches!(role, Role::Npc(npc) if npc.skin.is_some()))
    {
        // Live replacements keep the same placements, including the texture
        // hashes. Resolve against the verified source used by the item registry.
        let view = view.clone();
        figures.skin_source(move || {
            let Some(registry) = view
                .artifact(super::REGISTRY_ARTIFACT)
                .or(staged.as_deref())
            else {
                return BTreeMap::new();
            };
            let mut images =
                atoll_pack::compiler::release_npc_skins(registry).unwrap_or_else(|error| {
                    warn!(%error, "Cannot read NPC skins");
                    BTreeMap::new()
                });
            // The release can also contain a library of unplaced NPCs.
            view.iter::<Npc>()
                .filter(|(_, npc)| !npc.placements.is_empty())
                .filter_map(|(_, npc)| npc.skin.as_ref().map(atoll_content::Npc::texture))
                .filter_map(|name| images.remove(&name).map(|png| (name, png)))
                .collect()
        });
    }
    Ok((Cast::new(figures, roles, site), Some(events)))
}

impl Cast {
    /// Compile all captions and geometry away from the tick. A bad edit
    /// rejects this snapshot without disturbing any placed figure.
    pub(super) fn prepare<'a>(
        npcs: impl IntoIterator<Item = (ContentId, &'a Npc)>,
        holograms: impl IntoIterator<Item = (ContentId, &'a Hologram)>,
    ) -> Result<Self> {
        let catalog = BindingCatalog::default();
        let mut next = Self::default();
        for (id, role) in roles(npcs, holograms) {
            let member = Member::compile(role, &catalog)
                .with_context(|| format!("invalid text for figure {id}"))?;
            next.members.insert(id, member);
        }
        Ok(next)
    }

    pub(super) fn same_places(&self, next: &Self) -> bool {
        self.members.len() == next.members.len()
            && self.members.iter().all(|(id, member)| {
                next.members
                    .get(id)
                    .is_some_and(|new| member.places == new.places)
            })
    }

    /// Keep the paired entities and every conversation with an unchanged NPC.
    /// A fresh caption request follows the close of each other conversation,
    /// in the engine's usual event order.
    pub(super) fn replace(&mut self, next: &mut Self, release: ReleaseId) {
        let (kept, ended) = std::mem::take(&mut self.talks)
            .into_iter()
            .partition(|(_, talk)| same(self.npc(talk.npc), next.npc(talk.npc)));
        self.talks = kept;
        next.talks = ended;
        std::mem::swap(&mut self.members, &mut next.members);
        std::mem::swap(&mut self.readings, &mut next.readings);
        if let Some(figures) = &self.figures {
            figures.repin(release, |player| self.talks.contains_key(&player));
        }
        // New words can need a box of another size.
        self.fit(self.named.iter().copied().collect());
    }

    /// Place the entries. One that cannot be shown is left out and logged: a
    /// release must not keep a server from starting.
    fn new(figures: Figures, roles: BTreeMap<ContentId, Role>, site: Site<'_>) -> Self {
        let catalog = BindingCatalog::default();
        let mut cast = Self {
            figures: Some(figures),
            template: site.template,
            ..Self::default()
        };
        let (mut maps, mut templates) = (false, false);
        for (id, role) in roles {
            let member = match Member::compile(role, &catalog) {
                Ok(member) => member,
                Err(error) => {
                    warn!(entry = %id, error = format!("{error:#}"), "NPC or hologram without a readable text left out");
                    continue;
                }
            };
            for spec in &member.places {
                match &spec.place {
                    SoundPlacement::Map { .. } => maps = true,
                    SoundPlacement::Template { .. } => templates = true,
                }
            }
            cast.place(id, member.places.clone());
            cast.members.insert(id, member);
        }
        if templates && site.template.is_none() {
            warn!(
                "Server template unknown. NPCs and holograms placed on a server template do not appear"
            );
        }
        if let Some(map) = site.map
            && maps
            && map.id.is_none()
        {
            warn!(
                revision = %map.revision,
                "Permanent ID of the assigned map unknown. NPCs and holograms placed on a map ID do not appear"
            );
        }
        cast
    }

    /// Show one entry at its places, in the place of what was there before.
    fn place(&mut self, id: ContentId, places: Vec<FigureSpec>) {
        let Some(figures) = &self.figures else { return };
        let mut placed = self.placed.lock().unwrap_or_else(PoisonError::into_inner);
        for figure in placed.remove(&id).unwrap_or_default() {
            figures.remove(figure);
            self.shown.remove(&figure);
            self.readings.retain(|(_, shown), _| *shown != figure);
        }
        let mut refused = None;
        for spec in places {
            if let SoundPlacement::Template { template } = &spec.place
                && self.template != Some(*template)
            {
                // This server never becomes another template.
                continue;
            }
            match figures.show(spec) {
                Ok(figure) => {
                    self.shown.insert(figure, id);
                    placed.entry(id).or_default().push(figure);
                }
                Err(error) => {
                    refused.get_or_insert((0_usize, error)).0 += 1;
                }
            }
        }
        if let Some((places, error)) = refused {
            warn!(entry = %id, places, %error, "NPC or hologram not shown at some of its places");
        }
    }

    /// Follow what the entries of parts name now. A floating text without an
    /// action of its own gets a box to click, or loses it again.
    fn name(&mut self, named: &BTreeSet<ContentId>) {
        if self.named == *named {
            return;
        }
        let before = std::mem::replace(&mut self.named, named.clone());
        self.fit(before.symmetric_difference(named).copied().collect());
    }

    /// Show these texts again, with a box in the size of their words or
    /// without one.
    fn fit(&mut self, texts: Vec<ContentId>) {
        for id in texts {
            if let Some(member) = self.members.get(&id)
                && matches!(&member.role, Role::Hologram(text) if text.on_click.is_none())
            {
                let places = member.boxed(self.named.contains(&id));
                self.place(id, places);
            }
        }
    }

    /// Lets a game show and hide figures by content ID in its match's world.
    pub(super) fn switch(&self) -> Option<crate::games::FigureSwitch> {
        let figures = self.figures.clone()?;
        let entries = self.placed.clone();
        Some(Box::new(move |world, entry, shown| {
            let entries = entries.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = entry.parse().ok().and_then(|id| entries.get(&id));
            entry.is_some_and(|placed| {
                placed.iter().for_each(|figure| {
                    figures.switch(*figure, world, shown);
                });
                true
            })
        }))
    }

    fn npc(&self, id: ContentId) -> Option<&Npc> {
        match &self.members.get(&id)?.role {
            Role::Npc(npc) => Some(npc),
            Role::Hologram(_) => None,
        }
    }

    fn figures(&self) -> Result<&Figures> {
        self.figures.as_ref().context("no figures on this server")
    }
}

impl Role {
    // Viewer bindings are shared during a refresh, but every sign can
    // follow a different route in the very same network settings revision.
    fn bind_destination(&self, values: &mut Values, state: &State, now: Timestamp) {
        let Self::Hologram(board) = self else { return };
        let Some(destination) = &board.destination else {
            return;
        };
        let count = state
            .content
            .settings
            .get(&destination.network)
            .and_then(|settings| settings.routes.get(&destination.route))
            .and_then(|group| state.network.current(now)?.destination_online.get(group));
        values.insert(
            DESTINATION_ONLINE.into(),
            count.map_or(Value::Unknown(Kind::Int), |n| Value::Int(i64::from(*n))),
        );
    }

    fn placements(&self) -> &[Placement] {
        match self {
            Self::Npc(npc) => &npc.placements,
            Self::Hologram(hologram) => &hologram.placements,
        }
    }

    fn spec(&self, caption: &Caption, placement: &Placement) -> FigureSpec {
        let (body, view_range, hidden) = match self {
            Self::Npc(npc) => (
                Body::Character {
                    skin: npc.skin.as_ref().map(atoll_content::Npc::texture),
                    slim: npc.slim,
                    follow_viewer: npc.follow_viewer,
                },
                npc.view_range,
                npc.hidden,
            ),
            Self::Hologram(hologram) => (
                Body::Text {
                    line_width: hologram.line_width,
                    follow_viewer: hologram.follow_viewer,
                    clickable: hologram
                        .on_click
                        .is_some()
                        .then(|| extent(caption, hologram.line_width)),
                },
                hologram.view_range,
                hologram.hidden,
            ),
        };
        FigureSpec {
            body,
            place: placement.place.clone(),
            world: placement.world.clone(),
            position: placement.position,
            yaw: placement.yaw,
            view_range: view_range.into(),
            hidden,
        }
    }
}

/// Width and height of the box in front of a text, in blocks.
fn extent(caption: &Caption, line_width: u16) -> (f32, f32) {
    let (width, lines) = caption.extent(line_width);
    let width = (width as f32 * PIXEL).clamp(WIDTH.0, WIDTH.1);
    (width, lines as f32 * LINE * PIXEL)
}

/// A player can leave or walk away between an event and its answer.
fn gone(result: Result<(), FigureError>) -> Result<()> {
    match result {
        Err(FigureError::NotShown) => Ok(()),
        other => Ok(other?),
    }
}

impl State {
    /// Handle one event of an NPC or hologram. A click runs the same way as a
    /// click on a menu slot, with the same checks.
    pub(super) fn figure(&mut self, menus: &Menus, event: FigureEvent) -> Result<Option<Signal>> {
        match event {
            FigureEvent::Paired(player, figure) => {
                let locale = menus.viewer(player).ok().and_then(|viewer| viewer.locale);
                self.read_out(menus, player, figure, locale)?;
            }
            FigureEvent::Unpaired(player, figure) => {
                self.cast.readings.remove(&(player, figure));
                if (self.cast.talks.get(&player)).is_some_and(|talk| talk.figure == figure) {
                    self.cast.talks.remove(&player);
                }
            }
            FigureEvent::Clicked(player, figure, release, arrival) => {
                if release != self.release
                    || menus.arrival(player) != arrival
                    || !menus.admit(player)
                {
                    return Ok(None);
                }
                let id = *self
                    .cast
                    .shown
                    .get(&figure)
                    .context("figure not in the active release")?;
                if self.cast.named.contains(&id) && menus.allows(player, EMIT_PERMISSION) {
                    // In addition to what the figure does itself. A part that
                    // misses a click must not take that away.
                    let place = (id, 0, NAMED_CLICK);
                    let told =
                        self.network
                            .click(player, arrival, self.release, place, Purpose::Named);
                    if let Err(error) = told {
                        debug!(%error, "The parts did not hear a click on a figure");
                    }
                }
                let member = self.cast.members.get(&id).context("no such figure")?;
                let action = match &member.role {
                    Role::Npc(npc) => npc.on_click.clone(),
                    Role::Hologram(hologram) => hologram.on_click.clone(),
                };
                if let Some(action) = action {
                    let source = Source {
                        arrival,
                        entry: id,
                        page: 0,
                        slot: DIRECT_CLICK,
                        window: false,
                    };
                    return self.act(menus, player, action, source);
                }
                if matches!(member.role, Role::Npc(_)) {
                    self.talk(menus, player, figure, id, 0)?;
                }
            }
            FigureEvent::Answered(player, figure, token, choice, arrival) => {
                if menus.arrival(player) != arrival || !menus.admit(player) {
                    return Ok(None);
                }
                if self
                    .cast
                    .talks
                    .get(&player)
                    .is_none_or(|talk| talk.token != token)
                {
                    // This answer may have been queued just before a switch.
                    return Ok(None);
                }
                let talk = self
                    .cast
                    .talks
                    .remove(&player)
                    .context("no such dialogue open")?;
                let Some(Role::Npc(npc)) = self.cast.members.get(&talk.npc).map(|m| &m.role) else {
                    bail!("NPC not in the active release");
                };
                if let Some(next) = npc.next(talk.node, choice) {
                    self.talk(menus, player, figure, talk.npc, next)?;
                    return Ok(None);
                }
                let action = npc
                    .dialogue
                    .get(talk.node)
                    .and_then(|node| node.choices.get(choice))
                    .and_then(|choice| choice.action.clone())
                    .context("reply not bound at this revision")?;
                let source = Source {
                    arrival,
                    entry: talk.npc,
                    page: u8::try_from(talk.node)?,
                    slot: u8::try_from(choice)?,
                    window: false,
                };
                return self.act(menus, player, action, source);
            }
        }
        Ok(None)
    }

    /// Open one node of an NPC's dialogue in the player's language.
    fn talk(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        figure: FigureId,
        id: ContentId,
        node: usize,
    ) -> Result<()> {
        let viewer = menus.viewer(player)?;
        let locale = viewer.locale.clone().unwrap_or_else(|| "en".into());
        let values = bindings(viewer, Timestamp::now(), player, self);
        let Some(Role::Npc(npc)) = self.cast.members.get(&id).map(|member| &member.role) else {
            bail!("NPC not in the active release");
        };
        let page = npc.render_node(node, &locale, &values).map_err(problem)?;
        let dialogue = Dialogue {
            title: page.title,
            text: page.text,
            choices: page.choices,
        };
        let token = match self
            .cast
            .figures()?
            .open_dialogue(player, figure, &dialogue)
        {
            Err(FigureError::NotShown) => {
                debug!("NPC left before its dialogue opened");
                return Ok(());
            }
            result => result?,
        };
        let talk = Talk {
            token,
            figure,
            npc: id,
            node,
        };
        self.cast.talks.insert(player, talk);
        Ok(())
    }

    /// Render the text of a figure for one player.
    fn read_out(
        &mut self,
        menus: &Menus,
        player: PlayerId,
        figure: FigureId,
        locale: Option<String>,
    ) -> Result<()> {
        let Ok(viewer) = menus.viewer(player) else {
            return Ok(());
        };
        let locale = locale.unwrap_or_else(|| "en".into());
        let now = Timestamp::now();
        let mut values = bindings(viewer, now, player, self);
        let member = self
            .cast
            .shown
            .get(&figure)
            .and_then(|id| self.cast.members.get(id))
            .context("figure not in the active release")?;
        member.role.bind_destination(&mut values, self, now);
        let text = member.caption.render(&locale, &values).map_err(problem);
        // Also after an error, so one bad value is reported once.
        self.cast
            .readings
            .insert((player, figure), Reading { locale, values });
        gone(self.cast.figures()?.set_text(player, figure, &text?))
    }

    /// Update every text whose values or language changed.
    pub(super) fn refresh_cast(&mut self, menus: &Menus) {
        let mut current: HashMap<PlayerId, (String, Values)> = HashMap::new();
        let mut due = Vec::new();
        let now = Timestamp::now();
        // Without fresh values the last ones stay, like the commands.
        if let Some(live) = self.network.current(now) {
            self.cast.name(&live.figures);
        }
        for (key, reading) in &self.cast.readings {
            let (player, figure) = *key;
            if let std::collections::hash_map::Entry::Vacant(entry) = current.entry(player) {
                let Ok(viewer) = menus.viewer(player) else {
                    continue;
                };
                let locale = viewer.locale.clone().unwrap_or_else(|| "en".into());
                entry.insert((locale, bindings(viewer, now, player, self)));
            }
            let member = self
                .cast
                .shown
                .get(&figure)
                .and_then(|id| self.cast.members.get(id));
            let (Some((locale, values)), Some(member)) = (current.get_mut(&player), member) else {
                continue;
            };
            member.role.bind_destination(values, self, now);
            if *locale != reading.locale
                || affected(Some(member.caption.uses()), &reading.values, values)
            {
                due.push((player, figure, locale.clone()));
            }
        }
        for (player, figure, locale) in due {
            if let Err(error) = self.read_out(menus, player, figure, Some(locale)) {
                warn!(error = format!("{error:#}"), "figure text not refreshed");
            }
        }
    }
}

#[cfg(test)]
impl Cast {
    /// Show these entries as the release would.
    pub(super) fn of(
        engine: &RunningEngine,
        template: TemplateId,
        npcs: BTreeMap<ContentId, Npc>,
        holograms: BTreeMap<ContentId, Hologram>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<FigureEvent>)> {
        Self::pinned(engine, template, None, npcs, holograms)
    }

    pub(super) fn pinned(
        engine: &RunningEngine,
        template: TemplateId,
        release: Option<ReleaseId>,
        npcs: BTreeMap<ContentId, Npc>,
        holograms: BTreeMap<ContentId, Hologram>,
    ) -> Result<(Self, mpsc::UnboundedReceiver<FigureEvent>)> {
        let content = FigureContent {
            template: Some(template),
            release,
        };
        let (figures, events) = engine.install_figures(content)?;
        let npcs = npcs.into_iter().map(|(id, npc)| (id, Role::Npc(npc)));
        let holograms = holograms
            .into_iter()
            .map(|(id, hologram)| (id, Role::Hologram(hologram)));
        let site = Site {
            template: Some(template),
            ..Site::default()
        };
        let cast = Self::new(figures, npcs.chain(holograms).collect(), site);
        Ok((cast, events))
    }

    /// Withdraw every place of one entry.
    pub(super) fn withdraw(&self, id: ContentId) {
        for (figure, _) in self.shown.iter().filter(|(_, entry)| **entry == id) {
            if let Some(figures) = &self.figures {
                figures.remove(*figure);
            }
        }
    }

    /// How many places of one entry this server took.
    pub(super) fn places(&self, id: ContentId) -> usize {
        self.shown.values().filter(|entry| **entry == id).count()
    }

    pub(super) fn stats(&self) -> atoll_pumpkin::FigureStats {
        self.figures
            .as_ref()
            .map(Figures::stats)
            .unwrap_or_default()
    }
}
