//! Teams: manual selection, seeded balancing with indivisible parties,
//! capacities and friendly fire.

use std::collections::BTreeMap;

use crate::{PlayerId, Rng};

/// Why a team change was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TeamError {
    /// No team has this name.
    UnknownTeam,
    /// The team is at capacity.
    Full,
}

/// Players that did not fit when balancing. Everyone else was assigned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Overflow {
    /// Unplaced players, by party.
    pub parties: Vec<Vec<PlayerId>>,
}

/// The teams of a match and who is in which.
#[derive(Clone, Debug)]
pub struct Teams {
    names: Vec<String>,
    capacity: Vec<usize>,
    members: BTreeMap<PlayerId, usize>,
    friendly_fire: bool,
}

impl Teams {
    /// Teams with these names, each holding at most `capacity` players.
    /// Friendly fire is off.
    pub fn new<S: AsRef<str>>(names: &[S], capacity: usize) -> Self {
        Self {
            names: names.iter().map(|name| name.as_ref().to_owned()).collect(),
            capacity: vec![capacity; names.len()],
            members: BTreeMap::new(),
            friendly_fire: false,
        }
    }

    /// Allow or forbid damage between players of the same team.
    pub fn with_friendly_fire(mut self, allowed: bool) -> Self {
        self.friendly_fire = allowed;
        self
    }

    /// Team names in declaration order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    fn index(&self, team: &str) -> Result<usize, TeamError> {
        self.names
            .iter()
            .position(|name| name == team)
            .ok_or(TeamError::UnknownTeam)
    }

    fn size(&self, index: usize) -> usize {
        self.members.values().filter(|team| **team == index).count()
    }

    /// Put a player in a team, leaving their previous team.
    pub fn join(&mut self, player: PlayerId, team: &str) -> Result<(), TeamError> {
        let index = self.index(team)?;
        if self.members.get(&player) == Some(&index) {
            return Ok(());
        }
        if self.size(index) >= self.capacity[index] {
            return Err(TeamError::Full);
        }
        self.members.insert(player, index);
        Ok(())
    }

    /// Remove a player from their team.
    pub fn leave(&mut self, player: PlayerId) {
        self.members.remove(&player);
    }

    /// Remove every player from every team.
    pub fn clear(&mut self) {
        self.members.clear();
    }

    /// The team of a player.
    pub fn team_of(&self, player: PlayerId) -> Option<&str> {
        self.members
            .get(&player)
            .map(|index| self.names[*index].as_str())
    }

    /// Members of a team, by handle.
    pub fn members(&self, team: &str) -> Vec<PlayerId> {
        let Ok(index) = self.index(team) else {
            return Vec::new();
        };
        self.members
            .iter()
            .filter(|(_, member)| **member == index)
            .map(|(player, _)| *player)
            .collect()
    }

    /// Whether `attacker` may damage `victim`: always across teams, within a
    /// team only with friendly fire, never against oneself.
    pub fn can_damage(&self, attacker: PlayerId, victim: PlayerId) -> bool {
        if attacker == victim {
            return false;
        }
        match (self.members.get(&attacker), self.members.get(&victim)) {
            (Some(a), Some(b)) if a == b => self.friendly_fire,
            _ => true,
        }
    }

    /// Teams with at least one member for whom `alive` holds, in declaration order.
    pub fn standing(&self, alive: impl Fn(PlayerId) -> bool) -> Vec<&str> {
        self.names
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.members
                    .iter()
                    .any(|(player, team)| team == index && alive(*player))
            })
            .map(|(_, name)| name.as_str())
            .collect()
    }

    /// Assign parties to teams. A party (one or more players) is never split.
    /// Parties are shuffled with `seed`, then placed largest first into the
    /// emptiest team that has room, ties going to the earlier team, so equal
    /// inputs give equal teams. Players already in a team are reassigned.
    pub fn balance(&mut self, parties: &[Vec<PlayerId>], seed: u64) -> Result<(), Overflow> {
        for player in parties.iter().flatten() {
            self.members.remove(player);
        }
        let mut order: Vec<&Vec<PlayerId>> =
            parties.iter().filter(|party| !party.is_empty()).collect();
        Rng::new(seed).shuffle(&mut order);
        // Stable sort keeps the shuffled order among equal sizes.
        order.sort_by_key(|party| std::cmp::Reverse(party.len()));
        let mut sizes: Vec<usize> = (0..self.names.len()).map(|i| self.size(i)).collect();
        let mut overflow = Vec::new();
        for party in order {
            let target = (0..sizes.len())
                .filter(|team| sizes[*team] + party.len() <= self.capacity[*team])
                .min_by_key(|team| (sizes[*team], *team));
            match target {
                Some(team) => {
                    sizes[team] += party.len();
                    for player in party {
                        self.members.insert(*player, team);
                    }
                }
                None => overflow.push(party.clone()),
            }
        }
        if overflow.is_empty() {
            Ok(())
        } else {
            Err(Overflow { parties: overflow })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balancing_is_seeded_even_and_keeps_parties_together() {
        let parties = vec![vec![1, 2], vec![3], vec![4], vec![5], vec![6]];
        let mut teams = Teams::new(&["red", "blue"], 3);
        assert_eq!(teams.balance(&parties, 7), Ok(()));
        assert_eq!(teams.members("red").len(), 3);
        assert_eq!(teams.members("blue").len(), 3);
        assert_eq!(teams.team_of(1), teams.team_of(2));
        let mut again = Teams::new(&["red", "blue"], 3);
        assert_eq!(again.balance(&parties, 7), Ok(()));
        assert_eq!(teams.members("red"), again.members("red"));
    }

    #[test]
    fn an_oversize_party_overflows_explicitly() {
        let mut teams = Teams::new(&["red", "blue"], 2);
        let result = teams.balance(&[vec![1, 2, 3], vec![4]], 1);
        assert_eq!(
            result,
            Err(Overflow {
                parties: vec![vec![1, 2, 3]]
            })
        );
        assert_eq!(teams.team_of(4), Some("red"));
    }

    #[test]
    fn manual_joins_respect_capacity_and_friendly_fire() {
        let mut teams = Teams::new(&["red", "blue"], 1);
        assert_eq!(teams.join(1, "red"), Ok(()));
        assert_eq!(teams.join(2, "red"), Err(TeamError::Full));
        assert_eq!(teams.join(2, "green"), Err(TeamError::UnknownTeam));
        assert_eq!(teams.join(2, "blue"), Ok(()));
        assert!(teams.can_damage(1, 2));
        assert!(!teams.can_damage(1, 1));
        teams.leave(2);
        assert_eq!(teams.join(1, "blue"), Ok(()));
        assert_eq!(teams.team_of(1), Some("blue"));
        assert_eq!(teams.join(3, "red"), Ok(()));
        assert_eq!(teams.standing(|player| player == 3), ["red"]);
        let mut same = Teams::new(&["red"], 2);
        same.join(1, "red").ok();
        same.join(2, "red").ok();
        assert!(!same.can_damage(1, 2));
        assert!(same.with_friendly_fire(true).can_damage(1, 2));
    }
}
