//! Builders in the game: `/build`, the wand and the way in and out.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use atoll_ops::{
    Principal,
    build::{ProjectRef, RunState},
};
use atoll_pumpkin::{WandClick, items::ItemError};
use atoll_types::{ApiError, ErrorCode, OperationId};
use atoll_world::{MapRecord, MapStore};
use serde_json::{Value, json};
use tokio::{task::spawn_blocking, time::sleep};
use uuid::Uuid;

use super::{
    BuildNetwork, GameEvent, Key, api_error, crowded, locked,
    runs::{self, Wanted},
};
use crate::{
    Edit, Error, Project, Visit,
    apply::Progress,
    edit::{EditError, Mask, Operation, Prepared, Revision, Selection},
    tools::{self, CONFIRM_ABOVE, Command, Direction, HELP, Marks, NO_AREA, REACH, grouped},
};

/// Time between the arrival and the entry in the world's player list.
const ARRIVAL: Duration = Duration::from_secs(10);
/// Lines of `/build history`.
const LISTED: usize = 10;

const BY_HAND: &str = "The wand works only for builders who may build by hand here, and a region of this project is closed to you. Set the corners with /build corner 1 and /build corner 2";
const NO_ITEMS: &str = "Items work only for builders who may build by hand here, and a region of this project is closed to you";
const OUTSIDE: &str = "Open a project first: /build open <project>";
const STOPPING: &str = "This network is stopping. Your project is saved first";
const BUSY: &str = "Your last command is still running. /build cancel stops an edit";

/// A player in a build world, or on the way there.
pub(super) struct Guest {
    pub(super) key: Key,
    name: String,
    visit: Option<Arc<Visit>>,
    since: Instant,
    marks: Marks,
    /// An edit that needs `/build confirm`.
    pending: Option<Asked>,
    work: Option<Work>,
    /// Whether they know that the project closes.
    pub(super) told: bool,
    /// Whether they are on the way back to a lobby.
    moving: bool,
}

impl Guest {
    /// Whether they are there to build, or on the way, which a visitor is only
    /// while a builder is inside.
    pub(super) fn builds(&self) -> bool {
        self.visit
            .as_ref()
            .is_none_or(|visit| visit.begin_edit().is_ok())
    }
}

/// An edit that waits for its start, and what the audit log says about it.
struct Asked {
    run: OperationId,
    details: Value,
}

/// The one command of a builder that takes time.
struct Work {
    progress: Arc<Progress>,
    run: Option<OperationId>,
}

/// What a finished command leaves behind.
#[derive(Default)]
struct Left {
    text: String,
    clipboard: Option<Arc<crate::edit::Clipboard>>,
    pending: Option<Asked>,
}

impl Left {
    fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

/// A failure as an answer to a builder.
fn failed(error: Error) -> String {
    match error {
        Error::Forbidden => "You may look around here, but not build".into(),
        Error::Edit(EditError::Forbidden) => {
            "A region in this area is closed to you. Nothing was changed".into()
        }
        Error::Busy => "You are still leaving this project. Try again in a moment".into(),
        error => api_error(error).message,
    }
}

fn refused(error: &ApiError) -> String {
    tracing::debug!(code = %error.code, "a player without an account asked for a build command");
    "Link your staff account first: create a code with build.link while signed in, and type its command here. A link from before builds existed needs a new code and confirmation too".into()
}

impl BuildNetwork {
    /// Answer `/build`, given without that word, from an authenticated player.
    /// Returns at once. Work goes on in a task and reports through
    /// [`super::Players::tell`].
    pub async fn command(&self, player: Uuid, text: &str) -> String {
        let command = match Command::parse(text) {
            Ok(Command::Help) => return HELP.into(),
            Ok(command) => command,
            Err(error) => return error,
        };
        if self.is_stopping() {
            return STOPPING.into();
        }
        let result = match command {
            Command::List => self.list(player).await,
            Command::Open { project, branch } => self.open(player, project, branch).await,
            Command::Leave => self.leave(player),
            command => self.build(player, command),
        };
        result.unwrap_or_else(|error| error)
    }

    async fn builder(&self, player: Uuid) -> Result<Principal, String> {
        let players = self.players.clone();
        spawn_blocking(move || players.builder(player))
            .await
            .map_err(|_| "Try again in a moment".to_owned())?
            .map_err(|error| refused(&error))
    }

