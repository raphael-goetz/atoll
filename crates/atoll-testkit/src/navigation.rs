//! Walking routes through client-visible blocks. Pass a lookup such as
//! `|at| terrain.block(at)` from [`crate::Terrain`] or a small test world.
//! [`plan`] searches synchronously. [`Search`] spreads the same work over ticks.

mod blocks;
#[cfg(test)]
mod tests;

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, VecDeque, hash_map::Entry},
    time::{Duration, Instant},
};

use blocks::{Stand, World};

/// Absolute block coordinates, X, Y, Z. The Y coordinate contains the feet.
pub type Block = [i32; 3];

/// How to traverse a single edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movement {
    /// Level ground or a half-block step.
    Walk,
    /// Two half steps along the slope of a stair.
    Stairs,
    /// A one-block rise.
    Jump,
    /// A descent of at most three blocks.
    Drop,
    /// A vertical move on a ladder.
    Climb,
}

/// One cardinal move. The starting square is excluded from a route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    from: Stand,
    to: Stand,
    /// Motion to apply between these two squares.
    pub movement: Movement,
}

impl Step {
    /// Centre of the starting square at standing height.
    pub fn start(self) -> [f64; 3] {
        self.from.position()
    }

    /// Centre of the destination square at standing height.
    pub fn end(self) -> [f64; 3] {
        self.to.position()
    }

    /// A wooden door to click and wait for before taking this step.
    pub fn door(self) -> Option<Block> {
        self.to.closed().then_some(self.to.at)
    }

    /// Recheck both ends and clearance against fresh blocks. A changed
    /// landing requires a new plan. An opened door simply drops the click.
    pub fn refresh(self, block: impl Fn(Block) -> Option<u16>) -> Option<Self> {
        let world = World(block);
        let from = world.stand(self.from.at)?;
        if from.closed() || from.height != self.from.height {
            return None;
        }
        let [dx, dy, dz] = std::array::from_fn(|i| self.to.at[i] - from.at[i]);
        let vertical = if dx == 0 && dz == 0 { dy } else { 0 };
        let step = world.next(from, [dx, vertical, dz])?;
        (step.end() == self.end() && step.movement == self.movement).then_some(step)
    }
}

/// Why there is no route.
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum NoPath {
    /// Missing start or target terrain.
    #[error("the bot has not received the blocks here or at the target")]
    Unknown,
    /// The start is unsafe or unsupported.
    #[error("no safe footing at the starting position")]
    Footing,
    /// No connected route was found.
    #[error("no safe route through the known blocks")]
    Blocked,
    /// The search reached its fixed memory limit.
    #[error("the route search reached its block limit")]
    Limit,
}

const LIMIT: usize = 4096;
const EXPLORE: usize = 192;
const DIRECTIONS: [Block; 6] = [
    [1, 0, 0],
    [-1, 0, 0],
    [0, 0, 1],
    [0, 0, -1],
    [0, 1, 0],
    [0, -1, 0],
];

fn distance(a: Block, b: Block) -> u32 {
    (0..3).map(|i| a[i].abs_diff(b[i])).sum()
}

fn valid([x, y, z]: Block) -> bool {
    x.unsigned_abs() <= 30_000_000 && z.unsigned_abs() <= 30_000_000 && (-2048..2048).contains(&y)
}

/// Bounded best-first search. Each square enters the frontier only once.
/// With no target it samples the local reachable area in breadth-first order.
pub struct Search {
    start: Block,
    goal: Option<Block>,
    frontier: BinaryHeap<Reverse<(u32, u32, Block)>>,
    came: HashMap<Block, Option<Step>>,
    best: Option<(u64, Block)>,
}

impl Search {
    /// Request a destination or use `None` to explore nearby squares.
    pub fn new(start: Block, goal: Option<Block>) -> Self {
        Self {
            start,
            goal,
            frontier: BinaryHeap::from([Reverse((0, 0, start))]),
            came: HashMap::from([(start, None)]),
            best: None,
        }
    }

    fn path(&self, mut at: Block) -> VecDeque<Step> {
        let mut path = VecDeque::new();
        while let Some(step) = self.came[&at] {
            path.push_front(step);
            at = step.from.at;
        }
        path
    }

    /// Expand up to 64 squares or about two milliseconds of work. `None`
    /// means try again next tick. For exploration the highest scoring
    /// reachable square wins. The score is ignored for a fixed destination.
    pub fn advance(
        &mut self,
        block: impl Fn(Block) -> Option<u16>,
        score: impl Fn(Block) -> u64,
    ) -> Result<Option<VecDeque<Step>>, NoPath> {
        let began = Instant::now();
        if !valid(self.start)
            || block(self.start).is_none()
            || self
                .goal
                .is_some_and(|at| !valid(at) || block(at).is_none())
        {
            return Err(NoPath::Unknown);
        }
        let world = World(block);
        let target = self.goal.and_then(|at| world.destination(at));
        let limit = if self.goal.is_some() { LIMIT } else { EXPLORE };
        for _ in 0..64 {
            let Some(Reverse((cost, estimate, at))) = self.frontier.pop() else {
                return self.finish(NoPath::Blocked);
            };
            let Some(from) = world.stand(at) else {
                if at == self.start {
                    return Err(NoPath::Footing);
                }
                continue;
            };
            if let Some(goal) = self.goal {
                if target == Some(at) {
                    return Ok(Some(self.path(at)));
                }
                if at[1] == goal[1] && distance(at, goal) == 1 && self.best.is_none() {
                    if target.is_none() {
                        return Ok(Some(self.path(at)));
                    }
                    self.best = Some((0, at));
                }
            } else if at != self.start {
                let rank = score(at);
                if self.best.is_none_or(|(best, _)| rank > best) {
                    self.best = Some((rank, at));
                }
            }
            for dir in DIRECTIONS {
                let Some(step) = world.next(from, dir) else {
                    continue;
                };
                let next = step.to.at;
                if let Entry::Vacant(slot) = self.came.entry(next) {
                    slot.insert(Some(step));
                    let h = self.goal.map_or(0, |goal| distance(next, goal));
                    let travelled = cost - estimate + 1;
                    self.frontier.push(Reverse((travelled + h, h, next)));
                    if self.came.len() == limit {
                        return self.finish(NoPath::Limit);
                    }
                }
            }
            if began.elapsed() >= Duration::from_millis(2) {
                break;
            }
        }
        Ok(None)
    }

    fn finish(&self, error: NoPath) -> Result<Option<VecDeque<Step>>, NoPath> {
        self.best.map(|(_, at)| Some(self.path(at))).ok_or(error)
    }
}

/// Plan a route to the requested feet or floor block, falling back to a
/// reachable square directly beside it. Unknown blocks cannot carry a path.
pub fn plan(
    start: Block,
    goal: Block,
    block: impl Fn(Block) -> Option<u16>,
) -> Result<VecDeque<Step>, NoPath> {
    let mut search = Search::new(start, Some(goal));
    loop {
        if let Some(route) = search.advance(&block, |_| 0)? {
            return Ok(route);
        }
    }
}
