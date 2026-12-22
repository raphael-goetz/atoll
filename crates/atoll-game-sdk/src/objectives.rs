//! Objectives: per-player scores with an optional target, rankings with
//! ties and win conditions that allow draws.
//!
//! Scores are mirrored to the host (capability `scores`) on every change, so
//! scoreboards and results see the same values as the game.

use std::collections::BTreeMap;

use crate::{HostError, PlayerId, scores, teams::Teams};

/// What a score change did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// The new score, below the target or without one.
    Scored(i32),
    /// The new score reached the target.
    Reached(i32),
}

/// Who leads an objective.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Standing {
    /// Nobody has a score.
    Empty,
    /// One player leads alone.
    Leader(PlayerId),
    /// Several players share the top score.
    Tied(Vec<PlayerId>),
}

/// A player's place in a ranking. Equal scores share a rank (1, 1, 3).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rank {
    /// Player handle.
    pub player: PlayerId,
    /// 1 is first.
    pub rank: u32,
    /// Score.
    pub score: i32,
}

/// One objective of a match.
#[derive(Clone, Debug)]
pub struct Objective {
    name: String,
    target: Option<i32>,
    scores: BTreeMap<PlayerId, i32>,
}

impl Objective {
    /// An objective named with 1 to 16 lowercase letters, digits or `_`.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            target: None,
            scores: BTreeMap::new(),
        }
    }

    /// The score at which [`Progress::Reached`] is reported.
    pub fn with_target(mut self, target: i32) -> Self {
        self.target = Some(target);
        self
    }

    /// Objective name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Target score, if any.
    pub fn target(&self) -> Option<i32> {
        self.target
    }

    /// A player's score, zero if none.
    pub fn score(&self, player: PlayerId) -> i32 {
        self.scores.get(&player).copied().unwrap_or(0)
    }

    /// Change a score in the game only. [`Objective::add`] also tells the host.
    pub fn record(&mut self, player: PlayerId, delta: i32) -> Progress {
        let score = self.scores.entry(player).or_insert(0);
        *score = score.saturating_add(delta);
        match self.target {
            Some(target) if *score >= target => Progress::Reached(*score),
            _ => Progress::Scored(*score),
        }
    }

    /// Add to a player's score and mirror it to the host. On a host error the
    /// game's value is unchanged.
    pub fn add(&mut self, player: PlayerId, delta: i32) -> Result<Progress, HostError> {
        let value = self.score(player).saturating_add(delta);
        scores::set_score(&self.name, player, value)?;
        Ok(self.record(player, delta))
    }

    /// Forget a player, for example when they leave.
    pub fn remove(&mut self, player: PlayerId) {
        self.scores.remove(&player);
    }

    /// Forget every score, for example at round start.
    pub fn reset(&mut self) {
        self.scores.clear();
    }

    /// Who leads.
    pub fn standing(&self) -> Standing {
        let Some(top) = self.scores.values().max().copied() else {
            return Standing::Empty;
        };
        let leaders: Vec<PlayerId> = self
            .scores
            .iter()
            .filter(|(_, score)| **score == top)
            .map(|(player, _)| *player)
            .collect();
        match leaders.as_slice() {
            [one] => Standing::Leader(*one),
            _ => Standing::Tied(leaders),
        }
    }

    /// Every scored player, best first; ties share a rank and are ordered by handle.
    pub fn ranking(&self) -> Vec<Rank> {
        let mut sorted: Vec<(PlayerId, i32)> = self.scores.iter().map(|(p, s)| (*p, *s)).collect();
        sorted.sort_by_key(|(player, score)| (std::cmp::Reverse(*score), *player));
        let mut ranks = Vec::with_capacity(sorted.len());
        for (index, (player, score)) in sorted.iter().enumerate() {
            let rank = match ranks.last() {
                Some(Rank {
                    score: last, rank, ..
                }) if last == score => *rank,
                _ => u32::try_from(index + 1).unwrap_or(u32::MAX),
            };
            ranks.push(Rank {
                player: *player,
                rank,
                score: *score,
            });
        }
        ranks
    }

    /// Sum of the scores of a team's members.
    pub fn team_total(&self, teams: &Teams, team: &str) -> i32 {
        teams
            .members(team)
            .into_iter()
            .fold(0_i32, |sum, player| sum.saturating_add(self.score(player)))
    }

    /// The team with the highest total, or none on a tie or without teams.
    pub fn leading_team<'t>(&self, teams: &'t Teams) -> Option<&'t str> {
        let totals: Vec<(&str, i32)> = teams
            .names()
            .map(|team| (team, self.team_total(teams, team)))
            .collect();
        let top = totals.iter().map(|(_, total)| *total).max()?;
        let mut leaders = totals.iter().filter(|(_, total)| *total == top);
        match (leaders.next(), leaders.next()) {
            (Some((team, _)), None) => Some(team),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_ties_and_rankings() {
        let mut points = Objective::new("points").with_target(3);
        assert_eq!(points.standing(), Standing::Empty);
        assert_eq!(points.record(1, 2), Progress::Scored(2));
        assert_eq!(points.record(2, 2), Progress::Scored(2));
        assert_eq!(points.record(3, 1), Progress::Scored(1));
        assert_eq!(points.standing(), Standing::Tied(vec![1, 2]));
        let ranks: Vec<(PlayerId, u32)> = points
            .ranking()
            .iter()
            .map(|r| (r.player, r.rank))
            .collect();
        assert_eq!(ranks, [(1, 1), (2, 1), (3, 3)]);
        assert_eq!(points.record(2, 1), Progress::Reached(3));
        assert_eq!(points.standing(), Standing::Leader(2));
        points.reset();
        assert_eq!(points.score(2), 0);
    }

    #[test]
    fn team_totals_decide_without_forcing_a_winner() {
        let mut teams = Teams::new(&["red", "blue"], 2);
        teams.join(1, "red").ok();
        teams.join(2, "blue").ok();
        let mut points = Objective::new("points");
        points.record(1, 1);
        points.record(2, 1);
        assert_eq!(points.leading_team(&teams), None);
        points.record(2, 1);
        assert_eq!(points.leading_team(&teams), Some("blue"));
        assert_eq!(points.team_total(&teams, "blue"), 2);
    }
}
