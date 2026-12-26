//! Custom items of players whose pack is one release behind their server.

use atoll_pumpkin::items::SlotStack;

use super::*;
use crate::items::{id, registry, settle};

const WAND: usize = 1;
const CROWN: usize = 4;
const HELMET: usize = 39;

fn is(stack: &SlotStack, item: usize) -> Result<bool> {
    let marker = id(item)?.to_string();
    Ok(stack
        .component("minecraft:custom_data")
        .is_some_and(|data| data.contains(&marker)))
}

/// Everything lands on the ground in the look of the old release. Whoever picks
/// it up with the new pack holds the item of the new release.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_death_while_the_new_pack_loads_leaves_usable_items() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let before = publish_base(&store, true)?;
        let after = publish(&store, true, "updated", None)?;
        server
            .install_item_release(Some(before), registry(&[WAND], false)?, "en")
            .await?;
        let route = |release| vec![backend("lobby", server, release)];
        let (edge, mut directory, _) =
            serve(key, &store, route(before), Default::default(), WAIT).await?;
        let mut bot =
            Bot::connect(edge.addr, script("Unlucky", vec![vec![Status::Loaded]])).await?;
        push(&mut bot, false).await?;
        gate(server, &bot, |g| g.base_usable(before)).await?;
        let player = bot.uuid();
        let old = server.give_item(player, id(WAND)?, 1).await?.stack;

        server
            .install_item_release(Some(after), registry(&[WAND], true)?, "en")
            .await?;
        let new = server.describe_item(id(WAND)?, 1)?;
        assert_ne!(old, new);
        directory.replace(Snapshot::new(2, route(after))?)?;
        let offer = push(&mut bot, true).await?;
        gate(server, &bot, |g| g.release == after && !g.ready).await?;
        server.run_console_command("kill Unlucky").await?;
        settle(server, player, |slots| slots.is_empty()).await?;
        let dropped = server.item_entities();
        let [(_, stack)] = dropped.as_slice() else {
            return Err(format!("expected the wand on the ground: {dropped:?}").into());
        };
        assert!(is(stack, WAND)?, "{stack:?}");

        bot.respond_pack(offer.uuid, Status::Loaded).await?;
        gate(server, &bot, |g| g.base_usable(after)).await?;
        // The bot comes back by itself. The stack may still roll, so follow it
        // until its pickup delay is over.
        timeout(WAIT * 2, async {
            loop {
                if server
                    .inventory(player)
                    .is_ok_and(|slots| slots.values().any(|stack| *stack == new))
                {
                    return Ok::<_, Box<dyn Error>>(());
                }
                if let Some(([x, y, z], _)) = server.item_entities().first() {
                    bot.move_to(*x, *y, *z).await?;
                }
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await??;
        assert!(server.item_entities().is_empty());
        bot.disconnect().await?;
        Ok(())
    })
    .await
}

/// The proxy still names the old release, so the player joins with its pack.
/// Until the new one loads, the worn piece has no look and stays in its slot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_before_the_proxy_learns_of_the_switch_keeps_worn_pieces() -> Result {
    forwarded(async |server, key| {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path())?;
        let before = publish_base(&store, true)?;
        let after = publish(&store, true, "updated", None)?;
        server
            .install_item_release(Some(before), registry(&[CROWN], false)?, "en")
            .await?;
        let route = |release| vec![backend("lobby", server, release)];
        let (edge, mut directory, _) =
            serve(key, &store, route(before), Default::default(), WAIT).await?;
        let options = script("Wearer", vec![vec![Status::Loaded]]);
        let mut bot = Bot::connect(edge.addr, options.clone()).await?;
        push(&mut bot, false).await?;
        gate(server, &bot, |g| g.base_usable(before)).await?;
        let player = bot.uuid();
        server.set_player_permission(player, "port:item.crown", true);
        let crown = server.give_item(player, id(CROWN)?, 1).await?.stack;
        bot.quick_move(36).await?;
        settle(server, player, |slots| slots.get(&HELMET) == Some(&crown)).await?;
        bot.disconnect().await?;
        timeout(WAIT, async {
            while !server.online_players().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;

        server
            .install_item_release(Some(after), registry(&[CROWN], true)?, "en")
            .await?;
        let mut bot = Bot::connect(edge.addr, options).await?;
        push(&mut bot, false).await?;
        gate(server, &bot, |g| g.base_usable(before)).await?;
        // Two whole ticks, so the first equipment check of this player is over.
        for _ in 0..2 {
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        let slots = server.inventory(player)?;
        let worn = slots.get(&HELMET).ok_or("the crown left its slot")?;
        assert!(is(worn, CROWN)?, "{worn:?}");
        assert_ne!(worn, &crown, "the old look needs the new pack");
        assert_eq!(slots.len(), 1);
        assert!(server.item_entities().is_empty());

        directory.replace(Snapshot::new(2, route(after))?)?;
        let offer = push(&mut bot, true).await?;
        bot.respond_pack(offer.uuid, Status::Loaded).await?;
        gate(server, &bot, |g| g.base_usable(after)).await?;
        let current = server.describe_item(id(CROWN)?, 1)?;
        settle(server, player, |slots| slots.get(&HELMET) == Some(&current)).await?;
        bot.disconnect().await?;
        Ok(())
    })
    .await
}
