//! Search only the part of the pinned world the bot can walk through.
//! A tile is the block containing the player's feet, including on a slab.

use std::collections::{HashMap, VecDeque, hash_map::Entry};

type Tile = [i32; 3];
type Direction = [i32; 2];
const DIRECTIONS: [Direction; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];

// Bound a search even on an imported flat world without enclosing walls.
const MAX_TILES: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Move {
    Walk([f64; 3]),
    Open(Tile),
}

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Air,
    Full,
    Stair(Direction),
    Door {
        along_x: bool,
        upper: bool,
        open: bool,
    },
    Slab,
    Carpet,
    Ladder,
    Obstacle,
}

fn block(state: &str) -> Block {
    let state = state.strip_prefix("minecraft:").unwrap_or(state);
    let name = state.split('[').next().unwrap_or_default();
    if name.ends_with("_door") {
        let open = state.contains("open=true");
        if name == "iron_door" && !open {
            return Block::Obstacle;
        }
        return Block::Door {
            along_x: state.contains("facing=east") || state.contains("facing=west"),
            upper: state.contains("half=upper"),
            open,
        };
    }
    if name.ends_with("_stairs") && !state.contains("half=top") {
        return Block::Stair(if state.contains("facing=east") {
            [1, 0]
        } else if state.contains("facing=west") {
            [-1, 0]
        } else if state.contains("facing=south") {
            [0, 1]
        } else {
            [0, -1]
        });
    }
    match name {
        "" | "air" | "cave_air" | "void_air" | "light" | "short_grass" | "tall_grass" | "torch"
        | "wall_torch" | "redstone_wire" | "vine" => Block::Air,
        "ladder" => Block::Ladder,
        _ if name.ends_with("_pressure_plate") => Block::Air,
        _ if name.ends_with("_slab")
            && !state.contains("type=top")
            && !state.contains("type=double") =>
        {
            Block::Slab
        }
        _ if name.ends_with("_carpet") => Block::Carpet,
        "water" | "lava" | "fire" | "soul_fire" | "cactus" | "iron_bars" | "chain" | "candle"
        | "lantern" | "soul_lantern" => Block::Obstacle,
        _ if ["_wall", "_fence", "_pane", "_trapdoor", "_gate", "_candle"]
            .iter()
            .any(|suffix| name.ends_with(suffix)) =>
        {
            Block::Obstacle
        }
        _ => Block::Full,
    }
}

#[derive(Clone, Copy)]
struct Surface {
    // Extra height in sixteenths of a block.
    rise: i32,
    support: Block,
    body: Block,
}

impl Surface {
    fn allows(self, [dx, _]: Direction) -> bool {
        !matches!(self.body, Block::Door { along_x, .. } if along_x != (dx != 0))
    }
}

struct Visit {
    from: Tile,
    floor: Surface,
}

pub(super) struct Grid<F> {
    read: F,
    bounds: Option<atoll_world::MapBounds>,
    blocks: HashMap<Tile, Block>,
    origin: Option<Tile>,
    reached: HashMap<Tile, Visit>,
    queue: VecDeque<Tile>,
}

