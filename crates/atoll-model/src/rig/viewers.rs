use std::collections::{BTreeMap, BTreeSet};

use atoll_types::PlayerId;

use super::RigError;

/// Opaque connection generation. Allocate a fresh handle on reconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewerId(pub u64);

/// World incarnation. Allocate a fresh handle on reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WorldId(pub u64);

/// Party handle resolved by the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartyId(pub u64);

/// Authoritative audience filter applied before any pose work or pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    /// All eligible viewers.
    Public,
    /// Sessions of this player only.
    Player(PlayerId),
    /// Current members of this party only.
    Party(PartyId),
}

impl Audience {
    /// Check the current membership, including revocation between ticks.
    pub fn includes(self, viewer: &Viewer) -> bool {
        match self {
            Self::Public => true,
            Self::Player(player) => viewer.player == player,
            Self::Party(party) => viewer.party == Some(party),
        }
    }
}

/// Current session state from the host, independent of any particular rig.
#[derive(Clone, Copy, Debug)]
pub struct Viewer {
    /// Connection generation.
    pub id: ViewerId,
    /// Authenticated identity.
    pub player: PlayerId,
    /// Current party membership.
    pub party: Option<PartyId>,
    /// World incarnation.
    pub world: WorldId,
    /// World position in blocks.
    pub position: [f64; 3],
}

fn chunk(block: f64) -> i32 {
    (block / 16.).floor() as i32
}

impl Viewer {
    fn cell(&self) -> ((WorldId, i32), i32) {
        (
            (self.world, chunk(self.position[0])),
            chunk(self.position[2]),
        )
    }
}

/// Sparse chunk index shared across actors. Queries visit only occupied
/// columns and rows within the horizontal bounds, then test 3D distance.
#[derive(Default, Debug)]
pub struct ViewerIndex {
    sessions: BTreeMap<ViewerId, Viewer>,
    columns: BTreeMap<(WorldId, i32), BTreeMap<i32, BTreeSet<ViewerId>>>,
}

impl ViewerIndex {
    /// Add a session or replace its position, world and membership.
    pub fn insert(&mut self, viewer: Viewer) -> Result<(), RigError> {
        if !viewer.position.into_iter().all(f64::is_finite) {
            return Err(RigError::Invalid("invalid viewer position"));
        }
        if let Some(old) = self.sessions.get_mut(&viewer.id)
            && old.cell() == viewer.cell()
        {
            *old = viewer;
            return Ok(());
        }
        self.remove(viewer.id);
        let (column, row) = viewer.cell();
        self.columns
            .entry(column)
            .or_default()
            .entry(row)
            .or_default()
            .insert(viewer.id);
        self.sessions.insert(viewer.id, viewer);
        Ok(())
    }

    /// Forget a disconnected session. Instances unpair it on their next plan.
    pub fn remove(&mut self, id: ViewerId) {
        let Some(viewer) = self.sessions.remove(&id) else {
            return;
        };
        let (column, row) = viewer.cell();
        if let Some(rows) = self.columns.get_mut(&column) {
            if let Some(cell) = rows.get_mut(&row) {
                cell.remove(&id);
                if cell.is_empty() {
                    rows.remove(&row);
                }
            }
            if rows.is_empty() {
                self.columns.remove(&column);
            }
        }
    }

    /// Whether any session in this world is within `radius` blocks. A host
    /// can skip pose sampling when this is false, before audience checks.
    pub fn any_within(&self, world: WorldId, position: [f64; 3], radius: f64) -> bool {
        self.nearby(world, position, radius).next().is_some()
    }

    pub(super) fn nearby(
        &self,
        world: WorldId,
        position: [f64; 3],
        radius: f64,
    ) -> impl Iterator<Item = (&Viewer, f64)> {
        let [x, _, z] = position;
        let xs = (world, chunk(x - radius))..=(world, chunk(x + radius));
        let zs = chunk(z - radius)..=chunk(z + radius);
        self.columns
            .range(xs)
            .flat_map(move |(_, rows)| rows.range(zs.clone()))
            .flat_map(|(_, cell)| cell)
            .filter_map(move |id| {
                let viewer = &self.sessions[id];
                let d2 = position
                    .into_iter()
                    .zip(viewer.position)
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum::<f64>();
                (d2 <= radius * radius).then_some((viewer, d2))
            })
    }
}
