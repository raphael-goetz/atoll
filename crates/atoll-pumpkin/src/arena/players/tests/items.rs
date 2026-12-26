use super::*;
use pumpkin_data::{item::Item, packet::serverbound::play as server};
use pumpkin_inventory::Inventory as _;
use pumpkin_protocol::{
    VarInt,
    java::server::play::{SUseItem, SUseItemOn},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_cooldown_returns_its_group_and_cleanup_preserves_a_later_owner() -> Result {
    let f = Fixture::new().await?;
    let mut a = f.bot(4.)?;
    let player = a.id();
    let set = |ticks| PlayerAction::Cooldown {
        player,
        item: "minecraft:stick".into(),
        ticks,
    };
    a.player.start_cooldown("stick".into(), 100);
    f.apply(set(5));
    a.player.tick_counter.fetch_add(5, Relaxed);
    assert!(!a.player.is_on_cooldown("stick"));
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert_eq!(a.player.get_item_cooldown("stick"), Some(95));
    assert_eq!(a.read().await?.cooldowns, [100, 5, 95]);
    f.apply(set(8));
    a.player.start_cooldown("stick".into(), 40);
    f.game.clear(&f.world, None);
    assert_eq!(a.player.get_item_cooldown("stick"), Some(40));
    assert_eq!(a.read().await?.cooldowns, [8, 40]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_click_reports_one_use_and_a_locked_hand_cannot_drop_or_swap() -> Result {
    let f = Fixture::new().await?;
    let mut a = f.bot(4.)?;
    let mut b = f.bot(5.)?;
    let player = a.id();
    a.player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::STICK));
    f.apply(PlayerAction::Lock {
        player,
        slot: 0,
        locked: true,
    });
    a.player.drop_held_item(true);
    a.player.swap_item();
    assert_eq!(a.player.inventory.held_item().item, &Item::STICK);
    a.input(
        &f.server,
        server::USE_ITEM_ON,
        SUseItemOn {
            hand: VarInt(0),
            position: BlockPos::new(4, 64, 4),
            face: VarInt(1),
            cursor_pos: Vector3::new(0.5, 1., 0.5),
            inside_block: false,
            is_against_world_border: false,
            sequence: VarInt(2),
        },
    )?;
    let click = |sequence| SUseItem {
        hand: VarInt(0),
        sequence: VarInt(sequence),
        yaw: 0.,
        pitch: 0.,
    };
    a.input(&f.server, server::USE_ITEM, click(3))?;
    assert_eq!(
        f.game.tick(&f.world, Some((1, 0))),
        [
            MatchInput::BlockUsed {
                player,
                pos: [4, 64, 4]
            },
            MatchInput::ItemUsed {
                player,
                item: "minecraft:stick".into(),
                slot: 0
            },
        ]
    );
    f.apply(PlayerAction::Cooldown {
        player,
        item: "minecraft:stick".into(),
        ticks: 20,
    });
    a.input(&f.server, server::USE_ITEM, click(4))?;
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    assert_eq!(a.read().await?.cooldowns, [20]);
    assert!(b.read().await?.cooldowns.is_empty());
    f.game.clear(&f.world, None);
    assert_eq!(a.read().await?.cooldowns, [0]);
    a.player.swap_item();
    assert_eq!(a.player.inventory.off_hand_item().item, &Item::STICK);
    f.apply(PlayerAction::Watch {
        player,
        enabled: true,
    });
    a.input(&f.server, server::USE_ITEM, click(5))?;
    assert!(f.game.tick(&f.world, Some((1, 0))).is_empty());
    Ok(())
}
