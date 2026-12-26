//! Furniture as a map carries it. A map stores the anchor and the display
//! transform of each model, not its record. The solid cells of a map are part
//! of its terrain already.

use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex},
};

use atoll_content::ContentId;
use atoll_model::rig::{Affine, Rig};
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

/// How far a stored number may be from the one a piece would have.
const CLOSE: f64 = 1e-3;

impl FurnitureDefinition {
    /// Where the model stands before the piece is turned.
    fn base(&self) -> Affine {
        let display = &self.shape.display;
        let base = Affine::trs(
            display.translation.map(f64::from),
            display.rotation.map(f64::from),
            [1.; 3],
        );
        if self.java {
            base.compose(Affine::trs([0., 0.5, 0.], [0.; 3], [1.; 3]))
        } else {
            base
        }
    }

    /// The model of a piece with this turn, relative to its origin, as three
    /// rows of an affine map.
    #[must_use]
    pub fn transform(&self, turn: f64) -> [[f32; 4]; 3] {
        let placed = Affine::trs([0.; 3], [0., turn, 0.], [1.; 3]).compose(self.base());
        std::array::from_fn(|row| {
            let [x, y, z] = placed.linear[row];
            [x, y, z, placed.translation[row]].map(|v| v as f32)
        })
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
        // Take the model's own rotation away again. The first row of what is
        // left holds the cosine and the sine of the turn.
        let base = self.base().linear;
        let left = |column: usize| -> f64 {
            (0..3)
                .map(|k| f64::from(transform[0][k]) * base[column][k])
                .sum()
        };
        let turn = self
            .shape
            .rotation
            .snap(left(2).atan2(left(0)).to_degrees());
        let same = self
            .transform(turn)
            .iter()
            .flatten()
            .zip(transform.iter().flatten())
            .all(|(a, b)| (f64::from(*a) - f64::from(*b)).abs() < CLOSE);
        let cell = [
            origin[0].floor() as i32,
            (origin[1] - CLOSE).ceil() as i32,
            origin[2].floor() as i32,
        ];
        let centered = [0, 2]
            .iter()
            .all(|&axis| (origin[axis] - f64::from(cell[axis]) - 0.5).abs() < CLOSE);
        (same && centered).then(|| FurnitureRecord {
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
    pieces: Vec<ActorSpec>,
    shown: Mutex<HashMap<Uuid, Vec<ActorId>>>,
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
        shown.retain(|world, actors| {
            let open = worlds.contains(world);
            if !open {
                for actor in actors.drain(..) {
                    self.actors.remove(actor);
                }
            }
            open
        });
        for world in worlds {
            shown.entry(world).or_insert_with(|| {
                let mut actors = Vec::new();
                for piece in &self.pieces {
                    let mut spec = piece.clone();
                    spec.world = Some(world);
                    match self.actors.spawn(spec) {
                        Ok(actor) => actors.push(actor),
                        Err(error) => {
                            tracing::warn!(%error, "cannot show furniture of a match's map");
                        }
                    }
                }
                actors
            });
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
    /// once, before the first match.
    pub fn show_map_furniture(&self, mut content: FurnitureContent) {
        if self.server.pack_channel.get().is_none() {
            content.release = None;
        }
        let pieces: Vec<_> = content
            .map
            .iter()
            .filter_map(|piece| content.actor(piece))
            .collect();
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
