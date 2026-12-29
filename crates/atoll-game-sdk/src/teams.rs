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
    /// For up to 16 incoming players and 16 teams, try other placements
    /// before reporting overflow. Larger groups use the first pass only.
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
        // Bound the search to the size of a managed match. Save the seats
        // left by manual assignments before the first pass.
        const LIMIT: usize = 16;
        let mut free = [0; LIMIT];
        for (i, &size) in sizes.iter().take(LIMIT).enumerate() {
            free[i] = (self.capacity[i] - size).min(LIMIT);
        }
        let mut overflow = Vec::new();
        for &party in &order {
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
            return Ok(());
        }
        let needed = order.iter().map(|party| party.len()).sum::<usize>();
        if sizes.len() <= LIMIT
            && needed <= LIMIT
            && needed <= free.iter().sum::<usize>()
            && self.fit(&order, &mut free[..sizes.len()])
        {
            return Ok(());
        }
        Err(Overflow { parties: overflow })
    }

    fn fit(&mut self, parties: &[&Vec<PlayerId>], free: &mut [usize]) -> bool {
        let Some((&party, rest)) = parties.split_first() else {
            return true;
        };
        for team in 0..free.len() {
            let room = free[team];
            // Teams with the same free space are interchangeable.
            if room < party.len() || free[..team].contains(&room) {
                continue;
            }
            free[team] -= party.len();
            if self.fit(rest, free) {
                // Only replace the first pass if everyone fits.
                self.members.extend(party.iter().map(|&p| (p, team)));
                return true;
            }
            free[team] = room;
        }
        false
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
    fn balance_can_put_both_trios_together_to_leave_room_for_three_pairs() {
        let parties = [
            vec![1, 2, 3],
            vec![4, 5, 6],
            vec![7, 8],
            vec![9, 10],
            vec![11, 12],
        ];
        let mut teams = Teams::new(&["red", "blue"], 6);
        teams.balance(&parties, 7).unwrap();
        for team in teams.names() {
            assert_eq!(teams.members(team).len(), 6);
        }
        for party in parties {
            let team = teams.team_of(party[0]);
            assert!(party.iter().all(|&player| teams.team_of(player) == team));
        }
    }

    #[test]
    fn an_impossible_split_preserves_manual_joins_and_the_first_pass() {
        let mut teams = Teams::new(&["red", "blue"], 4);
        teams.join(7, "red").unwrap();
        teams.join(8, "blue").unwrap();
        let pairs = [vec![1, 2], vec![3, 4], vec![5, 6]];
        let overflow = teams.balance(&pairs, 7).unwrap_err();
        assert_eq!(overflow.parties.len(), 1);
        assert_eq!(teams.team_of(7), Some("red"));
        assert_eq!(teams.team_of(8), Some("blue"));
        for pair in pairs {
            let team = teams.team_of(pair[0]);
            assert_eq!(team, teams.team_of(pair[1]));
            assert_eq!(team.is_none(), overflow.parties.contains(&pair));
        }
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
