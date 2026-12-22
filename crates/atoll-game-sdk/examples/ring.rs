//! Ring: a reference team elimination minigame, best of three.
//!
//! The players are balanced into red and blue, equipped with their team kit
//! and moved to their team base inside the ring. After a countdown the rule is
//! live: a player who leaves the ring zone or drops below the floor height is
//! out and waits at the spectator spot. The last team with players standing
//! wins the round. A round that reaches its time limit goes to the team with
//! more players standing, or to nobody on a tie. The first team to win a
//! majority of `rounds` wins the match, which is the host round whose result
//! is committed.
//!
//! Everything comes from the game definition (CMS settings): `ring`
//! (`x1 y1 z1 x2 y2 z2`), `floor` (a height), `base.red`, `base.blue` and
//! `spectate` (`x y z`), `rounds` (3), `countdown` ticks (40), `time_limit`
//! ticks per round (6000), the kits `kit.red` and `kit.blue`, and the texts
//! `text.team` (`{team}`), `text.ready` (`{round}`), `text.go` (`{round}`),
//! `text.out` (`{player}`), `text.round` (`{team}`, `{round}`) and
//! `text.win` (`{team}`). Statistics: `outs` per player who left the ring,
//! `rounds_won` per member of the team that won a round.
//! Capabilities: messages, teleport, kits, stats, results, positions.

use std::collections::BTreeSet;

use atoll_game_sdk::{
    Ctx, Game, PlayerId, RoundOutcome, Vec3,
    cooldowns::Countdown,
    error_name,
    kits::Kit,
    progress::{Outcome, add_stat},
    teams::Teams,
    zones::Zone,
};

const TEAMS: [&str; 2] = ["red", "blue"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    /// Between host rounds.
    Idle,
    /// Players are at their bases; the rule goes live when the countdown ends.
    Ready,
    /// The rule is live.
    Live,
}

struct Ring {
    teams: Teams,
    kits: Vec<Kit>,
    bases: Vec<Vec3>,
    spectate: Vec3,
    ring: Zone,
    floor: f64,
    rounds: u32,
    countdown: Countdown,
    clock: Countdown,
    phase: Phase,
    round: u32,
    wins: [u32; 2],
    out: BTreeSet<PlayerId>,
}

