//! A runner and a pursuer. Use the stick to sprint. The pursuer can see
//! the runner's outline. Players who go down and late arrivals can watch.
//!
//! Grants: messages, positions, kits, sounds, screen, particles, condition,
//! visibility, combat, events, watching, world-view, items and rules.

use atoll_game_sdk::{
    Bar, BarColor, Ctx, Dust, Game, HostError, InputEvent, PlayerId, Restrictions, RoundOutcome,
    Sound, Status, TitleCard, Vec3, Weather, error_name, kits::Kit,
};

struct Chase {
    kit: Kit,
    live: bool,
}

const START: Vec3 = Vec3 {
    x: 0.5,
    y: -60.0,
    z: 0.5,
};

fn cue(ctx: &Ctx, player: PlayerId) -> Result<(), HostError> {
    let viewer = Some(player);
    ctx.sound(viewer, Sound::new("minecraft:block.note_block.pling"))?;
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
    ctx.particles(viewer, Dust::point(at, 8, 0x00ffff))
}

fn check(ctx: &Ctx, result: Result<(), HostError>) {
    if let Err(error) = result {
        ctx.log(error_name(error));
    }
}

impl Chase {
    fn enter(&self, ctx: &Ctx, player: PlayerId) {
        let mut players = ctx.players();
        if players.next() == Some(player) {
            check(ctx, ctx.side(player, 1));
            if let Err(error) = ctx.equip(player, &self.kit, &[]) {
                ctx.log(&format!("Kit unavailable {error:?}"));
                return;
            }
            check(ctx, ctx.lock_slot(player, 0, true));
            check(ctx, cue(ctx, player));
        } else if players.next() == Some(player) {
            check(ctx, ctx.side(player, 2));
        } else {
            check(ctx, ctx.watch(player, true));
        }
    }
}

impl Game for Chase {
    fn new(_: &Ctx) -> Result<Self, String> {
        let kit = Kit::parse("runner", "sprint=minecraft:stick@0").map_err(|e| format!("{e:?}"))?;
        Ok(Self { kit, live: false })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.live = true;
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
        if self.live {
            self.enter(ctx, player);
        }
    }

    fn input(&mut self, ctx: &Ctx, input: InputEvent) {
        match input {
            InputEvent::ItemUsed(used) => {
                check(ctx, ctx.send(used.player, "item used"));
                if used.slot == 0 && used.item == "minecraft:stick" {
                    check(ctx, ctx.item_cooldown(used.player, &used.item, 120));
                    check(ctx, ctx.effect(used.player, Status::Speed, 40, 2));
                    if let Some(other) = ctx.players().find(|&p| p != used.player) {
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
            InputEvent::Hit(hit) => check(ctx, ctx.send(hit.player, "hit")),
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

    fn round_ended(&mut self, _: &Ctx, _: RoundOutcome) {
        self.live = false;
    }
}

atoll_game_sdk::export_game!(Chase);