impl<F, S> Grid<F>
where
    F: FnMut(Tile) -> Option<S>,
    S: AsRef<str>,
{
    pub(super) fn new(read: F) -> Self {
        Self {
            read,
            bounds: None,
            blocks: HashMap::new(),
            origin: None,
            reached: HashMap::new(),
            queue: VecDeque::new(),
        }
    }

    pub(super) fn within(mut self, bounds: Option<atoll_world::MapBounds>) -> Self {
        self.bounds = bounds;
        self
    }

    // The guest places its vaults after loading the saved world.
    pub(super) fn solid(&mut self, pos: Tile) {
        self.blocks.insert(pos, Block::Full);
        self.origin = None;
    }

    // An undrawn vault might be air. It can block a walk when drawn,
    // but only an existing full block can be relied on as a floor.
    pub(super) fn possible_vault(&mut self, pos: Tile) {
        if self.at(pos) != Block::Full {
            self.blocks.insert(pos, Block::Obstacle);
            self.origin = None;
        }
    }

    fn at(&mut self, p: Tile) -> Block {
        *self
            .blocks
            .entry(p)
            .or_insert_with(|| (self.read)(p).map_or(Block::Air, |state| block(state.as_ref())))
    }

    fn surface(&mut self, p @ [x, y, z]: Tile) -> Option<Surface> {
        if !(-64..320).contains(&y)
            || p.iter().any(|axis| axis.unsigned_abs() > 30_000_000)
            || self.bounds.is_some_and(|bounds| {
                (0..3).any(|i| !(bounds.min[i]..=bounds.max[i]).contains(&p[i]))
            })
        {
            return None;
        }
        let body = self.at(p);
        let support = self.at([x, y - 1, z]);
        let head = self.at([x, y + 1, z]);
        let rise = match body {
            Block::Door {
                along_x,
                upper: false,
                open,
            } => {
                let top = Block::Door {
                    along_x,
                    upper: true,
                    open,
                };
                if head != top || support != Block::Full {
                    return None;
                }
                return Some(Surface {
                    rise: 0,
                    support,
                    body,
                });
            }
            Block::Ladder => 0,
            Block::Slab => 8,
            Block::Carpet if support == Block::Full => 1,
            Block::Air if matches!(support, Block::Full | Block::Stair(_) | Block::Ladder) => 0,
            _ => return None,
        };
        if !matches!(head, Block::Air | Block::Ladder)
            || (rise > 3 && self.at([x, y + 2, z]) != Block::Air)
        {
            return None;
        }
        Some(Surface {
            rise,
            support,
            body,
        })
    }

    pub(super) fn feet(&mut self, tile: Tile) -> Option<[f64; 3]> {
        self.surface(tile).map(|floor| centre(tile, floor))
    }

    // The bot walks, it cannot jump up a full block. A stair supplies two
    // half steps in its facing direction. Its high end is the standing tile.
    fn cross(&mut self, a: Tile, b: Tile, d: Direction, low: Surface, high: Surface) -> bool {
        let rise = 16 * (b[1] - a[1]) + high.rise;
        if rise - low.rise > 9 && high.support != Block::Stair(d) {
            return false;
        }
        rise <= 3 || self.at([a[0], a[1] + 2, a[2]]) == Block::Air
    }

    fn visit(&mut self, from: Tile, to: Tile, floor: Surface) {
        if let Entry::Vacant(slot) = self.reached.entry(to) {
            slot.insert(Visit { from, floor });
            self.queue.push_back(to);
        }
    }

    fn expand(&mut self, from @ [x, y, z]: Tile) {
        let here = self.reached[&from].floor;
        for d @ [dx, dz] in DIRECTIONS {
            if !here.allows(d) {
                continue;
            }
            for v in [y, y + 1, y - 1] {
                let to = [x + dx, v, z + dz];
                let Some(next) = self.surface(to) else {
                    continue;
                };
                if !next.allows(d) {
                    continue;
                }
                let climb = (v, next.rise) > (y, here.rise);
                let clear = if climb {
                    self.cross(from, to, d, here, next)
                } else {
                    self.cross(to, from, [-dx, -dz], next, here)
                };
                if clear {
                    self.visit(from, to, next);
                    break;
                }
            }
        }
        // Only a continuous ladder allows a vertical walk. The bot can
        // also step off the top rung onto the landing beside it.
        for (rung, v) in [(here.body, y + 1), (here.support, y - 1)] {
            let to = [x, v, z];
            if rung == Block::Ladder
                && let Some(next) = self.surface(to)
            {
                self.visit(from, to, next);
            }
        }
    }

    // Keep the search frontier between calls so comparing all possible
    // vaults from the same landing costs just one breadth-first search.
    pub(super) fn reach(&mut self, start: Tile, end: Tile) -> Option<()> {
        if self.origin != Some(start) {
            let floor = self.surface(start)?;
            self.origin = Some(start);
            self.reached.clear();
            self.queue.clear();
            self.visit(start, start, floor);
        }
        while !self.reached.contains_key(&end) {
            if self.reached.len() >= MAX_TILES {
                return None;
            }
            let at = self.queue.pop_front()?;
            self.expand(at);
        }
        Some(())
    }

    pub(super) fn path(&mut self, start: Tile, end: Tile) -> Option<Vec<Move>> {
        self.reach(start, end)?;
        // The driver interpolates in three dimensions. Preserve every
        // bend, change of slope and stop before a door that needs opening.
        let mut moves = Vec::new();
        let mut direction = None;
        let mut at = end;
        while at != start {
            let Visit { from, floor } = self.reached[&at];
            let dy = 16 * (at[1] - from[1]) + floor.rise - self.reached[&from].floor.rise;
            let step = [at[0] - from[0], dy, at[2] - from[2]];
            if direction != Some(step) {
                moves.push(Move::Walk(centre(at, floor)));
            }
            direction = Some(step);
            if matches!(floor.body, Block::Door { open: false, .. }) {
                moves.push(Move::Open(at));
                direction = None;
            }
            at = from;
        }
        moves.reverse();
        Some(moves)
    }
}