    async fn maps(&self, builder: &Principal) -> Result<Vec<MapRecord>, String> {
        if !builder.allows("maps.read") {
            return Err("Your account may not open build projects".into());
        }
        let (maps, builder) = (MapStore::new(self.store.clone()), builder.clone());
        spawn_blocking(move || maps.list_visible(&builder.scope, &builder.id, false))
            .await
            .map_err(Error::from)
            .and_then(|maps| Ok(maps?))
            .map_err(failed)
    }

    async fn list(&self, player: Uuid) -> Result<String, String> {
        let builder = self.builder(player).await?;
        let maps = self.maps(&builder).await?;
        if maps.is_empty() {
            return Ok("There is no project yet. Create a map in Studio".into());
        }
        let mut lines = vec!["Projects:".to_owned()];
        for map in maps.iter().take(20) {
            let branches: Vec<_> = map.branches.keys().map(String::as_str).collect();
            lines.push(format!("{} ({})", map.name, branches.join(", ")));
        }
        if maps.len() > 20 {
            lines.push(format!("and {} more, see Studio", maps.len() - 20));
        }
        Ok(lines.join("\n"))
    }

    async fn open(&self, player: Uuid, project: String, branch: String) -> Result<String, String> {
        let builder = self.builder(player).await?;
        let mut found = self.maps(&builder).await?;
        found.retain(|map| map.name == project || map.id.to_string() == project);
        let map = match found.as_slice() {
            [map] => map,
            [] => {
                return Err(format!(
                    "There is no project \"{project}\". Try /build list"
                ));
            }
            _ => {
                return Err(format!(
                    "Several projects are called \"{project}\". Use the ID from Studio"
                ));
            }
        };
        if !map.branches.contains_key(&branch) {
            return Err(format!("\"{}\" has no branch \"{branch}\"", map.name));
        }
        let key = Key {
            scope: builder.scope.clone(),
            project: ProjectRef {
                map: map.id,
                branch,
            },
        };
        let name = map.name.clone();
        let before = {
            let mut guests = locked(&self.guests);
            if let Some(guest) = guests.get(&player) {
                let Some(visit) = &guest.visit else {
                    return Err("You are already on the way".into());
                };
                if guest.work.is_some() {
                    return Err(BUSY.into());
                }
                if guest.key == key && visit.is_online() {
                    return Err("You are already in this project".into());
                }
            }
            guests.insert(
                player,
                Guest {
                    key: key.clone(),
                    name: name.clone(),
                    visit: None,
                    since: Instant::now(),
                    marks: Marks::default(),
                    pending: None,
                    work: None,
                    told: false,
                    moving: false,
                },
            )
        };
        let host = self.own.upgrade().ok_or(OUTSIDE)?;
        let opening = format!("Opening {name}. This can take a moment");
        let project = key.project.clone();
        tokio::spawn(async move {
            // The old world lets go of the player only when they have left it,
            // so a visit to the same project starts after this one has ended.
            let before = before.filter(|guest| guest.key != key);
            match host.enter_world(player, builder.clone(), &key).await {
                Ok((text, builds)) => {
                    drop(before);
                    let role = if builds { "builder" } else { "visitor" };
                    host.record(
                        &builder,
                        GameEvent {
                            operation: "build.open",
                            project,
                            details: json!({ "role": role }),
                            error: None,
                        },
                    )
                    .await;
                    host.players.tell(player, text);
                }
                Err(text) => {
                    let mut guests = locked(&host.guests);
                    match before {
                        Some(guest) => guests.insert(player, guest),
                        None => guests.remove(&player),
                    };
                    drop(guests);
                    host.players.tell(player, text);
                }
            }
        });
        Ok(opening)
    }

