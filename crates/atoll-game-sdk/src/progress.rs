//! Statistics and the durable result of a round.
//!
//! The guest never writes progress. It reports statistic changes and one
//! result per round to the host (capabilities `stats` and `results`); the host
//! validates them against the roster and, when the round ends, stores the
//! result and the round's statistics together as one immutable record.

use crate::{
    HostError, PlayerId,
    bindings::atoll::game::{
        results::{self, Placement, RoundResult},
        stats,
    },
    objectives::Rank,
};

/// Add `delta` to a player's statistic (1 to 32 lowercase letters, digits or
/// `_`). Returns the player's new total in this match.
/// Only valid during a round, including its closing callback.
pub fn add_stat(player: PlayerId, stat: &str, delta: i64) -> Result<i64, HostError> {
    stats::add_stat(player, stat, delta)
}

/// The result of a round, built by the game and committed once.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    winner: Option<String>,
    team: bool,
    placements: Vec<Placement>,
    summary: String,
}

impl Outcome {
    /// A label that identifies a player if it matches a roster name.
    /// Use [`Self::team`] for a team or role that can share a player's name.
    pub fn winner(label: &str) -> Self {
        Self {
            winner: Some(label.to_owned()),
            team: false,
            placements: Vec::new(),
            summary: String::new(),
        }
    }

    /// A win for a named team, independent of individual player names.
    pub fn team(label: &str) -> Self {
        Self {
            team: true,
            ..Self::winner(label)
        }
    }

    /// A round without a winner: a draw, a timeout or no contest.
    pub fn draw() -> Self {
        Self {
            winner: None,
            team: false,
            placements: Vec::new(),
            summary: String::new(),
        }
    }

    /// Ask managed matchmaking to requeue a roster that fell below its
    /// minimum before play. Commit this without scores, then finish the
    /// round. The exact summary is reserved for this signal on the wire.
    pub fn failed_start() -> Self {
        Self::draw().summary("Could not start. Return players to the queue.")
    }

    /// Add a player's place.
    pub fn place(mut self, player: PlayerId, rank: u32, score: i32) -> Self {
        self.placements.push(Placement {
            player,
            rank,
            score,
        });
        self
    }

    /// Add every place of a ranking, for example [`crate::objectives::Objective::ranking`].
    pub fn ranked(mut self, ranking: &[Rank]) -> Self {
        for rank in ranking {
            self = self.place(rank.player, rank.rank, rank.score);
        }
        self
    }

    /// Set the human-readable summary.
    pub fn summary(mut self, summary: &str) -> Self {
        summary.clone_into(&mut self.summary);
        self
    }

    /// The winning label, if any.
    pub fn winning(&self) -> Option<&str> {
        self.winner.as_deref()
    }

    /// Commit as the result of the current round. The host accepts one result
    /// per round, from a current round only, and refuses players not in the
    /// match.
    pub fn commit(self) -> Result<(), HostError> {
        let result = RoundResult {
            winner: self.winner,
            placements: self.placements,
            summary: self.summary,
        };
        if self.team {
            results::commit_team(&result)
        } else {
            results::commit(&result)
        }
    }
}
