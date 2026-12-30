//! The survival world in the restore drill. All changes to the world and
//! observations of the recovered game go through the running server.

use super::*;
use atoll_wire::{
    blocks::ChunkColumn,
    menus::{ClickMode, WindowPacket, WindowStack},
};

type Slots = Vec<Option<WindowStack>>;

/// A chest window includes the player's own inventory. Reading both together
/// detects lost stacks, duplicate items and incomplete transfers.
async fn contents(bot: &mut Bot, id: i32, emptied: Option<usize>) -> Result<Slots> {
    let event = bot
        .wait_for(
            |event| {
                matches!(event, BotEvent::Window(WindowPacket::Content { window, slots, .. })
                if *window == id && emptied.is_none_or(|i| slots.get(i) == Some(&None)))
            },
            WAIT,
        )
        .await
        .context("waiting for the full chest and inventory")?;
    let BotEvent::Window(WindowPacket::Content { slots, carried, .. }) = event else {
        unreachable!()
    };
    ensure!(carried.is_none() && slots.len() == 27 + 36);
    Ok(slots)
}

/// Shift-click the named stacks between the chest and inventory, then
/// compare the server's view. An empty list just reads both inventories.
async fn chest(bot: &mut Bot, at: [i32; 3], move_items: &[&str]) -> Result<Slots> {
    aim(bot, at).await?;
    bot.use_item_on(at, 2).await?;
    let event = bot
        .wait_for(
            |e| matches!(e, BotEvent::Window(WindowPacket::Open { .. })),
            WAIT,
        )
        .await
        .context("opening the chest")?;
    let BotEvent::Window(WindowPacket::Open { window, .. }) = event else {
        unreachable!()
    };
    let mut slots = contents(bot, window, None).await?;
    for &item in move_items {
        let index = slots
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|stack| stack.item == item))
            .with_context(|| format!("no {item} in {slots:?}"))?;
        // As in Bot::quick_move, ask for a complete resync after the click.
        bot.click_window(window, -1, i16::try_from(index)?, 0, ClickMode::QuickMove)
            .await?;
        slots = contents(bot, window, Some(index)).await?;
    }
    bot.close_window(window).await?;
    Ok(slots)
}

fn items(slots: &[Option<WindowStack>]) -> Vec<(&str, u8)> {
    let mut stacks: Vec<_> = slots
        .iter()
        .flatten()
        .map(|s| (s.item.as_str(), s.count))
        .collect();
    stacks.sort_unstable();
    stacks
}

async fn set(bot: &mut Bot, at: [i32; 3], block: &str) -> Result<()> {
    let [x, y, z] = at;
    bot.command(&format!("setblock {x} {y} {z} minecraft:{block}"))
        .await?;
    blocks(bot, [at, at], |state| {
        atoll_pumpkin::block_name(state) == Some(block)
    })
    .await
    .with_context(|| format!("placing {block} at {at:?}"))
}

async fn join(lobby: &Ready, staff: &Client, survival: &Survival) -> Result<Bot> {
    let mut options = collector("Builder");
    options.observe_chunks = true;
    let mut bot = Bot::connect(lobby.public, options).await?;
    travel(
        staff,
        lobby,
        &survival.ids[2],
        &survival.server["id"],
        &mut bot,
        "Builder",
    )
    .await?;
    Ok(bot)
}

pub(super) struct Saved {
    marker: [i32; 3],
    chest: [i32; 3],
    slots: Slots,
    stool: [i32; 3],
    shown: i32,
}

pub(super) async fn populate(
    lobby: &Ready,
    owner: &Client,
    staff: &Client,
    survival: &Survival,
) -> Result<(Bot, Saved)> {
    let mut bot = join(lobby, staff, survival).await?;
    // The directory lists the player before the server can hand them an item.
    client_rollout::seated(lobby, staff, 1).await?;
    let (stool, shown) = place_stool(owner, staff, survival, &mut bot).await?;
    let [x, y, z] = bot.position().map(|v| v.floor() as i32);
    let marker = [x, y, z + 2];
    let container = [x - 2, y, z];
    set(&mut bot, marker, "gold_block").await?;
    set(&mut bot, container, "chest").await?;
    for (item, count) in [("diamond", 7), ("emerald", 5), ("iron_ingot", 9)] {
        answer(
            &mut bot,
            &format!("give Builder {item} {count}"),
            &format!("Gave {count}"),
        )
        .await?;
    }
    let slots = chest(&mut bot, container, &["emerald", "iron_ingot"]).await?;
    assert_eq!(items(&slots[..27]), [("emerald", 5), ("iron_ingot", 9)]);
    assert_eq!(items(&slots[27..]), [("diamond", 7)]);
    Ok((
        bot,
        Saved {
            marker,
            chest: container,
            slots,
            stool,
            shown,
        },
    ))
}