    async fn enter_world(
        &self,
        player: Uuid,
        builder: Principal,
        key: &Key,
    ) -> Result<(String, bool), String> {
        let project = {
            let (host, builder, project) = (
                self.own.upgrade().ok_or(OUTSIDE)?,
                builder.clone(),
                key.project.clone(),
            );
            let (project, builds) = spawn_blocking(move || {
                Ok((
                    host.project(&builder, &project)?,
                    host.builds(&builder, &project)?,
                ))
            })
            .await
            .map_err(Error::from)
            .and_then(|found| found)
            .map_err(failed)?;
            // Only builders open a world, because it claims the branch.
            if !builds && !project.is_open().await {
                return Err(
                    "Nobody builds in this project at the moment. Visitors can enter while a builder is inside"
                        .into(),
                );
            }
            project
        };
        let mut tries = 0;
        let visit = loop {
            match project.visit(builder.clone(), player).await {
                // The engine still says goodbye to an earlier connection.
                Err(Error::Busy) if tries < 20 => {
                    tries += 1;
                    sleep(Duration::from_millis(250)).await;
                }
                result => break result.map_err(failed)?,
            }
        };
        let server = self.opened(key, visit.address()).ok_or(OUTSIDE)?;
        if !self.players.send(player, server).await {
            return Err("The project is open, but you could not be moved there. Try again".into());
        }
        let may_build = visit.begin_edit().is_ok();
        let notice = visit.notice().map(|text| format!("\n{text}"));
        let mut guests = locked(&self.guests);
        let guest = guests.get_mut(&player).ok_or(OUTSIDE)?;
        guest.visit = Some(Arc::new(visit));
        self.in_use(key);
        guest.since = Instant::now();
        let name = &guest.name;
        Ok((
            if may_build {
                format!(
                    "You are in {name}. /build wand selects an area, /build help lists the rest{}",
                    notice.unwrap_or_default()
                )
            } else {
                format!("You are in {name} as a visitor")
            },
            may_build,
        ))
    }

    fn leave(&self, player: Uuid) -> Result<String, String> {
        let host = self.own.upgrade().ok_or(OUTSIDE)?;
        match locked(&self.guests).get(&player) {
            None => return Err("You are in no project".into()),
            Some(guest) if guest.visit.is_none() => {
                return Err("You are still on the way".into());
            }
            Some(_) => {}
        }
        tokio::spawn(async move {
            if !host.send_home(player).await {
                host.players
                    .tell(player, "No lobby takes you at the moment. Try again".into());
            }
        });
        Ok(
            "Back to the lobby. This project is saved about a minute after the last builder has left"
                .into(),
        )
    }

    /// Move a player to a lobby and end their visit.
    pub(super) async fn send_home(&self, player: Uuid) -> bool {
        let home = self.players.home(player).await;
        if home {
            self.abandon(player);
        } else {
            tracing::warn!("no lobby took a player who leaves a build world");
        }
        home
    }

    /// Send the visitors of a project home on tasks of their own. When all have
    /// left, the project closes with the next poll.
    pub(super) fn empty(&self, key: Key, project: Project, grace: Duration) {
        let Some(host) = self.own.upgrade() else {
            return;
        };
        let (mut leaving, mut untold) = (Vec::new(), Vec::new());
        for (player, guest) in locked(&self.guests).iter_mut() {
            if guest.key == key && guest.visit.is_some() && !guest.moving {
                guest.moving = true;
                leaving.push(*player);
                if !std::mem::replace(&mut guest.told, true) {
                    untold.push(*player);
                }
            }
        }
        for player in untold {
            self.players.tell(
                player,
                "The last builder has left, so this project closes".into(),
            );
        }
        for player in leaving {
            let (host, key, project) = (host.clone(), key.clone(), project.clone());
            tokio::spawn(async move {
                // A builder may have come back meanwhile.
                let home = host.is_unattended(&key) && host.send_home(player).await;
                if !home {
                    if let Some(guest) = locked(&host.guests).get_mut(&player) {
                        guest.moving = false;
                    }
                    return;
                }
                if !host.players_in(&key).is_empty() {
                    return;
                }
                // The grace period is over already.
                let since = Instant::now();
                if let Err(error) = project
                    .evict_idle(since.checked_sub(grace).unwrap_or(since))
                    .await
                {
                    tracing::debug!(%error, "a project without builders is not closed yet");
                }
            });
        }
    }

    /// End every visit, and what the guests still do.
    pub(super) fn dismiss_all(&self) {
        let guests = std::mem::take(&mut *locked(&self.guests));
        for guest in guests.values() {
            if let Some(work) = &guest.work {
                work.progress.cancel();
            }
        }
    }

    /// Everybody who has arrived in a project.
    pub(super) fn players_in(&self, key: &Key) -> Vec<Uuid> {
        locked(&self.guests)
            .iter()
            .filter(|(_, guest)| guest.key == *key && guest.visit.is_some())
            .map(|(player, _)| *player)
            .collect()
    }

