use super::*;
use atoll_types::play::Status;
use pumpkin_data::{effect::StatusEffect, potion::Effect};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effects_health_and_movement_are_restored_once_on_departure() -> Result {
    let f = Fixture::new().await?;
    let a = f.bot(4.)?;
    let b = f.bot(5.)?;
    let player = a.id();
    let effect = |kind| PlayerAction::Effect {
        player,
        kind,
        ticks: 200,
        level: 2,
    };
    f.apply(effect(Status::Darkness));
    f.apply(effect(Status::Speed));
    f.apply(PlayerAction::Health {
        player,
        current: 30.,
        maximum: 40.,
    });
    f.apply(PlayerAction::Heal { player, amount: 4. });
    f.apply(PlayerAction::Push {
        player,
        velocity: [0., 0.3, 0.],
    });
    assert_eq!(a.player.living_entity.entity.velocity.load().y, 0.3);
    f.apply(PlayerAction::Hold {
        player,
        still: true,
    });
    assert!(a.player.is_movement_locked());
    assert_eq!(a.player.living_entity.health.load(), 34.);
    assert_eq!(
        a.player
            .get_effect(&StatusEffect::DARKNESS)
            .ok_or("no effect")?
            .amplifier,
        1
    );
    assert!(!b.player.has_effect(&StatusEffect::DARKNESS));
    assert!(!b.player.is_movement_locked());
    // An operator's later effect survives the game.
    a.player
        .add_effect(Effect::new(&StatusEffect::SPEED, 400, 3));
    assert!(f.world.remove_player(&a.player, false).await.is_some());
    assert!(!a.player.is_movement_locked());
    assert!(!a.player.has_effect(&StatusEffect::DARKNESS));
    assert_eq!(a.player.living_entity.health.load(), 20.);
    assert_eq!(a.player.living_entity.get_max_health(), 20.);
    assert_eq!(
        a.player
            .get_effect(&StatusEffect::SPEED)
            .ok_or("lost replacement")?
            .amplifier,
        3
    );
    a.player.set_health(13.);
    f.game.clear(&f.world, Some(player));
    assert_eq!(a.player.living_entity.health.load(), 13.);
    f.game.retire(&f.world);
    assert!(!f.game.apply(
        &f.world,
        PlayerAction::Hold {
            player: b.id(),
            still: true
        }
    ));
    assert!(!b.player.is_movement_locked());
    Ok(())
}