/// `{name}` placeholders replaced in a CMS text.
fn text(ctx: &Ctx, key: &str, default: &str, values: &[(&str, &str)]) -> String {
    let mut text = ctx.setting(key).unwrap_or(default).to_owned();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

fn position(spec: &str) -> Option<Vec3> {
    let values: Vec<f64> = spec
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    match values.as_slice() {
        [x, y, z] if values.iter().all(|v| v.is_finite()) => Some(Vec3 {
            x: *x,
            y: *y,
            z: *z,
        }),
        _ => None,
    }
}

impl Ring {
    fn team_index(&self, player: PlayerId) -> Option<usize> {
        let team = self.teams.team_of(player)?;
        TEAMS.iter().position(|name| *name == team)
    }

    /// Bring everyone back to their base and count down to the next round.
    fn ready(&mut self, ctx: &Ctx) {
        self.round += 1;
        self.out.clear();
        for (index, team) in TEAMS.iter().enumerate() {
            for player in self.teams.members(team) {
                let _ = ctx.teleport(player, self.bases[index]);
            }
        }
        let round = self.round.to_string();
        let _ = ctx.broadcast(&text(
            ctx,
            "text.ready",
            "round {round} starts soon",
            &[("round", &round)],
        ));
        self.countdown.reset();
        self.countdown.start(ctx.tick());
        self.phase = Phase::Ready;
    }

    fn standing(&self, ctx: &Ctx) -> [usize; 2] {
        let mut standing = [0; 2];
        for player in ctx.players().filter(|p| !self.out.contains(p)) {
            if let Some(index) = self.team_index(player) {
                standing[index] += 1;
            }
        }
        standing
    }

    fn round_won(&mut self, ctx: &Ctx, winner: Option<usize>) {
        let round = self.round.to_string();
        let label = winner.map_or("nobody", |index| TEAMS[index]);
        let _ = ctx.broadcast(&text(
            ctx,
            "text.round",
            "{team} wins round {round}",
            &[("team", label), ("round", &round)],
        ));
        if let Some(index) = winner {
            self.wins[index] += 1;
            for player in self.teams.members(TEAMS[index]) {
                if let Err(error) = add_stat(player, "rounds_won", 1) {
                    ctx.log(&format!("stat refused: {}", error_name(error)));
                }
            }
        }
        let majority = self.rounds / 2 + 1;
        let decided = self.wins.iter().position(|wins| *wins >= majority);
        if decided.is_some() || self.round >= self.rounds {
            let leader = match (self.wins[0], self.wins[1]) {
                (red, blue) if red > blue => Some(0),
                (red, blue) if blue > red => Some(1),
                _ => None,
            };
            self.conclude(ctx, decided.or(leader));
        } else {
            self.ready(ctx);
        }
    }

    fn conclude(&mut self, ctx: &Ctx, winner: Option<usize>) {
        self.phase = Phase::Idle;
        let label = winner.map_or("draw", |index| TEAMS[index]);
        let mut outcome = winner.map_or_else(Outcome::draw, |index| Outcome::winner(TEAMS[index]));
        for (index, team) in TEAMS.iter().enumerate() {
            let rank = if winner.is_none_or(|w| w == index) {
                1
            } else {
                2
            };
            let score = i32::try_from(self.wins[index]).unwrap_or(i32::MAX);
            for player in self.teams.members(team) {
                outcome = outcome.place(player, rank, score);
            }
        }
        let outcome = outcome.summary(&format!(
            "{label} won {}-{}",
            self.wins[0].max(self.wins[1]),
            self.wins[0].min(self.wins[1])
        ));
        if let Err(error) = outcome.commit() {
            ctx.log(&format!("result refused: {}", error_name(error)));
        }
        let _ = ctx.broadcast(&text(
            ctx,
            "text.win",
            "{team} wins the match",
            &[("team", label)],
        ));
        if let Err(error) = ctx.finish_round() {
            ctx.log(&format!("finish refused: {}", error_name(error)));
        }
    }
}

impl Game for Ring {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        let ring = ctx
            .setting("ring")
            .and_then(Zone::parse)
            .ok_or("setting ring needs x1 y1 z1 x2 y2 z2")?;
        let mut kits = Vec::new();
        let mut bases = Vec::new();
        for team in TEAMS {
            let spec = ctx
                .setting(&format!("kit.{team}"))
                .ok_or(format!("missing kit.{team}"))?;
            kits.push(Kit::parse(team, spec).map_err(|error| format!("kit.{team}: {error:?}"))?);
            let base = ctx
                .setting(&format!("base.{team}"))
                .and_then(position)
                .ok_or(format!("base.{team} needs x y z"))?;
            if !ring.contains(&base) {
                return Err(format!("base.{team} lies outside the ring"));
            }
            bases.push(base);
        }
        let spectate = ctx
            .setting("spectate")
            .and_then(position)
            .ok_or("spectate needs x y z")?;
        let floor: f64 = ctx
            .setting("floor")
            .and_then(|value| value.parse().ok())
            .ok_or("floor needs a height")?;
        let rounds: u32 = ctx.setting_or("rounds", 3);
        if rounds == 0 {
            return Err("rounds must be at least 1".into());
        }
        Ok(Self {
            teams: Teams::new(&TEAMS, 8),
            kits,
            bases,
            spectate,
            ring,
            floor,
            rounds,
            countdown: Countdown::new(ctx.setting_or("countdown", 40)),
            clock: Countdown::new(ctx.setting_or("time_limit", 6000)),
            phase: Phase::Idle,
            round: 0,
            wins: [0; 2],
            out: BTreeSet::new(),
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.round = 0;
        self.wins = [0; 2];
        let parties: Vec<Vec<PlayerId>> = ctx.players().map(|player| vec![player]).collect();
        if let Err(overflow) = self.teams.balance(&parties, ctx.rng().next_u64()) {
            ctx.log(&format!(
                "{} players without a team",
                overflow.parties.len()
            ));
        }
        for (index, team) in TEAMS.iter().enumerate() {
            for player in self.teams.members(team) {
                if let Err(error) = self.kits[index].equip(player, &[]) {
                    ctx.log(&format!("kit refused: {error:?}"));
                }
                let _ = ctx.send(
                    player,
                    &text(ctx, "text.team", "team {team}", &[("team", *team)]),
                );
            }
        }
        self.ready(ctx);
    }

    fn player_left(&mut self, _ctx: &Ctx, player: PlayerId) {
        self.teams.leave(player);
        self.out.remove(&player);
    }

    fn tick(&mut self, ctx: &Ctx) {
        match self.phase {
            Phase::Idle => {}
            Phase::Ready => {
                if self.countdown.expired(ctx.tick()) {
                    self.clock.reset();
                    self.clock.start(ctx.tick());
                    self.phase = Phase::Live;
                    let round = self.round.to_string();
                    let _ = ctx.broadcast(&text(
                        ctx,
                        "text.go",
                        "round {round}: go",
                        &[("round", &round)],
                    ));
                }
            }
            Phase::Live => {
                let leaving: Vec<PlayerId> = ctx
                    .players()
                    .filter(|player| {
                        self.team_index(*player).is_some() && !self.out.contains(player)
                    })
                    .filter(|player| {
                        ctx.position(*player)
                            .is_ok_and(|at| at.y < self.floor || !self.ring.contains(&at))
                    })
                    .collect();
                for player in leaving {
                    self.out.insert(player);
                    if let Err(error) = add_stat(player, "outs", 1) {
                        ctx.log(&format!("stat refused: {}", error_name(error)));
                    }
                    let _ = ctx.teleport(player, self.spectate);
                    let name = ctx.name(player).unwrap_or("a player").to_owned();
                    let _ = ctx.broadcast(&text(
                        ctx,
                        "text.out",
                        "{player} is out",
                        &[("player", &name)],
                    ));
                }
                let standing = self.standing(ctx);
                match standing {
                    [0, 0] => self.round_won(ctx, None),
                    [_, 0] => self.round_won(ctx, Some(0)),
                    [0, _] => self.round_won(ctx, Some(1)),
                    [red, blue] if self.clock.expired(ctx.tick()) => {
                        let winner = match red.cmp(&blue) {
                            std::cmp::Ordering::Greater => Some(0),
                            std::cmp::Ordering::Less => Some(1),
                            std::cmp::Ordering::Equal => None,
                        };
                        self.round_won(ctx, winner);
                    }
                    _ => {}
                }
            }
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, outcome: RoundOutcome) {
        self.phase = Phase::Idle;
        if outcome == RoundOutcome::Aborted {
            ctx.log("round aborted");
        }
    }
}

atoll_game_sdk::export_game!(Ring);