    /// Report a visit or an unsuccessful command. A successful edit records
    /// its own result while its journal is still open.
    async fn record(&self, builder: &Principal, event: GameEvent) {
        let (players, builder) = (self.players.clone(), builder.clone());
        let operation = event.operation;
        let result = spawn_blocking(move || players.record(&builder, event)).await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::error!(operation, "a builder's action is missing in the audit log");
        }
    }

    /// End a visit. An edit that already runs goes on to its end.
    fn abandon(&self, player: Uuid) {
        let guest = locked(&self.guests).remove(&player);
        if let Some(asked) = guest.and_then(|guest| guest.pending) {
            self.stop(asked.run);
        }
    }

    /// Let go of players who left by themselves.
    pub(super) fn dismiss(&self) {
        let gone: Vec<_> = locked(&self.guests)
            .iter()
            .filter(|(_, guest)| {
                guest
                    .visit
                    .as_ref()
                    .is_some_and(|visit| !visit.is_online() && guest.since.elapsed() > ARRIVAL)
            })
            .map(|(player, _)| *player)
            .collect();
        for player in gone {
            self.abandon(player);
        }
    }

    /// A click with the wand, on the engine's packet task.
    pub(super) fn clicked(&self, click: WandClick) {
        let text = {
            let mut guests = locked(&self.guests);
            let Some(guest) = guests.get_mut(&click.player) else {
                return;
            };
            guest.marks.corner(click.first, click.block)
        };
        self.players.tell(click.player, text);
    }

    /// The commands inside a project.
    fn build(&self, player: Uuid, command: Command) -> Result<String, String> {
        let host = self.own.upgrade().ok_or(OUTSIDE)?;
        let mut guests = locked(&self.guests);
        let guest = guests.get_mut(&player).ok_or(OUTSIDE)?;
        let visit = guest.visit.clone().ok_or("You are still on the way")?;
        let pose = || {
            visit
                .engine
                .builder_pose(player)
                .ok_or_else(|| "You are not in the world yet".to_owned())
        };
        let facing = |side: Option<Direction>| match side {
            Some(side) => Ok(side),
            None => pose().map(|pose| Direction::of_view(pose.yaw, pose.pitch)),
        };
        // Commands that only touch the selection answer at once.
        match command {
            Command::Corner { first, at } => {
                let at = match at {
                    Some(at) => at,
                    None => pose()?.block,
                };
                return Ok(guest.marks.corner(first, at));
            }
            Command::Area => {
                return Ok(guest
                    .marks
                    .area()
                    .map_or_else(|| NO_AREA.into(), |area| tools::describe(&area)));
            }
            Command::Grow { by, side } => return guest.marks.grow(by, side),
            Command::Shift { by, to } => return guest.marks.shift(by, facing(to)?),
            Command::Cancel => {
                if let Some(work) = &guest.work {
                    work.progress.cancel();
                    if let Some(run) = work.run {
                        self.stop(run);
                    }
                    return Ok("Cancelling. What was written is taken back".into());
                }
                return match guest.pending.take() {
                    Some(asked) => {
                        self.stop(asked.run);
                        Ok("Forgotten. Nothing was changed".into())
                    }
                    None => Err("No edit is running".into()),
                };
            }
            _ => {}
        }
        if guest.work.is_some() {
            return Err(BUSY.into());
        }
        let area = guest.marks.area();
        let selected = || area.ok_or_else(|| NO_AREA.to_owned());
        let edit = visit.begin_edit().map_err(failed)?;
        let builder = visit.access.principal.clone();
        let progress = Arc::<Progress>::default();
        // Everything that depends on the moment is read here, the rest runs
        // in the task.
        let task = match command {
            // The engine takes no clicks from somebody it holds for a visitor.
            Command::Wand if !visit.access.grant.editor() => return Err(BY_HAND.into()),
            Command::Wand => Task::Wand,
            Command::Save => Task::Save(guest.key.clone()),
            Command::Item(_) if !visit.access.grant.editor() => return Err(NO_ITEMS.into()),
            Command::Item(key) => Task::Item(key),
            Command::History => Task::History,
            Command::Undo(number) => Task::Reverse { number, undo: true },
            Command::Redo(number) => Task::Reverse {
                number,
                undo: false,
            },
            Command::Confirm => {
                Task::Run(guest.pending.take().ok_or("There is nothing to confirm")?)
            }
            Command::Edit { operation, mask } => Task::Edit(Wanted {
                selection: selected()?,
                mask,
                operation,
                seed: seed(),
            }),
            Command::Shape {
                radius,
                height,
                pattern,
                mask,
            } => {
                let at = visit
                    .engine
                    .builder_target(player, REACH)
                    .ok_or("Look at a block that is not too far away")?;
                let (selection, near) =
                    tools::shape(at, radius, height).ok_or("The world ends there")?;
                Task::Edit(Wanted {
                    selection,
                    mask: Mask::All(vec![near, mask]),
                    operation: Operation::Fill(pattern),
                    seed: seed(),
                })
            }
            Command::Copy { cut } => Task::Copy {
                area: selected()?,
                origin: pose()?.block,
                cut,
            },
            Command::Load(path) => Task::Load(path),
            Command::Paste { transform, air } => {
                let origin = pose()?.block;
                Task::Edit(Wanted {
                    selection: Selection::new(origin, origin),
                    mask: Mask::Any,
                    operation: Operation::Paste {
                        clipboard: guest
                            .marks
                            .clipboard
                            .clone()
                            .ok_or("Copy an area or load a schematic first")?,
                        origin,
                        transform,
                        air,
                    },
                    seed: 0,
                })
            }
            Command::Help
            | Command::List
            | Command::Open { .. }
            | Command::Leave
            | Command::Corner { .. }
            | Command::Area
            | Command::Grow { .. }
            | Command::Shift { .. }
            | Command::Cancel => return Err("Try /build help".into()),
        };
        // A new edit replaces one that nobody confirmed.
        if let Some(asked) = guest.pending.take() {
            self.stop(asked.run);
        }
        guest.work = Some(Work {
            progress: progress.clone(),
            run: match task {
                Task::Run(ref asked) => Some(asked.run),
                _ => None,
            },
        });
        let project = guest.key.project.clone();
        drop(guests);
        tokio::spawn(async move {
            let caller = Caller {
                player,
                builder,
                project,
            };
            let left = host.work(caller, edit, progress, task).await;
            let left = left.unwrap_or_else(Left::text);
            {
                let mut guests = locked(&host.guests);
                // They may have left, or be in another project by now.
                if let Some(guest) = guests
                    .get_mut(&player)
                    .filter(|guest| guest.visit.as_ref().is_some_and(|v| Arc::ptr_eq(v, &visit)))
                {
                    guest.work = None;
                    guest.pending = left.pending;
                    if left.clipboard.is_some() {
                        guest.marks.clipboard = left.clipboard;
                    }
                } else if let Some(asked) = left.pending {
                    host.stop(asked.run);
                }
            }
            drop(visit);
            host.players.tell(player, left.text);
        });
        Ok(String::new())
    }

