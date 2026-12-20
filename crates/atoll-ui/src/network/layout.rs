//! Top-to-bottom longest-path layering. Geometry depends on identity and
//! connectivity, never on a changing status, label or traffic count.

use super::{InstanceRole, PlayerFlow, TopologyNode};
use std::collections::{BTreeMap, VecDeque};

pub(super) const WIDTH: usize = 228;
pub(super) const HEIGHT: usize = 92;
const PITCH: usize = WIDTH + 24;
const MARGIN: usize = 24;
const GAP: usize = 88;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Station {
    pub node: TopologyNode,
    layer: usize,
    pub x: usize,
    pub y: usize,
    pub incoming: Vec<usize>,
    pub outgoing: BTreeMap<usize, u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub stations: Vec<Station>,
    pub width: usize,
    pub height: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Problem {
    InvalidId,
    MissingEndpoint,
    DuplicateRoute,
    Cycle,
}

impl Problem {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::InvalidId => "Give every instance a distinct, non-empty ID.",
            Self::MissingEndpoint => "A route points to an instance outside this snapshot.",
            Self::DuplicateRoute => "Combine repeated routes between the same two instances.",
            Self::Cycle => {
                "A routing cycle prevents the diagram from loading. Check the routes in the table."
            }
        }
    }
}

impl Layout {
    pub(super) fn build(nodes: &[TopologyNode], flows: &[PlayerFlow]) -> Result<Self, Problem> {
        let mut ids = BTreeMap::new();
        let mut ranks = Vec::with_capacity(nodes.len());
        for (i, node) in nodes.iter().enumerate() {
            if node.id.trim().is_empty() || ids.insert(&node.id, i).is_some() {
                return Err(Problem::InvalidId);
            }
            ranks.push(match node.role {
                InstanceRole::Proxy => 0,
                InstanceRole::Lobby | InstanceRole::Queue => 1,
                InstanceRole::Game | InstanceRole::Dev | InstanceRole::Build => 2,
            });
        }
        let mut pending = vec![0_usize; nodes.len()];
        let mut outgoing = vec![BTreeMap::new(); nodes.len()];
        for flow in flows {
            let from = *ids.get(&flow.from).ok_or(Problem::MissingEndpoint)?;
            let to = *ids.get(&flow.to).ok_or(Problem::MissingEndpoint)?;
            if outgoing[from].insert(to, flow.players).is_some() {
                return Err(Problem::DuplicateRoute);
            }
            pending[to] += 1;
        }
        // Kahn's algorithm also visits disconnected components. Every edge
        // raises its target's minimum rank, including hops within one role.
        let mut ready: VecDeque<_> = (0..nodes.len()).filter(|&i| pending[i] == 0).collect();
        while let Some(from) = ready.pop_front() {
            for &to in outgoing[from].keys() {
                ranks[to] = ranks[to].max(ranks[from] + 1);
                pending[to] -= 1;
                if pending[to] == 0 {
                    ready.push_back(to);
                }
            }
        }
        if pending.iter().any(|&count| count != 0) {
            return Err(Problem::Cycle);
        }

        // A stable reading order doubles as the keyboard traversal order.
        let mut order: Vec<_> = (0..nodes.len()).collect();
        order.sort_unstable_by_key(|&i| (ranks[i], nodes[i].role, &nodes[i].id));
        let mut index = vec![0; nodes.len()];
        let mut stations: Vec<_> = order
            .iter()
            .enumerate()
            .map(|(slot, &i)| {
                index[i] = slot;
                Station {
                    node: nodes[i].clone(),
                    layer: 0,
                    x: 0,
                    y: 0,
                    incoming: vec![],
                    outgoing: BTreeMap::new(),
                }
            })
            .collect();
        for (slot, &i) in order.iter().enumerate() {
            for (&to, &players) in &outgoing[i] {
                stations[slot].outgoing.insert(index[to], players);
                stations[index[to]].incoming.push(slot);
            }
        }
        let layers = order.chunk_by(|&a, &b| ranks[a] == ranks[b]);
        let across = layers.clone().map(<[_]>::len).max().unwrap_or_default();
        let width = across * PITCH + 2 * MARGIN - (PITCH - WIDTH);
        let mut y = MARGIN;
        let mut start = 0;
        for (number, layer) in layers.enumerate() {
            if start != 0 {
                // Reserve a label lane for each additional incoming route.
                let incoming = layer
                    .iter()
                    .map(|&i| stations[index[i]].incoming.len())
                    .max()
                    .unwrap_or_default();
                y += GAP + 28 * incoming.saturating_sub(1);
            }
            let left = MARGIN + (across - layer.len()) * PITCH / 2;
            for (column, station) in stations[start..start + layer.len()].iter_mut().enumerate() {
                station.layer = number;
                station.x = left + column * PITCH;
                station.y = y;
            }
            start += layer.len();
            y += HEIGHT;
        }
        Ok(Self {
            stations,
            width,
            height: y + MARGIN,
        })
    }

    pub(super) fn neighbor(&self, index: usize, key: dioxus::prelude::Key) -> Option<usize> {
        use dioxus::prelude::Key;
        let current = self.stations.get(index)?;
        let distance = |&&i: &&usize| self.stations[i].x.abs_diff(current.x);
        match key {
            Key::ArrowUp => current.incoming.iter().min_by_key(distance).copied(),
            Key::ArrowDown => current.outgoing.keys().min_by_key(distance).copied(),
            Key::ArrowLeft => index.checked_sub(1),
            Key::ArrowRight => (index + 1 < self.stations.len()).then_some(index + 1),
            Key::Home => Some(0),
            Key::End => self.stations.len().checked_sub(1),
            _ => None,
        }
    }

