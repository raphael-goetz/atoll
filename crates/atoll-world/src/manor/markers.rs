//! Map-local names remain stable even when furniture and doorways move.
//! A marker is always a free standing position. The objective of the same
//! name is the hand-height vault site, light source or first lower door leaf.

use super::{Build, MAX, MIN, Point, State};
use crate::{MapBounds, Marker, Objective, PlayerLimits, Position, Spawn};

const OVERWORLD: &str = "minecraft:overworld";

pub(super) fn position([x, y, z]: Point) -> Position {
    Position {
        dimension: OVERWORLD.into(),
        xyz: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
    }
}

impl Build {
    pub(super) fn mark(&mut self, id: String, p: Point) {
        self.metadata.markers.insert(
            id.clone(),
            Marker {
                position: position(p),
                label: id.replace('_', " "),
                public: false,
            },
        );
    }

    pub(super) fn fixture(&mut self, kind: State, stand: Point, block: Point) {
        let n = self.fixtures.entry(kind).or_default();
        *n += 1;
        let id = format!("{kind}_{n}");
        self.mark(id.clone(), stand);
        self.metadata.objectives.insert(
            id,
            Objective {
                kind: kind.into(),
                position: position(block),
                team: None,
                fields: Default::default(),
            },
        );
    }

    pub(super) fn spawn(&mut self, id: String, p: Point) {
        self.oriented_spawn(id, p, 180.0);
    }

    pub(super) fn oriented_spawn(&mut self, id: String, p: Point, yaw: f32) {
        self.metadata.spawns.insert(
            id,
            Spawn {
                position: position(p),
                yaw,
                pitch: 0.0,
                purpose: "start".into(),
                team: None,
            },
        );
    }

    fn points(&mut self, kind: &str, points: &[Point]) {
        for (i, &p) in points.iter().enumerate() {
            let id = format!("{kind}_{}", i + 1);
            if matches!(kind, "ghost" | "haunted") {
                self.spawn(id.clone(), p);
            }
            self.mark(id, p);
        }
    }
}

pub(super) fn place(b: &mut Build) {
    b.metadata.players = PlayerLimits { min: 1, max: 16 };
    if let Some(world) = b.metadata.dimensions.get_mut(OVERWORLD) {
        world.bounds = Some(MapBounds { min: MIN, max: MAX });
    }

    // The first three starts belong to human ghosts. The outer sites let
    // the house return at a safe distance from players in the central hall.
    b.points(
        "ghost",
        &[
            [-9, 74, 0],
            [0, 74, 0],
            [13, 74, 0],
            [-28, 64, 20],
            [28, 64, 0],
            [3, 64, -34],
            // These four clear corners are over two return radii apart.
            // Two people can cover at most two of them.
            [-36, 64, -36],
            [36, 64, -36],
            [-36, 64, 36],
            [36, 64, 36],
        ],
    );
    let mut haunted = Vec::new();
    for z in [11, 13, 15] {
        for x in [-3, -1, 1, 3] {
            haunted.push([x, 64, z]);
        }
    }
    haunted.extend([13, 11, 15, 12].map(|z| [0, 64, z]));
    b.points("haunted", &haunted);
    b.mark("risk_bath".into(), [-17, 70, -3]);
    b.mark("risk_vault".into(), [13, 60, -10]);
    b.points(
        "sound_upstairs",
        &[[-15, 70, 6], [1, 70, -7], [12, 70, 8], [6, 74, -4]],
    );
    b.points("sound_cellar", &[[-14, 60, 8], [0, 60, -11], [13, 60, 6]]);
    b.points("sound_outside", &[[-28, 64, 20], [28, 64, 0], [3, 64, -34]]);
    let approach = [
        [0, 64, 38],
        [2, 64, 35],
        [5, 64, 31],
        [3, 64, 28],
        [0, 64, 25],
        [0, 64, 22],
    ];
    b.points("lobby_camera", &approach);
    // The marker is the ground reference. The camera itself glides down
    // from above the gate to eye level just before the porch.
    let flight = approach
        .into_iter()
        .zip([69.5, 68.5, 67.5, 66.5, 66.0, 65.6])
        .map(|(p, height)| {
            let mut camera = position(p);
            camera.xyz[1] = height;
            camera
        })
        .collect();
    b.metadata.paths.insert("lobby_camera".into(), flight);

    // Eight sites per floor. Only the round reveals which ones hold vaults.
    for ([x, y, z], [dx, dz]) in [
        ([-21, 60, -3], [-1, 0]),
        ([-5, 60, 3], [1, 0]),
        ([5, 60, 4], [-1, 0]),
        ([15, 60, -8], [0, 1]),
        ([21, 60, 13], [1, 0]),
        ([2, 60, 11], [0, -1]),
        ([7, 60, 12], [0, -1]),
        ([19, 60, -13], [0, -1]),
        ([-8, 64, -6], [1, 0]),
        ([-15, 64, -1], [0, 1]),
        ([-8, 64, 4], [1, 0]),
        ([-17, 64, 1], [0, -1]),
        ([8, 64, -6], [-1, 0]),
        ([8, 64, 5], [-1, 0]),
        ([12, 64, 1], [0, -1]),
        ([-4, 64, 15], [0, 1]),
        ([-8, 70, -6], [1, 0]),
        ([-11, 70, -8], [0, 1]),
        ([-8, 70, 7], [1, 0]),
        ([8, 70, 6], [-1, 0]),
        ([8, 70, -5], [-1, 0]),
        ([14, 70, -1], [0, 1]),
        ([18, 70, 11], [0, -1]),
        ([-19, 70, -14], [0, -1]),
        ([15, 74, 1], [1, 0]),
        ([-21, 74, 6], [-1, 0]),
        ([-12, 74, -10], [0, -1]),
        ([-21, 74, -9], [-1, 0]),
        ([21, 74, 8], [1, 0]),
        ([-14, 74, 3], [0, -1]),
        ([-4, 74, -3], [0, 1]),
        ([8, 74, 3], [0, -1]),
    ] {
        b.fixture("lock", [x, y, z], [x + dx, y + 1, z + dz]);
    }
}
