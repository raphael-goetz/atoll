//! Collision rules for a player walking between block centres.

use std::sync::OnceLock;

use atoll_pumpkin::{block_name, game_passable, state_name};

use super::{Block, Movement, Step};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cell {
    Clear,
    Water,
    Ladder,
    Door { along_x: bool, closed: bool },
    Solid,
    Slab,
    Stairs([i32; 2]),
    Blocked,
}

impl Cell {
    fn classify(state: u16) -> Self {
        let Some(name) = block_name(state) else {
            return Self::Blocked;
        };
        match name {
            "water" => Self::Water,
            "ladder" => Self::Ladder,
            "lava" | "fire" | "soul_fire" | "magma_block" | "cactus" | "powder_snow"
            | "sweet_berry_bush" | "campfire" | "soul_campfire" | "iron_bars" | "bubble_column"
            | "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass" => Self::Blocked,
            _ if name.ends_with("_door") || name.ends_with("_fence_gate") => {
                let properties = state_name(state).unwrap_or_default();
                let closed = !properties.contains("open=true");
                if name.ends_with("_fence_gate") {
                    return if closed { Self::Blocked } else { Self::Clear };
                }
                if closed && (name == "iron_door" || name.contains("copper")) {
                    return Self::Blocked;
                }
                Self::Door {
                    along_x: properties.contains("facing=east")
                        || properties.contains("facing=west"),
                    closed,
                }
            }
            _ if name.ends_with("_slab") || name.ends_with("_stairs") => {
                let properties = state_name(state).unwrap_or_default();
                if properties.contains("type=bottom") {
                    Self::Slab
                } else if properties.contains("half=bottom")
                    && properties.contains("shape=straight")
                {
                    let direction = if properties.contains("facing=east") {
                        [1, 0]
                    } else if properties.contains("facing=west") {
                        [-1, 0]
                    } else if properties.contains("facing=south") {
                        [0, 1]
                    } else {
                        [0, -1]
                    };
                    Self::Stairs(direction)
                } else {
                    Self::Solid
                }
            }
            _ if ["_wall", "_fence", "_pane", "_trapdoor"]
                .iter()
                .any(|suffix| name.ends_with(suffix)) =>
            {
                Self::Blocked
            }
            _ if game_passable(state) => Self::Clear,
            _ => Self::Solid,
        }
    }

    fn from_state(state: u16) -> Self {
        // Property strings need parsing only once per state across all bots.
        static CELLS: [OnceLock<Cell>; 65536] = [const { OnceLock::new() }; 65536];
        *CELLS[usize::from(state)].get_or_init(|| Self::classify(state))
    }

    fn clear(self) -> bool {
        matches!(self, Self::Clear | Self::Ladder)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stand {
    pub(super) at: Block,
    pub(super) height: f64,
    floor: Cell,
    door: Option<(bool, bool)>,
}

impl Stand {
    pub(super) fn position(self) -> [f64; 3] {
        let [x, _, z] = self.at;
        [f64::from(x) + 0.5, self.height, f64::from(z) + 0.5]
    }

    pub(super) fn closed(self) -> bool {
        matches!(self.door, Some((_, true)))
    }
}

pub(super) struct World<F>(pub(super) F);

impl<F: Fn(Block) -> Option<u16>> World<F> {
    fn cell(&self, at: Block) -> Cell {
        (self.0)(at).map_or(Cell::Blocked, Cell::from_state)
    }

    pub(super) fn stand(&self, at: Block) -> Option<Stand> {
        let [x, y, z] = at;
        let feet = self.cell(at);
        let head = self.cell([x, y + 1, z]);
        let door = match (feet, head) {
            (
                Cell::Door { along_x, closed },
                Cell::Door {
                    along_x: upper,
                    closed: other,
                },
            ) if along_x == upper => Some((along_x, closed || other)),
            (Cell::Clear | Cell::Ladder | Cell::Water | Cell::Slab, head) if head.clear() => None,
            _ => return None,
        };
        let floor = if feet == Cell::Slab {
            if !self.cell([x, y + 2, z]).clear() {
                return None;
            }
            Cell::Slab
        } else if feet == Cell::Ladder {
            Cell::Ladder
        } else {
            match self.cell([x, y - 1, z]) {
                floor @ (Cell::Solid | Cell::Stairs(_) | Cell::Ladder) => floor,
                _ => return None,
            }
        };
        let height = f64::from(y) + if floor == Cell::Slab { 0.5 } else { 0.0 };
        Some(Stand {
            at,
            height,
            floor,
            door,
        })
    }

    pub(super) fn destination(&self, at: Block) -> Option<Block> {
        if self.stand(at).is_some() {
            return Some(at);
        }
        let [x, y, z] = at;
        // A caller may name the floor block itself.
        self.stand([x, y + 1, z]).map(|top| top.at)
    }

    pub(super) fn next(&self, from: Stand, [dx, dy, dz]: Block) -> Option<Step> {
        let [x, y, z] = from.at;
        if dy != 0 {
            // The last rung also lets the player step onto a landing.
            if self.cell([x, y + dy.min(0), z]) != Cell::Ladder {
                return None;
            }
            let to = self.stand([x, y + dy, z])?;
            return Some(Step {
                from,
                to,
                movement: Movement::Climb,
            });
        }
        let (u, w) = (x + dx, z + dz);
        let rise = matches!(self.cell([u, y, w]), Cell::Solid | Cell::Stairs(_));
        let to = (y - 3..=y + i32::from(rise))
            .rev()
            .find_map(|v| self.stand([u, v, w]))?;
        let delta = to.height - from.height;
        if !(-3.0..=1.0).contains(&delta) {
            return None;
        }
        // A door leaf lies along one side of the opening. Do not cut
        // through it by turning sideways in the doorway.
        for stand in [from, to] {
            if let Some((along_x, _)) = stand.door
                && along_x != (dx != 0)
            {
                return None;
            }
        }
        // Sweep the head through both columns, including the space above
        // the takeoff and the whole descent. Never tunnel under a low roof.
        let top = from.height.max(to.height).ceil() as i32 + 1;
        for stand in [from, to] {
            let [a, _, b] = stand.at;
            if (stand.height.ceil() as i32 + 2..=top).any(|h| !self.cell([a, h, b]).clear()) {
                return None;
            }
        }
        let movement = if delta == 1.0 && to.floor == Cell::Stairs([dx, dz])
            || delta == -1.0 && from.floor == Cell::Stairs([-dx, -dz])
        {
            Movement::Stairs
        } else if delta > 0.5 {
            Movement::Jump
        } else if delta < -0.5 {
            Movement::Drop
        } else {
            Movement::Walk
        };
        Some(Step { from, to, movement })
    }
}