fn centre([x, y, z]: Tile, floor: Surface) -> [f64; 3] {
    [
        f64::from(x) + 0.5,
        f64::from(y) + f64::from(floor.rise) / 16.0,
        f64::from(z) + 0.5,
    ]
}

#[cfg(test)]
mod tests {
    use super::{Grid, Move, Tile};
    use std::collections::HashMap;

    #[test]
    fn every_generated_lock_has_a_walk_from_the_hall() {
        let house = atoll_world::manor::generate(9);
        let dir = tempfile::tempdir().unwrap();
        let store = atoll_store::Store::open(dir.path()).unwrap();
        let world = atoll_world::MapStore::new(store.clone())
            .stage_platform(&house)
            .unwrap();
        let blocks = crate::games::definition::pinned_blocks(&store, world.id()).unwrap();
        let mut grid = Grid::new(|p| blocks.get(&p));
        let tile = |point: [f64; 3]| point.map(|axis| axis.floor() as i32);
        let hall = tile(house.metadata.spawns["haunted_1"].position.xyz);
        for i in 1..=32 {
            let target = &house.metadata.objectives[&format!("lock_{i}")];
            grid.solid(tile(target.position.xyz));
        }
        for i in 1..=32 {
            let name = format!("lock_{i}");
            let goal = tile(house.metadata.markers[&name].position.xyz);
            let route = grid
                .path(hall, goal)
                .unwrap_or_else(|| panic!("Cannot reach {name}"));
            assert_eq!(route.last(), Some(&Move::Walk(grid.feet(goal).unwrap())));
            assert!(route.iter().all(|step| !matches!(step, Move::Open(_))));
        }
    }

    #[test]
    fn a_detour_outside_the_playable_area_cannot_reach_a_key_block() {
        let read = |[x, y, z]: Tile| {
            (y == 0 && (0..=2).contains(&x) && (z == 1 || (z == 0 && x != 1))).then_some("stone")
        };
        let start = [0, 1, 0];
        let end = [2, 1, 0];
        assert!(Grid::new(read).path(start, end).is_some());
        let mut estate = Grid::new(read).within(Some(atoll_world::MapBounds {
            min: start,
            max: end,
        }));
        assert!(estate.feet(start).is_some());
        assert!(estate.path(start, end).is_none());
    }

    #[test]
    fn a_new_vault_blocks_a_previously_clear_corridor() {
        let mut grid =
            Grid::new(|[x, y, z]| (y == 0 && z == 0 && (0..=4).contains(&x)).then_some("stone"));
        let (start, end) = ([0, 1, 0], [4, 1, 0]);
        assert_eq!(
            grid.path(start, end).unwrap(),
            [Move::Walk([4.5, 1.0, 0.5])]
        );
        grid.solid([2, 2, 0]);
        assert_eq!(grid.path(start, end), None);
    }

    #[test]
    fn a_possible_vault_cannot_bridge_a_gap_in_the_saved_floor() {
        let mut grid =
            Grid::new(|[x, y, z]| (y == 0 && z == 0 && matches!(x, 0 | 2)).then_some("stone"));
        let (start, end) = ([0, 1, 0], [2, 1, 0]);
        grid.possible_vault([1, 0, 0]);
        assert!(grid.reach(start, end).is_none());
        grid.solid([1, 0, 0]);
        assert!(grid.reach(start, end).is_some());
    }