    async fn work(
        &self,
        caller: Caller,
        edit: Edit,
        progress: Arc<Progress>,
        task: Task,
    ) -> Result<Left, String> {
        match task {
            Task::Wand => {
                let given = edit.engine.give_wand(caller.player).await;
                Ok(Left::text(match given {
                    Ok(true) => "Left click sets corner 1, right click corner 2",
                    Ok(false) => "Make room in your inventory first",
                    Err(_) => "The wand could not be given. Try again",
                }))
            }
            Task::Item(key) => {
                let id = edit
                    .engine
                    .item_registry()
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|item| item.key.as_str() == key)
                            .map(|item| item.id)
                    })
                    .ok_or("This map has no item with that key. Its dependencies name the content that it can use")?;
                match edit.engine.give_item(caller.player, id, 1).await {
                    Ok(_) => Ok(Left::text(
                        "Use it on a block to place it. Use a piece while sneaking with an empty hand to turn it",
                    )),
                    Err(ItemError::InventoryFull) => {
                        Ok(Left::text("Make room in your inventory first"))
                    }
                    Err(error) => {
                        tracing::warn!(%error, "a builder did not get an item");
                        Ok(Left::text("The item could not be given. Try again"))
                    }
                }
            }
            Task::Save(key) => {
                // The handle would not stop a save, but the world stays open.
                let project = locked(&self.projects)
                    .get(&key)
                    .map(|entry| entry.project.clone())
                    .ok_or(OUTSIDE)?;
                let saved = project.save().await;
                drop(edit);
                Ok(Left::text(match saved {
                    Ok(_) => "Saved. This is the project's newest revision now".to_owned(),
                    Err(error) => {
                        tracing::error!(%error, "a builder's save failed");
                        crowded(&error).unwrap_or_else(|| {
                            "The project could not be saved. It stays open, and the next save has everything".into()
                        })
                    }
                }))
            }
            Task::History => {
                let rows = edit.history().await.map_err(failed)?;
                if rows.is_empty() {
                    return Ok(Left::text("You have no edits in this project"));
                }
                let mut lines = vec!["Your last edits:".to_owned()];
                for entry in rows.into_iter().rev().take(LISTED).map(runs::entry) {
                    lines.push(format!(
                        "{}: {} blocks, {} displays{}",
                        entry.number,
                        grouped(entry.blocks),
                        grouped(entry.displays),
                        if entry.undone { ", undone" } else { "" }
                    ));
                }
                Ok(Left::text(lines.join("\n")))
            }
            Task::Reverse { number, undo } => {
                let number = match number {
                    Some(number) => number,
                    None => {
                        let rows = edit.history().await.map_err(failed)?;
                        let history: Vec<_> = rows.into_iter().map(runs::entry).collect();
                        let [done, undone] = runs::latest(&history);
                        if undo {
                            done.ok_or("There is nothing to undo")?
                        } else {
                            undone.ok_or("There is nothing to redo. /build history lists all")?
                        }
                    }
                };
                let (operation, kind) = if undo {
                    ("build.undo", "undo")
                } else {
                    ("build.redo", "redo")
                };
                let details = json!({ "kind": kind, "edit": number });
                self.audit_on_save(&progress, &caller, operation, &details);
                let result = if undo {
                    edit.undo(number, progress).await
                } else {
                    edit.redo(number, progress).await
                };
                let state = match &result {
                    Ok(outcome) => runs::done(outcome),
                    Err(Error::Cancelled) => RunState::Cancelled,
                    Err(error) => RunState::Failed {
                        reason: error.to_string(),
                    },
                };
                self.audit(&caller, operation, details, &state).await;
                let outcome = result.map_err(failed)?;
                let mut text = format!(
                    "Edit {number} {}: {}",
                    if undo { "undone" } else { "repeated" },
                    tools::changes(outcome.changed)
                );
                if !outcome.conflicts.is_empty() {
                    let left = grouped(outcome.conflicts.len() as u64);
                    text += &format!(". {left} places stay, somebody changed them since");
                }
                Ok(Left::text(text))
            }
            Task::Run(asked) => self.finished(&caller, asked).await,
            Task::Edit(wanted) => self.change(edit, &caller, progress, wanted, None).await,
            Task::Copy { area, origin, cut } => {
                // Another bulk edit between copying and clearing is refused.
                let base = edit.revision().await.map_err(failed)?;
                let copied = edit
                    .copy(area, Mask::Any, origin, progress.clone())
                    .await
                    .map(Arc::new)
                    .map_err(failed)?;
                let mut text = format!("Copied {} blocks", grouped(area.volume()));
                for note in runs::notes(copied.omitted(), &[]) {
                    text += &format!("\n{note}");
                }
                let mut left = if cut {
                    let clear = Wanted {
                        selection: area,
                        mask: Mask::Any,
                        operation: Operation::Cut(copied.clone()),
                        seed: 0,
                    };
                    self.change(edit, &caller, progress, clear, Some(base))
                        .await?
                } else {
                    Left::default()
                };
                left.clipboard = Some(copied);
                if !left.text.is_empty() {
                    text += "\n";
                }
                left.text.insert_str(0, &text);
                Ok(left)
            }
            Task::Load(path) => {
                let builder = caller.builder;
                if !builder.allows("content.read") {
                    return Err("Your account may not read the asset library".into());
                }
                let store = self.store.clone();
                let (_, bytes) = spawn_blocking(move || {
                    atoll_ops::assets::schematic(&store, &builder.scope, &path)
                })
                .await
                .map_err(|_| "Try again in a moment".to_owned())?
                .map_err(|error| error.message)?;
                let clipboard = edit.load_file(Arc::new(bytes)).await.map_err(failed)?;
                let [w, h, l] = clipboard.size();
                let mut text =
                    format!("Loaded: {w} x {h} x {l}. /build paste places it at your feet");
                for note in runs::notes(clipboard.omitted(), &[]) {
                    text += &format!("\n{note}");
                }
                Ok(Left {
                    clipboard: Some(Arc::new(clipboard)),
                    ..Left::text(text)
                })
            }
        }
    }

    /// Check an edit and write it, or ask for a confirmation if it is large.
    async fn change(
        &self,
        edit: Edit,
        caller: &Caller,
        progress: Arc<Progress>,
        wanted: Wanted,
        base: Option<Revision>,
    ) -> Result<Left, String> {
        let kind = wanted.operation.name();
        let prepared = edit
            .checked(wanted, base, progress.clone())
            .await
            .map_err(failed)?;
        let (large, mut text) = summary(&prepared);
        for note in runs::notes(&prepared.preview().omitted, &prepared.preview().left) {
            text += &format!("\n{note}");
        }
        let preview = prepared.preview();
        let details = json!({
            "kind": kind,
            "min": preview.area.min(),
            "max": preview.area.max(),
            "blocks": preview.blocks,
            "displays": preview.displays,
        });
        self.audit_on_save(&progress, caller, "build.edit", &details);
        let run = self
            .wait(&caller.builder, edit, prepared, progress.clone())
            .map_err(|error| error.message)?;
        let asked = Asked { run, details };
        if progress.is_cancelled() {
            self.stop(run);
        }
        if large {
            return Ok(Left {
                pending: Some(asked),
                ..Left::text(format!(
                    "{text}\n/build confirm writes it, /build cancel drops it"
                ))
            });
        }
        // From here on `/build cancel` reaches the run itself.
        for guest in locked(&self.guests).values_mut() {
            if let Some(work) = &mut guest.work
                && Arc::ptr_eq(&work.progress, &progress)
            {
                work.run = Some(run);
            }
        }
        if progress.is_cancelled() {
            self.stop(run);
        }
        self.finished(caller, asked).await
    }

    async fn finished(&self, caller: &Caller, asked: Asked) -> Result<Left, String> {
        let state = self
            .finish(asked.run)
            .await
            .ok_or("This edit waited too long. Give the command again")?;
        self.audit(caller, "build.edit", asked.details, &state)
            .await;
        Ok(Left::text(runs::told(&state)))
    }

    /// Keep this with the run, including while it waits for confirmation.
    /// A disconnected command task must not be able to lose the record.
    fn audit_on_save(
        &self,
        progress: &Progress,
        caller: &Caller,
        operation: &'static str,
        details: &Value,
    ) {
        let players = self.players.clone();
        let builder = caller.builder.clone();
        let project = caller.project.clone();
        let mut details = details.clone();
        progress.audit(move |number, changed, left| {
            details["result"] = json!("done");
            details["number"] = json!(number);
            details["changed"] = json!(changed);
            details["left"] = json!(left);
            let event = GameEvent {
                operation,
                project,
                details,
                error: None,
            };
            players.record(&builder, event).map_err(|error| {
                tracing::error!(operation, code = %error.code, "could not record an in-game edit");
                Error::Audit
            })
        });
    }

    /// Failed and cancelled commands have no success record.
    async fn audit(
        &self,
        caller: &Caller,
        operation: &'static str,
        mut details: Value,
        state: &RunState,
    ) {
        let error = match state {
            RunState::Done { .. } => return,
            RunState::Cancelled => {
                details["result"] = json!("cancelled");
                Some(ErrorCode::Conflict)
            }
            // The reason may be a sentence. The builder has read it.
            _ => {
                details["result"] = json!("failed");
                Some(ErrorCode::Internal)
            }
        };
        let event = GameEvent {
            operation,
            project: caller.project.clone(),
            details,
            error,
        };
        self.record(&caller.builder, event).await;
    }
}

/// Who gave a command, and where.
struct Caller {
    player: Uuid,
    builder: Principal,
    project: ProjectRef,
}

/// What a builder reads before a large edit, and whether it is one.
fn summary(prepared: &Prepared) -> (bool, String) {
    let preview = prepared.preview();
    let volume = preview.area.volume();
    let text = format!(
        "This covers {} blocks and changes {} of them and {} displays, in {} chunks",
        grouped(volume),
        grouped(preview.blocks),
        grouped(preview.displays),
        grouped(preview.chunks.len() as u64),
    );
    (volume > CONFIRM_ABOVE, text)
}

/// A seed for the random patterns of one edit.
fn seed() -> u64 {
    // The low half of a new identifier is random.
    OperationId::generate().into_ulid().0 as u64
}

enum Task {
    Wand,
    History,
    Save(Key),
    Item(String),
    Reverse {
        number: Option<u64>,
        undo: bool,
    },
    Run(Asked),
    Edit(Wanted),
    Copy {
        area: Selection,
        origin: [i32; 3],
        cut: bool,
    },
    Load(String),
}
