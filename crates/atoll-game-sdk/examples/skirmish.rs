//! Skirmish: a team game that uses every part of the standard library.
//!
//! Two teams are balanced from the roster when a round starts and equipped
//! with their team kit. After warm-up, a hit scores a point if the teams
//! allow it and the attacker's cooldown is ready. The first team to reach
//! the target wins. When the time limit runs out, the leading
//! team wins or the round is a draw. Hits are counted as statistics and the
//! result is committed through the host.
//!
//! Settings (all optional): `target` points (3), `cooldown` ticks between hits
//! of one attacker (10), `warmup` ticks (2), `time_limit` ticks (1200), and the
//! kits `kit.red` and `kit.blue` in the format of [`atoll_game_sdk::kits`].
//! Capabilities: messages, timers, scores, kits, stats and results. Grant
//! `events` for live hits. A simulation can send the `hit` signal with
//! `<attacker> <victim>` (player handles) instead.

use atoll_game_sdk::{
    Ctx, Game, InputEvent, PlayerId, RoundOutcome,
    cooldowns::{Cooldowns, Countdown},
    error_name,
    kits::Kit,
    objectives::Objective,
    progress::{Outcome, add_stat},
    teams::Teams,
};

const TEAMS: [&str; 2] = ["red", "blue"];
const WARMUP: u32 = 1;
const DEFAULT_KIT: &str = "sword=minecraft:wooden_sword@0, food=minecraft:bread*4@8";

struct Skirmish {
    teams: Teams,
    kits: Vec<Kit>,
    points: Objective,
    cooldowns: Cooldowns,
    clock: Countdown,
    cooldown: u64,
    live: bool,
}

impl Skirmish {
    /// Commit the round's result and finish the round.
    fn conclude(&mut self, ctx: &Ctx, winner: Option<&str>, why: &str) {
        self.live = false;
        let outcome = match winner {
            Some(team) => Outcome::team(team),
            None => Outcome::draw(),
        };
        let outcome = outcome
            .ranked(&self.points.ranking())
            .summary(&format!("{why}: {}", winner.unwrap_or("draw")));
        let label = outcome.winning().unwrap_or("draw").to_owned();
        match outcome.commit() {
            Ok(()) => ctx.log(&format!("result {label}")),
            Err(error) => ctx.log(&format!("result refused: {}", error_name(error))),
        }
        if let Err(error) = ctx.finish_round() {
            ctx.log(&format!("finish refused: {}", error_name(error)));
        }
    }

    fn hit(&mut self, ctx: &Ctx, attacker: PlayerId, victim: PlayerId) {
        if !self.live {
            ctx.log("hit before the fight");
            return;
        }
        if ctx.name(attacker).is_none() || ctx.name(victim).is_none() {
            ctx.log("hit by or on a stranger");
            return;
        }
        if !self.teams.can_damage(attacker, victim) {
            ctx.log(&format!("friendly fire {attacker} on {victim} denied"));
            return;
        }
        if let Err(left) = self
            .cooldowns
            .try_use(ctx.tick(), attacker, "hit", self.cooldown)
        {
            ctx.log(&format!("cooldown {attacker} {left}"));
            return;
        }
        for (player, stat) in [(attacker, "hits"), (victim, "hits_taken")] {
            if let Err(error) = add_stat(player, stat, 1) {
                ctx.log(&format!("stat refused: {}", error_name(error)));
            }
        }
        match self.points.add(attacker, 1) {
            Ok(_) => {
                let team = self.teams.team_of(attacker).unwrap_or("none").to_owned();
                let total = self.points.team_total(&self.teams, &team);
                ctx.log(&format!("point {attacker} team {team} total {total}"));
                // The target counts for the team, not for one player.
                if self.points.target().is_some_and(|target| total >= target) {
                    self.conclude(ctx, Some(team.as_str()), "target");
                }
            }
            Err(error) => ctx.log(&format!("score refused: {}", error_name(error))),
        }
    }
}

impl Game for Skirmish {
    fn new(ctx: &Ctx) -> Result<Self, String> {
        let kits = TEAMS
            .iter()
            .map(|team| {
                let spec = ctx.setting(&format!("kit.{team}")).unwrap_or(DEFAULT_KIT);
                Kit::parse(team, spec).map_err(|error| format!("kit {team}: {error:?}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        ctx.log("created");
        Ok(Self {
            teams: Teams::new(&TEAMS, 8),
            kits,
            points: Objective::new("points").with_target(ctx.setting_or("target", 3)),
            cooldowns: Cooldowns::new(),
            clock: Countdown::new(ctx.setting_or("time_limit", 1200)),
            cooldown: ctx.setting_or("cooldown", 10),
            live: false,
        })
    }

    fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
        ctx.log(&format!("joined {player}"));
    }

    fn player_left(&mut self, ctx: &Ctx, player: PlayerId) {
        self.teams.leave(player);
        self.cooldowns.clear_player(player);
        self.points.remove(player);
        ctx.log(&format!("left {player}"));
    }

    fn round_started(&mut self, ctx: &Ctx) {
        ctx.log(&format!("round {} started", ctx.round()));
        self.points.reset();
        self.cooldowns.clear();
        let parties: Vec<Vec<PlayerId>> = ctx.players().map(|player| vec![player]).collect();
        let seed = ctx.rng().next_u64();
        if let Err(overflow) = self.teams.balance(&parties, seed) {
            ctx.log(&format!(
                "{} parties without a team",
                overflow.parties.len()
            ));
        }
        for (team, kit) in TEAMS.iter().zip(&self.kits) {
            let members = self.teams.members(team);
            ctx.log(&format!("team {team} {members:?}"));
            for player in members {
                if let Err(error) = kit.equip(player, &[]) {
                    ctx.log(&format!("kit refused: {error:?}"));
                }
            }
        }
        if let Err(error) = ctx.after(ctx.setting_or("warmup", 2), WARMUP) {
            ctx.log(&format!("timer refused: {}", error_name(error)));
        }
    }

    fn timer(&mut self, ctx: &Ctx, tag: u32) {
        if tag == WARMUP {
            self.live = true;
            self.clock.reset();
            self.clock.start(ctx.tick());
            ctx.log("fight");
            let _ = ctx.broadcast("Fight!");
        }
    }

    fn tick(&mut self, ctx: &Ctx) {
        if self.live && self.clock.expired(ctx.tick()) {
            let leader = self.points.leading_team(&self.teams).map(str::to_owned);
            self.conclude(ctx, leader.as_deref(), "time");
        }
    }

    fn input(&mut self, ctx: &Ctx, input: InputEvent) {
        if let InputEvent::Hit(hit) = input
            && let Some(attacker) = hit.attacker
        {
            self.hit(ctx, attacker, hit.player);
        }
    }

    fn signal(&mut self, ctx: &Ctx, name: &str, payload: &str) {
        let mut handles = payload.split_whitespace().map(str::parse::<PlayerId>);
        match (name, handles.next(), handles.next()) {
            ("hit", Some(Ok(attacker)), Some(Ok(victim))) => self.hit(ctx, attacker, victim),
            _ => ctx.log(&format!("ignored signal {name}")),
        }
    }

    fn round_ended(&mut self, ctx: &Ctx, outcome: RoundOutcome) {
        self.live = false;
        self.clock.reset();
        let outcome = match outcome {
            RoundOutcome::Finished => "finished",
            RoundOutcome::Aborted => "aborted",
        };
        ctx.log(&format!("round {} ended {outcome}", ctx.round()));
    }
}

atoll_game_sdk::export_game!(Skirmish);