impl Saved {
    /// Confirm changes on both sides of the transfer, and a real item
    /// returned to the player when the piece is broken.
    pub(super) async fn overwrite(&self, bot: &mut Bot, survival: &Survival) -> Result<()> {
        // Checkpointing, verifying the backup and reading the audit log can
        // outlast the event buffer. Only changes after this point can prove
        // that the post-backup writes reached the running world.
        let fresh = bot.events().resubscribe();
        *bot.events() = fresh;
        set(bot, self.marker, "diamond_block").await?;
        let slots = chest(bot, self.chest, &["emerald", "iron_ingot"]).await?;
        assert!(items(&slots[..27]).is_empty());
        assert_eq!(
            items(&slots[27..]),
            [("diamond", 7), ("emerald", 5), ("iron_ingot", 9)]
        );
        aim(bot, self.stool).await?;
        bot.attack(self.shown).await?;
        until(bot, |seen| {
            seen.iter()
                .any(|e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&self.shown)))
                && seen.iter().any(|e| stools(&survival.ids[1], e, 1))
        })
        .await
        .context("recovering the stool item after the backup")?;
        Ok(())
    }

    pub(super) async fn check(
        &self,
        lobby: &Ready,
        staff: &Client,
        survival: &Survival,
    ) -> Result<()> {
        // A restored installation must restart this group as well as the lobby.
        let server = survival
            .world
            .until(staff, "restored survival server", |row, _| {
                row["id"] == survival.server["id"]
                    && row["phase"] == "ready"
                    && row["runtime"]["release"] == survival.release.as_str()
            })
            .await?;
        let mut bot = join(lobby, staff, survival).await?;
        let [x, y, z] = self.marker;
        // Terrain and entities can arrive in either order. The bot must see
        // the saved block in the new chunk and exactly one usable stool.
        let mut gold = false;
        let mut shown = None;
        timeout(WAIT, async {
            while !gold || shown.is_none() {
                match bot.events().recv().await? {
                    BotEvent::Chunk { position, packet }
                        if position == [x.div_euclid(16), z.div_euclid(16)] =>
                    {
                        let column = ChunkColumn::decode(packet.get(1..).context("empty chunk")?)?;
                        let local = |v: i32| v.rem_euclid(16) as usize;
                        let state = column
                            .get(local(x), y, local(z), -64)
                            .context("marker height")?;
                        gold = atoll_pumpkin::block_name(state) == Some("gold_block");
                    }
                    BotEvent::Interaction(atoll_testkit::InteractionChange::Sized(id, ..)) => {
                        shown = Some(id)
                    }
                    BotEvent::Disconnect { reason } => anyhow::bail!("disconnected: {reason}"),
                    _ => {}
                }
            }
            anyhow::Ok(())
        })
        .await
        .with_context(|| format!("reading the restored world, gold={gold}, stool={shown:?}"))??;
        let mut input = survival.world.group();
        input["instance_id"] = server["id"].clone();
        input["generation"] = server["generation"].clone();
        let pieces = furniture(staff, &input, 1).await?;
        ensure!(
            pieces[0]["cell"] == json!(self.stool)
                && pieces[0]["owner"] == json!(bot.uuid())
                && pieces[0]["kind"] == survival.ids[4]
                && pieces[0]["known"] == true,
            "{pieces:?}"
        );
        assert_eq!(chest(&mut bot, self.chest, &[]).await?, self.slots);
        sit_and_stand(
            &mut bot,
            self.stool,
            shown.context("missing stool")?,
            Some("Board"),
        )
        .await?;
        bot.disconnect().await?;
        Ok(())
    }
}

/// CURRENT is atomically replaced on publication. The first replacement
/// may already be in progress, but the next save starts after the writes.
pub(super) async fn checkpoint(world: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let current = world.join(".atoll/CURRENT");
    let inode = || match fs::metadata(&current) {
        Ok(file) => Ok(Some(file.ino())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    timeout(WAIT * 3, async {
        let mut previous = inode()?;
        for _ in 0..2 {
            while inode()? == previous {
                sleep(Duration::from_millis(100)).await;
            }
            previous = inode()?;
        }
        anyhow::Ok(())
    })
    .await
    .context("waiting for a periodic checkpoint of the changed world")?
}

/// Before the first restart, compare the live files with the precise
/// checkpoint the scheduler selected, even if newer ones have been published.
pub(super) fn check_files(world: &Path) -> Result<()> {
    let current: toml::Table = toml::from_str(&fs::read_to_string(world.join(".atoll/CURRENT"))?)?;
    let digest = current["digest"].as_str().context("checkpoint digest")?;
    let snapshot = world.join(".atoll/checkpoints").join(digest);
    ensure!(atoll_store::backup::checkpoint_digest(&snapshot)? == digest);
    ensure!(atoll_store::backup::live_world_digest(world)? == digest);
    Ok(())
}
