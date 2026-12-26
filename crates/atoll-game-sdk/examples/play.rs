//! A runner and a pursuer. Use the stick to sprint. The pursuer can see
//! the runner's outline. Players who go down and late arrivals can watch.
//! At `round_ticks` (default 1200) the pursuer wins if they tagged the
//! runner at least once. Otherwise the round ends without a winner.
//!
//! Grants: messages, positions, kits, results, sounds, screen, particles, condition,
//! visibility, combat, events, watching, world-view, items, props and rules.

use atoll_game_sdk::{
    Bar, BarColor, Ctx, Dust, Game, HostError, InputEvent, PlayerId, Prop, Restrictions,
    RoundOutcome, Sound, Status, TitleCard, Vec3, Weather, error_name, kits::Kit,
    progress::Outcome,
};

struct Chase {
    kit: Kit,
    remaining: Option<u64>,
    runner: Option<PlayerId>,
    pursuer: Option<PlayerId>,
    tagged: bool,
}

const START: Vec3 = Vec3 {
    x: 0.5,
    y: -60.0,
    z: 0.5,
};

fn cue(ctx: &Ctx, player: PlayerId) -> Result<(), HostError> {
    let viewer = Some(player);
    ctx.sound(viewer, Sound::new("minecraft:block.note_block.pling"))?;
    if let Some(extra) = ctx.setting("start_sound") {
        ctx.sound(viewer, Sound::new(extra))?;
    }
    ctx.title(
        viewer,
        Some(TitleCard {
            text: "Run!".into(),
            subtitle: "Use the stick to sprint".into(),
            fade_in: 5,
            stay: 40,
            fade_out: 5,
        }),
    )?;
    ctx.boss_bar(
        viewer,
        0,
        Some(Bar {
            text: "Sprint".into(),
            color: BarColor::Blue,
            progress: 1.0,
        }),
    )?;
    let at = ctx.position(player).unwrap_or(START);
    let above = Vec3 { y: at.y + 1., ..at };
    let mut lantern = Prop::new("minecraft:lantern", above);
    lantern.full_bright = true;
    ctx.show_prop(0, viewer, lantern)?;
    ctx.glide_prop(
        0,
        Vec3 {
            x: above.x + 4.,
            ..above
        },
        90.,
        0.,
        40,
    )?;
    ctx.particles(viewer, Dust::point(at, 8, 0x00ffff))
}

fn check(ctx: &Ctx, result: Result<(), HostError>) {
    if let Err(error) = result {
        ctx.log(error_name(error));
    }
}

impl Chase {
    fn enter(&mut self, ctx: &Ctx, player: PlayerId) {
        // Handles are never reused. Keep these seats reserved if either leaves.
        if self.runner.is_none() {
            self.runner = Some(player);
            check(ctx, ctx.side(player, 1));
            if let Err(error) = ctx.equip(player, &self.kit, &[]) {
                ctx.log(&format!("Kit unavailable {error:?}"));
                return;
            }
            check(ctx, ctx.lock_slot(player, 0, true));
            check(ctx, cue(ctx, player));
        } else if self.pursuer.is_none() {
            self.pursuer = Some(player);
            check(ctx, ctx.side(player, 2));
        } else {
            check(ctx, ctx.watch(player, true));
        }
    }
}

impl Game for Chase {
    fn new(_: &Ctx) -> Result<Self, String> {
        let kit = Kit::parse("runner", "sprint=minecraft:stick@0").map_err(|e| format!("{e:?}"))?;
        Ok(Self {
            kit,
            remaining: None,
            runner: None,
            pursuer: None,
            tagged: false,
        })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        ctx.log("Starting the chase");
        let duration = ctx.setting_or("round_ticks", 1200_u64).clamp(1, 12000);
        self.remaining = Some(duration);
        self.tagged = false;
        self.runner = None;
        self.pursuer = None;
        check(
            ctx,
            ctx.restrict(Restrictions {
                no_hunger: true,
                no_healing: true,
                no_drops: true,
                no_breaking: true,
                no_placing: true,
            }),
        );
        check(ctx, ctx.sky(18000, Weather::Thunder));
        check(ctx, ctx.intercept(true));
        for side in [1, 2] {
            check(ctx, ctx.allow_damage(side, side, false));
        }
        for player in ctx.players() {
            self.enter(ctx, player);
        }
    }

    fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
        if self.remaining.is_some() {
            self.enter(ctx, player);
        }
    }

    fn tick(&mut self, ctx: &Ctx) {
        // A replacement build starts with a fresh guest clock while the
        // host keeps its absolute ticks. Count only ticks of this round.
        let Some(remaining) = &mut self.remaining else {
            return;
        };
        *remaining = remaining.saturating_sub(1);
        if *remaining == 0 {
            let result = if self.tagged {
                Outcome::winner("pursuer")
            } else {
                Outcome::draw()
            };
            check(ctx, ctx.commit(result));
            check(ctx, ctx.finish_round());
        }
    }

    fn input(&mut self, ctx: &Ctx, input: InputEvent) {
        match input {
            InputEvent::ItemUsed(used) => {
                check(ctx, ctx.send(used.player, "item used"));
                if self.runner == Some(used.player)
                    && used.slot == 0
                    && used.item == "minecraft:stick"
                {
                    check(ctx, ctx.remove_prop(0));
                    check(ctx, ctx.item_cooldown(used.player, &used.item, 120));
                    check(ctx, ctx.effect(used.player, Status::Speed, 40, 2));
                    if let Some(other) = self.pursuer.filter(|&id| ctx.name(id).is_some()) {
                        check(ctx, ctx.glow(used.player, other, true));
                    }
                }
            }
            InputEvent::BlockUsed(used) => {
                check(ctx, ctx.send(used.player, "block used"));
                if let Ok(state) = ctx.block(used.pos) {
                    check(
                        ctx,
                        ctx.action_bar(Some(used.player), &format!("Block {state}")),
                    );
                }
            }
            InputEvent::Hit(hit) => {
                self.tagged |= Some(hit.player) == self.runner
                    && self.pursuer.is_some()
                    && hit.attacker == self.pursuer;
                check(ctx, ctx.send(hit.player, "hit"));
            }
            InputEvent::Down(down) => {
                check(ctx, ctx.send(down.player, "down"));
                check(ctx, ctx.watch(down.player, true));
            }
        }
    }

    // An operator can try a cue or change a player's role by display name.
    fn signal(&mut self, ctx: &Ctx, name: &str, target: &str) {
        let Some(player) = ctx
            .players()
            .find(|&p| target.is_empty() || ctx.name(p) == Some(target))
        else {
            return;
        };
        let result = match name {
            "hide" | "reveal" => ctx.hide(player, None, name == "hide"),
            "hold" | "release" => ctx.hold(player, name == "hold"),
            "watch" => ctx.watch(player, true),
            "revive" => ctx.revive(player, START),
            "cue" => cue(ctx, player),
            "finish" => ctx.finish_round(),
            _ => return,
        };
        check(ctx, result);
    }

    fn round_ended(&mut self, ctx: &Ctx, outcome: RoundOutcome) {
        self.remaining = None;
        if outcome == RoundOutcome::Finished {
            check(
                ctx,
                ctx.title(
                    None,
                    Some(TitleCard {
                        text: "Round over".into(),
                        subtitle: if self.tagged { "Tagged!" } else { "Time is up" }.into(),
                        fade_in: 5,
                        stay: 40,
                        fade_out: 5,
                    }),
                ),
            );
        }
    }
}

atoll_game_sdk::export_game!(Chase);