    #[test]
    fn comparing_nearby_vaults_reads_each_local_block_only_once() {
        let mut read = std::collections::HashSet::new();
        let mut grid = Grid::new(|p: Tile| {
            assert!(read.insert(p));
            assert!(p[0].abs() < 12 && p[2].abs() < 12);
            (p[1] == 0).then_some("stone")
        });
        for end in [[3, 1, 0], [1, 1, 0], [0, 1, -6]] {
            assert!(grid.path([0, 1, 0], end).is_some());
        }
    }

    fn two_floors() -> HashMap<Tile, &'static str> {
        let mut blocks = HashMap::new();
        for x in 0..=4 {
            blocks.insert([x, 0, 0], "stone");
        }
        blocks.insert([1, 1, 0], "oak_door[half=lower,open=false,facing=west]");
        blocks.insert([1, 2, 0], "oak_door[half=upper,open=false,facing=west]");
        blocks.insert([2, 1, 0], "blue_carpet");
        blocks.insert([3, 1, 0], "stone_slab[type=bottom]");
        blocks.insert([4, 1, 0], "stone_slab[type=top]");
        for i in 1..=3 {
            blocks.insert([4 + i, 1 + i, 0], "oak_stairs[half=bottom,facing=east]");
        }
        for z in 0..=4 {
            blocks.insert([8, 4, z], "stone");
        }
        blocks.insert([8, 5, 2], "acacia_door[open=true,half=lower,facing=north]");
        blocks.insert([8, 6, 2], "acacia_door[open=true,half=upper,facing=north]");
        blocks
    }

    #[test]
    fn opens_only_the_closed_door_and_walks_the_bend_on_both_floors() {
        let blocks = two_floors();
        let mut grid = Grid::new(|p| blocks.get(&p).copied());
        let (porch, upstairs) = ([0, 1, 0], [8, 5, 4]);
        assert_eq!(
            grid.path(porch, upstairs).unwrap(),
            [
                Move::Open([1, 1, 0]),
                Move::Walk([1.5, 1.0, 0.5]),
                Move::Walk([2.5, 1.0625, 0.5]),
                Move::Walk([3.5, 1.5, 0.5]),
                Move::Walk([4.5, 2.0, 0.5]),
                Move::Walk([7.5, 5.0, 0.5]),
                Move::Walk([8.5, 5.0, 0.5]),
                Move::Walk([8.5, 5.0, 4.5]),
            ]
        );
        let back = grid.path(upstairs, porch).unwrap();
        assert_eq!(back.last(), Some(&Move::Walk([0.5, 1.0, 0.5])));
        assert!(back.ends_with(&[
            Move::Walk([2.5, 1.0625, 0.5]),
            Move::Open([1, 1, 0]),
            Move::Walk([1.5, 1.0, 0.5]),
            Move::Walk([0.5, 1.0, 0.5]),
        ]));
    }

    #[test]
    fn a_gap_a_low_beam_and_an_iron_door_each_cut_the_only_route() {
        for (tile, block) in [
            ([8, 4, 1], "air"),
            ([6, 5, 0], "stone"),
            ([5, 2, 0], "oak_stairs[half=bottom,facing=west]"),
            ([1, 1, 0], "iron_door[half=lower,open=false,facing=west]"),
        ] {
            let mut blocks = two_floors();
            blocks.insert(tile, block);
            let mut grid = Grid::new(|p| blocks.get(&p).copied());
            assert_eq!(grid.path([0, 1, 0], [8, 5, 4]), None, "{tile:?}");
        }
    }

    #[test]
    fn climbs_a_continuous_ladder_and_stops_at_a_missing_rung() {
        let mut blocks = HashMap::from([([0, 0, 0], "stone"), ([2, 4, 0], "stone")]);
        for y in 1..=4 {
            blocks.insert([1, y, 0], "ladder[facing=east]");
        }
        let mut grid = Grid::new(|p| blocks.get(&p).copied());
        assert_eq!(
            grid.path([0, 1, 0], [2, 5, 0]).unwrap(),
            [
                Move::Walk([1.5, 1.0, 0.5]),
                Move::Walk([1.5, 5.0, 0.5]),
                Move::Walk([2.5, 5.0, 0.5]),
            ]
        );
        assert!(grid.path([2, 5, 0], [0, 1, 0]).is_some());
        blocks.remove(&[1, 3, 0]);
        let mut grid = Grid::new(|p| blocks.get(&p).copied());
        assert!(grid.path([0, 1, 0], [2, 5, 0]).is_none());
    }
}
