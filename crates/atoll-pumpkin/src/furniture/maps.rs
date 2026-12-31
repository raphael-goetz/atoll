//! Furniture as a map carries it. A map stores the anchor and the display
//! transform of each model, not its record. The solid cells of a map are part
//! of its terrain already.

use std::{
    collections::{BTreeSet, HashMap, hash_map::Entry},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use atoll_content::ContentId;
use atoll_model::rig::{FurniturePose, Rig};
use pumpkin_core::{
    plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::server_tick_end::ServerTickEndEvent,
    },
    server::Server,
};
use uuid::Uuid;

use super::{
    FurnitureContent, FurnitureDefinition, FurnitureRecord, FurnitureStage, RECORDS, absolute,
    lock, stand, store,
};
use crate::{
    EngineError, RunningEngine,
    actors::{ActorId, ActorSpec, Actors},
};

impl FurnitureDefinition {
    fn pose(&self) -> FurniturePose<'_> {
        FurniturePose {
            shape: &self.shape,
            java: self.java,
        }
    }

    /// The transform stored in a map for this turn.
    #[must_use]
    pub fn transform(&self, turn: f64) -> [[f32; 4]; 3] {
        self.pose().transform(turn)
    }

    /// The piece that a map stores with this anchor and transform. `None` if
    /// a player could not have placed it like that, such as a tilted model.
    /// Nobody owns it, so whoever may build can change it.
    #[must_use]
    pub fn from_map(
        &self,
        id: Uuid,
        definition: ContentId,
        origin: [f64; 3],
        transform: [[f32; 4]; 3],
    ) -> Option<FurnitureRecord> {
        let (cell, turn) = self.pose().resolve(origin, transform)?;
        Some(FurnitureRecord {
            id,
            definition,
            revision: self.revision,
            model: self.shape.model.hash.clone(),
            item: self.item,
            owner: Uuid::nil(),
            cell,
            height: origin[1],
            turn,
            cells: absolute(self.shape.cells(turn), cell),
            stage: FurnitureStage::Ready,
        })
    }
}

impl FurnitureContent {
    /// The displays of a piece, without anything to click.
    pub(super) fn actor(&self, record: &FurnitureRecord) -> Option<ActorSpec> {
        let kind = self.kinds.get(&record.definition)?;
        match Rig::new(stand(&kind.rig, &kind.shape, record.turn)) {
            Ok(rig) => {
                let mut spec = ActorSpec::new(Arc::new(rig), Vec::new(), record.origin());
                spec.model = Some((record.definition, record.turn));
                spec.release = self.release;
                Some(spec)
            }
            Err(error) => {
                tracing::warn!(%error, definition = %record.definition, "furniture has no usable model");
                None
            }
        }
    }
}

/// The finished pieces in the folder of a saved world.
pub fn saved_furniture(world: &Path) -> Result<Vec<FurnitureRecord>, EngineError> {
    let mut pieces: Vec<_> = store::load(&world.join(RECORDS))?
        .pieces
        .into_values()
        .collect();
    pieces.retain(|piece| piece.stage == FurnitureStage::Ready);
    Ok(pieces)
}

/// Shows the pieces of the map in every match world.
struct Matches {
    actors: Actors,
    pieces: Vec<(Uuid, ActorSpec)>,
    shown: Mutex<HashMap<Uuid, Shown>>,
}

/// Match-local actor handles, keyed by the permanent IDs of the map pieces.
#[derive(Default)]
struct Shown {
    actors: HashMap<Uuid, ActorId>,
    retry: Option<Instant>,
}

impl Matches {
    fn follow(&self, server: &Server) {
        // Players wait in the first world. Every other one is a match.
        let worlds: BTreeSet<Uuid> = server
            .worlds
            .load()
            .iter()
            .skip(1)
            .map(|world| world.uuid)
            .collect();
        let mut shown = lock(&self.shown);
        shown.retain(|world, shown| {
            let open = worlds.contains(world);
            if !open {
                for (_, actor) in shown.actors.drain() {
                    self.actors.remove(actor);
                }
            }
            open
        });
        for world in worlds {
            let shown = shown.entry(world).or_default();
            if shown.actors.len() == self.pieces.len()
                || shown.retry.is_some_and(|at| Instant::now() < at)
            {
                continue;
            }
            // Actor capacity is shared by matches. A full table should not
            // permanently hide a piece after another match has closed.
            for (id, piece) in &self.pieces {
                let Entry::Vacant(slot) = shown.actors.entry(*id) else {
                    continue;
                };
                let mut spec = piece.clone();
                spec.world = Some(world);
                match self.actors.spawn(spec) {
                    Ok(actor) => {
                        slot.insert(actor);
                    }
                    Err(error) => {
                        if shown.retry.is_none() {
                            tracing::warn!(%error, "waiting to show map furniture");
                        }
                        shown.retry = Some(Instant::now() + Duration::from_secs(1));
                        break;
                    }
                }
            }
        }
    }
}

impl EventRwHandler<ServerTickEndEvent> for Matches {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _: &'a mut ServerTickEndEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.follow(server) })
    }
}

impl RunningEngine {
    /// Show the pieces of [`FurnitureContent::map`] in every match of an arena.
    /// They are part of the map: nobody can use, turn or remove them. Call it
    /// once, before the first match. A piece that cannot be shown is left out
    /// and named in the log.
    pub fn show_map_furniture(&self, mut content: FurnitureContent) {
        if self.server.pack_channel.get().is_none() {
            content.release = None;
        }
        let mut ids = BTreeSet::new();
        let mut pieces = Vec::with_capacity(content.map.len());
        for record in &content.map {
            let spec = content.actor(record).filter(|_| ids.insert(record.id));
            match spec {
                Some(spec) => pieces.push((record.id, spec)),
                None => tracing::warn!(piece = %record.id, "a piece of the map cannot be shown"),
            }
        }
        let most = crate::actors::MAX_ACTORS;
        if pieces.len() > most {
            tracing::warn!(
                hidden = pieces.len() - most,
                "the map has more pieces than a match can show"
            );
            pieces.truncate(most);
        }
        if pieces.is_empty() {
            return;
        }
        let matches = Arc::new(Matches {
            actors: self.actors(),
            pieces,
            shown: Mutex::default(),
        });
        self.server
            .plugin_manager
            .register_blocking::<ServerTickEndEvent, _>(matches, EventPriority::Lowest, None);
    }
}
