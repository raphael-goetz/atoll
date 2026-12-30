//! An author's native test can observe the complete round setup before a
//! single player connects to a server.

#![cfg(not(target_arch = "wasm32"))]

use atoll_game_sdk::{
    Bar, BarColor, Category, Ctx, Dust, Game, HostError, MatchInfo, Player, Prop, PropTransform,
    Restrictions, Sound, Status, TitleCard, Vec3, Vitality, Weather,
    play::{Action, MockGame},
};

struct Duel {
    started: Result<(), HostError>,
}

const HOME: Vec3 = Vec3 {
    x: 0.5,
    y: 64.0,
    z: 0.5,
};
const GATE: Vec3 = Vec3 { x: 4.5, ..HOME };

fn prepare(ctx: &Ctx) -> Result<(), HostError> {
    let mut players = ctx.players();
    let left = players.next().ok_or(HostError::InvalidHandle)?;
    let right = players.next().ok_or(HostError::InvalidHandle)?;
    ctx.side(left, 1)?;
    ctx.side(right, 2)?;
    ctx.allow_damage(2, 1, false)?;
    ctx.intercept(true)?;
    ctx.restrict(Restrictions {
        no_hunger: true,
        no_healing: false,
        no_drops: true,
        no_breaking: true,
        no_placing: false,
    })?;
    ctx.sky(18000, Weather::Rain)?;
    ctx.lightning(GATE)?;
    let mut prop = Prop::new("minecraft:lantern", HOME);
    prop.transform = PropTransform::Head;
    prop.full_bright = true;
    ctx.show_prop(31, Some(left), prop)?;
    ctx.glide_prop(31, GATE, 90., -15., 59)?;
    ctx.remove_prop(31)?;
    ctx.revive(left, HOME)?;
    ctx.hold(right, true)?;
    let hp = ctx.health(right)?;
    ctx.set_health(
        right,
        Vitality {
            maximum: hp.maximum + 4.0,
            ..hp
        },
    )?;
    ctx.heal(right, 4.0)?;
    ctx.effect(right, Status::Strength, 80, 2)?;
    ctx.hide(left, Some(right), true)?;
    ctx.glow(right, left, true)?;
    ctx.title(
        Some(left),
        Some(TitleCard {
            text: "Go".into(),
            subtitle: "Reach the gate".into(),
            fade_in: 4,
            stay: 60,
            fade_out: 4,
        }),
    )?;
    ctx.boss_bar(
        None,
        1,
        Some(Bar {
            text: "Gate".into(),
            color: BarColor::Purple,
            progress: 0.75,
        }),
    )?;
    ctx.particles(Some(left), Dust::point(HOME, 9, 0x123456).line_to(GATE))?;
    let mut bell = Sound::new("minecraft:block.bell.use").at(GATE);
    bell.channel = Category::Block;
    ctx.sound(None, bell)?;
    ctx.stop_sound(Some(right), None, Some(Category::Block))?;
    ctx.hold(right, false)?;
    ctx.leap(
        left,
        Vec3 {
            x: 0.,
            y: 1.,
            z: 0.,
        },
    )?;
    ctx.push(
        left,
        Vec3 {
            x: 1.0,
            y: 0.2,
            z: 0.0,
        },
    )
}

impl Game for Duel {
    fn new(_: &Ctx) -> Result<Self, String> {
        Ok(Self { started: Ok(()) })
    }

    fn round_started(&mut self, ctx: &Ctx) {
        self.started = prepare(ctx);
    }
}

#[test]
fn a_round_uses_the_health_snapshot_and_keeps_each_viewer_distinct() -> Result<(), String> {
    let mut game = MockGame::<Duel>::create(MatchInfo {
        match_id: 7,
        seed: 4,
        game: "duel".into(),
        version: "1".into(),
        settings: vec![],
    })?;
    for (id, name) in [(3, "Left"), (8, "Right")] {
        game.player_joined(Player {
            id,
            name: name.into(),
        });
    }
    game.mock().health.insert(
        8,
        Vitality {
            current: 13.0,
            maximum: 16.0,
        },
    );
    game.round_started(1);
    assert_eq!(game.game().started, Ok(()));
    let actions = game.mock().take();
    assert!(
        matches!(actions.as_slice(), [
            Action::Side(3, 1),
            Action::Side(8, 2),
            Action::AllowDamage(2, 1, false),
            Action::Intercept(true),
            Action::Restrict(Restrictions { no_hunger: true, no_placing: false, .. }),
            Action::Sky(18000, Weather::Rain),
            Action::Lightning(gate),
            Action::ShowProp(31, Some(3), Prop { full_bright: true, transform: PropTransform::Head, .. }),
            Action::GlideProp(31, end, 90., -15., 59),
            Action::RemoveProp(31),
            Action::Revive(3, home),
            Action::Hold(8, true),
            Action::SetHealth(8, hp),
            Action::Heal(8, amount),
            Action::Effect(8, Status::Strength, 80, 2),
            Action::Hide(3, Some(8), true),
            Action::Glow(8, 3, true),
            Action::Title(Some(3), Some(card)),
            Action::BossBar(None, 1, Some(bar)),
            Action::Particles(Some(3), dust),
            Action::Sound(None, bell),
            Action::StopSound(Some(8), None, Some(Category::Block)),
            Action::Hold(8, false),
            Action::Leap(3, jump),
            Action::Push(3, push),
        ] if *gate == GATE && *end == GATE && *home == HOME && card.text == "Go"
            && hp.current == 13.0 && hp.maximum == 20.0 && *amount == 4.0
            && jump.y == 1. && push.x == 1.0 && push.y == 0.2 && push.z == 0.0
            && bar.color == BarColor::Purple && bar.progress == 0.75
            && dust.start == HOME && dust.end == Some(GATE) && dust.count == 9
            && bell.at == Some(GATE) && bell.channel == Category::Block
        ),
        "{actions:?}"
    );
    Ok(())
}