    /// The last straight segment owns the count and arrow. Long edges take
    /// the left gutter so a skipped row cannot obscure a route.
    pub(super) fn route(&self, to: usize, slot: usize) -> Route {
        let target = &self.stations[to];
        let source = &self.stations[target.incoming[slot]];
        let x1 = source.x + WIDTH / 2;
        let y1 = source.y + HEIGHT;
        let x2 = target.x + WIDTH * (slot + 1) / (target.incoming.len() + 1);
        let y2 = target.y;
        let label_y = y2 - 32 - slot * 28;
        let bend = label_y - 12;
        let path = if target.layer > source.layer + 1 {
            format!("M{x1} {y1} V{} H12 V{bend} H{x2} V{y2}", y1 + 16)
        } else {
            let mid = (y1 + bend) / 2;
            format!("M{x1} {y1} C{x1} {mid} {x2} {mid} {x2} {bend} V{y2}")
        };
        Route {
            path,
            x: x2,
            y: y2,
            label_y,
            players: source.outgoing[&to],
        }
    }
}

pub(super) struct Route {
    pub path: String,
    pub x: usize,
    pub y: usize,
    pub label_y: usize,
    pub players: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Status;
    use dioxus::prelude::Key;

    fn nodes(n: usize) -> Vec<TopologyNode> {
        (0..n)
            .map(|i| TopologyNode {
                id: format!("replica-{i:02}"),
                label: format!("Replica {i}"),
                role: match i {
                    0 => InstanceRole::Proxy,
                    1 => InstanceRole::Lobby,
                    2 => InstanceRole::Queue,
                    _ => InstanceRole::Game,
                },
                status: Status::Healthy,
            })
            .collect()
    }

    fn edge(from: usize, to: usize) -> PlayerFlow {
        PlayerFlow {
            from: format!("replica-{from:02}"),
            to: format!("replica-{to:02}"),
            players: 12,
        }
    }

    fn verify(n: usize, mut flows: Vec<PlayerFlow>) -> Layout {
        let mut input = nodes(n);
        let graph = Layout::build(&input, &flows).unwrap();
        input.reverse();
        flows.reverse();
        assert_eq!(Layout::build(&input, &flows).unwrap(), graph);
        assert_eq!(graph.stations.len(), n);
        for (i, a) in graph.stations.iter().enumerate() {
            assert!(a.x + WIDTH <= graph.width && a.y + HEIGHT <= graph.height);
            for b in &graph.stations[i + 1..] {
                assert!(a.x.abs_diff(b.x) >= WIDTH || a.y.abs_diff(b.y) >= HEIGHT);
            }
            for &next in a.outgoing.keys() {
                assert!(a.y + HEIGHT < graph.stations[next].y);
            }
        }
        graph
    }

    #[test]
    fn chain_and_same_role_hops() {
        let graph = verify(7, (0..6).map(|i| edge(i, i + 1)).collect());
        for i in 0..6 {
            assert_eq!(graph.neighbor(i, Key::ArrowDown), Some(i + 1));
            assert_eq!(graph.neighbor(i + 1, Key::ArrowUp), Some(i));
        }
    }

    #[test]
    fn fan_out_and_wide_networks_are_stable_and_disjoint() {
        let graph = verify(
            6,
            vec![edge(0, 1), edge(0, 2), edge(1, 3), edge(1, 4), edge(2, 5)],
        );
        assert_eq!(graph.stations[1].y, graph.stations[2].y);
        assert_eq!(graph.neighbor(2, Key::ArrowDown), Some(5));
        assert_eq!(graph.neighbor(1, Key::ArrowRight), Some(2));
        assert_eq!(graph.neighbor(2, Key::ArrowLeft), Some(1));
        assert_eq!(graph.neighbor(0, Key::ArrowUp), None);
        verify(60, (1..60).map(|i| edge(0, i)).collect());
    }

    #[test]
    fn fan_in_and_skipped_layers_leave_room_for_counts() {
        let graph = verify(5, vec![edge(0, 1), edge(1, 3), edge(2, 3), edge(0, 3)]);
        let routes: Vec<_> = (0..3).map(|i| graph.route(3, i)).collect();
        assert!(routes[0].path.contains("H12"));
        assert!(
            routes
                .windows(2)
                .all(|pair| pair[0].label_y - pair[1].label_y >= 28)
        );
    }

    #[test]
    fn invalid_snapshots_stop_including_a_cycle_in_a_disconnected_component() {
        let input = nodes(4);
        for (flows, problem) in [
            (vec![edge(0, 1), edge(2, 3), edge(3, 2)], Problem::Cycle),
            (vec![edge(1, 1)], Problem::Cycle),
            (vec![edge(0, 9)], Problem::MissingEndpoint),
            (vec![edge(0, 1), edge(0, 1)], Problem::DuplicateRoute),
        ] {
            assert_eq!(Layout::build(&input, &flows), Err(problem));
        }
        assert_eq!(
            Layout::build(&[input[0].clone(), input[0].clone()], &[]),
            Err(Problem::InvalidId)
        );
    }
}
