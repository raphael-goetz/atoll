//! Capture: a reference team minigame. Hold the hill to score for your team.
//!
//! At round start the players are balanced into red and blue, equipped with
//! their team kit and moved to their team base. Every player standing in the
//! hill zone scores one point for their team, at most once per `interval`
//! ticks (a cooldown). The first team to reach `target` points wins; when the
//! time limit runs out the leading team wins, or the round is a draw. Each
//! point is a `captures` statistic and the result is committed through the
//! host.
//!
//! Everything comes from the game definition (CMS settings), nothing is
//! hard-coded: `zone`, `base.red`, `base.blue` (`x y z`), `target` (3),
//! `interval` ticks (10), `time_limit` ticks (2400), the kits `kit.red` and
//! `kit.blue`, and the texts `text.team` (`{team}`), `text.point`
//! (`{team}`, `{points}`) and `text.win` (`{team}`).
//! Capabilities: messages, teleport, scores, kits, stats, results, positions.

use atoll_game_sdk::{
    Ctx, Game, PlayerId, RoundOutcome, Vec3,
    cooldowns::{Cooldowns, Countdown},
    error_name,
    kits::Kit,
    objectives::Objective,
    progress::{Outcome, add_stat},
    teams::Teams,
    zones::Zone,
};

const TEAMS: [&str; 2] = ["red", "blue"];

struct Capture {
    teams: Teams,
    kits: Vec<Kit>,
    bases: Vec<Vec3>,
    zone: Zone,
    points: Objective,
    cooldowns: Cooldowns,
    clock: Countdown,
    interval: u64,
    live: bool,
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
        [x, y, z] => Some(Vec3 {
            x: *x,
            y: *y,
            z: *z,
        }),
        _ => None,
    }
}

impl Capture {
    fn conclude(&mut self, ctx: &Ctx, winner: Option<&str>) {
        self.live = false;
        let outcome = winner.map_or_else(Outcome::draw, Outcome::team);
        let label = winner.unwrap_or("draw");
        let outcome = outcome
            .ranked(&self.points.ranking())
            .summary(&format!("captured by {label}"));
        if let Err(error) = outcome.commit() {
            ctx.log(&format!("result refused: {}", error_name(error)));
        }
        let _ = ctx.broadcast(&text(ctx, "text.win", "{team} wins", &[("team", label)]));
        if let Err(error) = ctx.finish_round() {
            ctx.log(&format!("finish refused: {}", error_name(error)));
        }
    }

    fn score(&mut self, ctx: &Ctx, player: PlayerId) {
        if self
            .cooldowns
            .try_use(ctx.tick(), player, "capture", self.interval)
            .is_err()
        {
            return;
        }
        let Some(team) = self.teams.team_of(player).map(str::to_owned) else {
            return;
        };
        if let Err(error) = self.points.add(player, 1) {
            ctx.log(&format!("score refused: {}", error_name(error)));
            return;
        }
        if let Err(error) = add_stat(player, "captures", 1) {
            ctx.log(&format!("stat refused: {}", error_name(error)));
        }
        let total = self.points.team_total(&self.teams, &team);
        let _ = ctx.broadcast(&text(
            ctx,
            "text.point",
            "{team} {points}",
            &[("team", &team), ("points", &total.to_string())],
        ));
        if self.points.target().is_some_and(|target| total >= target) {
            self.conclude(ctx, Some(&team));
        }
    }
}

impl Game for Capture {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        let zone = ctx
            .setting("zone")
            .and_then(Zone::parse)
            .ok_or("setting zone needs x1 y1 z1 x2 y2 z2")?;
        let mut kits = Vec::new();
        let mut bases = Vec::new();
        for team in TEAMS {
            let spec = ctx
                .setting(&format!("kit.{team}"))
                .ok_or(format!("missing kit.{team}"))?;
            kits.push(Kit::parse(team, spec).map_err(|error| format!("kit.{team}: {error:?}"))?);
            bases.push(
                ctx.setting(&format!("base.{team}"))
                    .and_then(position)
                    .ok_or(format!("base.{team} needs x y z"))?,
            );
        }
        Ok(Self {
            teams: Teams::new(&TEAMS, 8),
            kits,
            bases,
            zone,
            points: Objective::new("points").with_target(ctx.setting_or("target", 3)),
            cooldowns: Cooldowns::new(),
            clock: Countdown::new(ctx.setting_or("time_limit", 2400)),
            interval: ctx.setting_or("interval", 10),
            live: false,
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.points.reset();
        self.cooldowns.clear();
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
                let _ = ctx.teleport(player, self.bases[index]);
                let _ = ctx.send(
                    player,
                    &text(ctx, "text.team", "team {team}", &[("team", *team)]),
                );
            }
        }
        self.clock.reset();
        self.clock.start(ctx.tick());
        self.live = true;
    }

    fn player_left(&mut self, _ctx: &Ctx, player: PlayerId) {
        self.teams.leave(player);
        self.points.remove(player);
        self.cooldowns.clear_player(player);
    }

    fn tick(&mut self, ctx: &Ctx) {
        if !self.live {
            return;
        }
        if self.clock.expired(ctx.tick()) {
            let leader = self.points.leading_team(&self.teams).map(str::to_owned);
            self.conclude(ctx, leader.as_deref());
            return;
        }
        let holding: Vec<PlayerId> = ctx
            .players()
            .filter(|player| {
                ctx.position(*player)
                    .is_ok_and(|at| self.zone.contains(&at))
            })
            .collect();
        for player in holding {
            if self.live {
                self.score(ctx, player);
            }
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, outcome: RoundOutcome) {
        self.live = false;
        if outcome == RoundOutcome::Aborted {
            ctx.log("round aborted");
        }
    }
}

atoll_game_sdk::export_game!(Capture);
