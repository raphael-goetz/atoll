//! The behavior matrix of custom items: use, hit, consume and equip, each
//! denied, allowed, repeated and with a vanilla item. Every case compares the
//! dispatched events, the cooldown packets, the inventory and what another
//! player sees. `docs/architecture/items.md` lists the test for each cell.
//!
//! A running cooldown refuses a use, and a consumption because it begins as a
//! use. Hits and equips neither start a cooldown nor obey one.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use atoll_content::{ContentId, ContentSet, ItemRegistry, Key};
use atoll_pumpkin::{
    RunningEngine,
    items::{
        ItemActionKind::{self, Consume, Equip, Hit, Use},
        ItemEvent, ItemListener,
        Refusal::{self, Cooldown, Permission},
        SlotStack,
    },
};
use atoll_testkit::{Bot, BotEvent, BotOptions, run_scenario};
use atoll_wire::{
    effects::Effect,
    items::{Click, ItemPacket},
    menus::{ClickMode, WindowPacket},
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

const LIMIT: Duration = Duration::from_secs(15);

const WAND: usize = 1;
const BLADE: usize = 2;
const SNACK: usize = 3;
const CROWN: usize = 4;
const RATION: usize = 5;
const FANG: usize = 6;
const PEARL: usize = 7;
const CROSSBOW: usize = 8;
const LOAF: usize = 9;
const DYE: usize = 10;

/// Long enough that no test outlives it, so "still cooling down" never
/// depends on how fast the machine is.
const COOLDOWN_TICKS: i32 = 1200;
/// Inventory index of a worn helmet and its slot in the player window.
const HEAD: usize = 39;
const HEAD_SLOT: i16 = 5;
/// The head in an equipment packet.
const HEAD_EQUIPMENT: i8 = 5;

fn id(n: usize) -> Result<ContentId> {
    Ok(format!("cnt_{n:026}").parse()?)
}

fn registry() -> Result<Arc<ItemRegistry>> {
    let hash = "a".repeat(64);
    let model = json!({"path": "port:models/token.json", "hash": hash});
    let cooldown = json!({"seconds": 60.0});
    let snack = |seconds: f32| json!({"consume_seconds": seconds, "animation": "eat", "consume_particles": false});
    let food = json!({"nutrition": 1, "saturation": 0.5, "can_always_eat": true});
    let items: [(usize, &str, &str, Value); 10] = [
        (
            WAND,
            "wand",
            "minecraft:paper",
            json!({"max_stack_size": 1, "use_cooldown": cooldown}),
        ),
        (
            BLADE,
            "blade",
            "minecraft:wooden_sword",
            json!({"max_stack_size": 1, "durability": 100, "use_cooldown": cooldown}),
        ),
        (
            SNACK,
            "snack",
            "minecraft:paper",
            json!({"food": food, "consumable": snack(0.2), "use_cooldown": cooldown}),
        ),
        (
            CROWN,
            "crown",
            "minecraft:iron_helmet",
            json!({"use_cooldown": cooldown}),
        ),
        (
            RATION,
            "ration",
            "minecraft:paper",
            json!({"food": food, "consumable": snack(2.0), "use_cooldown": cooldown}),
        ),
        // Vanilla turns one bone into bone meal, so the carrier alone would craft.
        (FANG, "fang", "minecraft:bone", json!({})),
        // A carrier that is thrown. Short, because a test waits it out in ticks.
        // 20.6 ticks are 20, whether the engine or the host starts them.
        (
            PEARL,
            "pearl",
            "minecraft:ender_pearl",
            json!({"max_stack_size": 16, "use_cooldown": {"seconds": 1.03}}),
        ),
        // Shorter than loading, so it never holds up the next use.
        (
            CROSSBOW,
            "crossbow",
            "minecraft:crossbow",
            json!({"use_cooldown": {"seconds": 0.5}}),
        ),
        // Only for hungry players, and nobody here is hungry.
        (
            LOAF,
            "loaf",
            "minecraft:paper",
            json!({
                "food": {"nutrition": 1, "saturation": 0.5, "can_always_eat": false},
                "consumable": snack(0.2), "use_cooldown": {"seconds": 1.0}
            }),
        ),
        // A carrier that works on an entity and is spent there.
        (
            DYE,
            "dye",
            "minecraft:red_dye",
            json!({"use_cooldown": cooldown}),
        ),
    ];
    let mut entries = Vec::new();
    let mut selectors = BTreeMap::new();
    for (n, name, material, components) in items {
        selectors.insert(id(n)?, format!("port:{name}").parse::<Key>()?);
        entries.push(json!({
            "id": id(n)?, "key": format!("port:{name}"), "schema_version": 1,
            "definition": {"kind": "item", "data": {
                "display_name": [{"text": name}], "model": model, "material": material,
                "permission": node(n), "components": components
            }}
        }));
    }
    let set: ContentSet = serde_json::from_value(json!({
        "assets": {"port:models/token.json": hash},
        "entries": entries,
    }))?;
    Ok(Arc::new(
        ItemRegistry::compile(&set, &selectors).map_err(|error| anyhow!("{error:?}"))?,
    ))
}

fn node(n: usize) -> String {
    format!("port:item.n{n}")
}

struct Recorder(mpsc::UnboundedSender<ItemEvent>);

impl ItemListener for Recorder {
    fn on_item(&self, event: &ItemEvent) {
        let _ = self.0.send(event.clone());
    }
}

/// A bot whose block action numbers also mark points in its packet stream.
struct Client {
    bot: Bot,
    sequence: i32,
}

impl Client {
    async fn join(engine: &RunningEngine, name: &str) -> Result<Self> {
        let options = BotOptions {
            observe_effects: true,
            ..BotOptions::named(name)
        };
        Ok(Self {
            bot: Bot::connect_embedded(engine, options).await?,
            sequence: 0,
        })
    }

    /// Only the first packet of a click on a block. A stock client sends no
    /// second one if it predicts a success, such as at a door.
    async fn use_on(&mut self, block: [i32; 3]) -> Result<()> {
        self.sequence += 1;
        self.bot.use_item_on(block, self.sequence).await?;
        Ok(())
    }

    async fn use_item(&mut self) -> Result<()> {
        self.sequence += 1;
        self.bot.use_item(0, self.sequence).await?;
        Ok(())
    }

    /// What a stock client sends for one right click on a block when it
    /// predicts that the item places nothing.
    async fn click_block(&mut self, block: [i32; 3]) -> Result<()> {
        self.use_on(block).await?;
        self.use_item().await
    }

    /// What a stock client sends for one right click on an entity when it
    /// predicts that nothing happens.
    async fn click_entity(&mut self, entity_id: i32) -> Result<()> {
        self.bot.interact(entity_id).await?;
        self.use_item().await
    }

    /// Everything received until the server has handled all earlier packets
    /// and finished that tick. The marker is a click on a block far out of
    /// reach: the engine refuses it before any hook and acknowledges its
    /// number at the start of the next tick.
    async fn fence(&mut self) -> Result<Vec<BotEvent>> {
        self.sequence += 1;
        let sequence = self.sequence;
        self.bot.use_item_on([0, 2000, 0], sequence).await?;
        let mut seen = Vec::new();
        self.bot
            .wait_for(
                |event| {
                    seen.push(event.clone());
                    matches!(event, BotEvent::BlockAck(n) if *n == sequence)
                },
                LIMIT,
            )
            .await
            .context("no answer to the marker")?;
        Ok(seen)
    }
}

/// Everything that happened between two steps.
#[derive(Debug)]
struct Seen {
    /// Decisions as subscribers got them.
    events: Vec<(ItemActionKind, ContentId, Option<Refusal>)>,
    /// Cooldown packets to the acting player: group and ticks.
    cooldowns: Vec<(String, i32)>,
    /// What the other player saw or heard.
    effects: Vec<Effect>,
    slots: BTreeMap<usize, SlotStack>,
}

impl Seen {
    /// A refusal reached subscribers and had no other effect at all.
    fn refused(&self, action: ItemActionKind, item: usize, why: Refusal) -> Result<()> {
        assert_eq!(self.events, [(action, id(item)?, Some(why))]);
        assert!(self.cooldowns.is_empty(), "{:?}", self.cooldowns);
        assert!(self.effects.is_empty(), "{:?}", self.effects);
        Ok(())
    }

    fn started(&self, group: &str) {
        assert_eq!(self.cooldowns, [(group.to_owned(), COOLDOWN_TICKS)]);
    }

    /// The helmet slots of `entity` as announced to the other player.
    fn helmets(&self, entity: i32) -> Vec<Option<&SlotStack>> {
        self.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Equipment { entity_id, slots } if *entity_id == entity => Some(slots),
                _ => None,
            })
            .flatten()
            .filter(|(slot, _)| *slot == HEAD_EQUIPMENT)
            .map(|(_, stack)| stack.as_ref())
            .collect()
    }
}

struct Stage<'a> {
    engine: &'a RunningEngine,
    actor: Client,
    other: Client,
    events: mpsc::UnboundedReceiver<ItemEvent>,
}

impl<'a> Stage<'a> {
    /// Two players in view of each other. Nobody holds any permission.
    async fn new(engine: &'a RunningEngine) -> Result<Self> {
        engine.install_items(registry()?, "en").await?;
        let (sender, events) = mpsc::unbounded_channel();
        engine.subscribe_items(Arc::new(Recorder(sender)));
        let actor = Client::join(engine, "Actor").await?;
        let mut other = Client::join(engine, "Other").await?;
        let uuid = actor.bot.uuid();
        other
            .bot
            .wait_for(
                |event| matches!(event, BotEvent::EntitySpawned { uuid: seen, .. } if *seen == uuid),
                LIMIT,
            )
            .await
            .context("the players never saw each other")?;
        let mut stage = Self {
            engine,
            actor,
            other,
            events,
        };
        stage.step().await?;
        Ok(stage)
    }

    fn permit(&self, item: usize, allowed: bool) {
        self.engine
            .set_player_permission(self.actor.bot.uuid(), &node(item), allowed);
    }

    async fn give(&self, item: usize, count: u8) -> Result<SlotStack> {
        Ok(self
            .engine
            .give_item(self.actor.bot.uuid(), id(item)?, count)
            .await?
            .stack)
    }

    async fn give_vanilla(&self, item: &str, count: u8) -> Result<()> {
        self.engine
            .run_console_command(&format!("give Actor {item} {count}"))
            .await?;
        Ok(())
    }

    /// Finish everything in flight and collect what it caused. The actor's
    /// second marker covers work the first tick left to the next one, such as
    /// equipment reports. The other player's marker comes last, so its stream
    /// holds every packet the actor's actions sent there.
    async fn step(&mut self) -> Result<Seen> {
        let mut mine = self.actor.fence().await?;
        mine.extend(self.actor.fence().await?);
        let theirs = self.other.fence().await?;
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            assert_eq!(event.player, self.actor.bot.uuid());
            events.push((event.action, event.item, event.refused));
        }
        Ok(Seen {
            events,
            cooldowns: mine
                .into_iter()
                .filter_map(|event| match event {
                    BotEvent::Item(ItemPacket::Cooldown { group, ticks }) => Some((group, ticks)),
                    _ => None,
                })
                .collect(),
            effects: theirs
                .into_iter()
                .filter_map(|event| match event {
                    BotEvent::Effect(effect) => Some(effect),
                    _ => None,
                })
                .collect(),
            slots: self.engine.inventory(self.actor.bot.uuid())?,
        })
    }

    /// Let at least `count` engine ticks pass.
    async fn ticks(&self, count: usize) -> Result<()> {
        for _ in 0..count {
            self.engine.commands().try_enqueue(|_| ())?.wait().await?;
        }
        Ok(())
    }

    /// A stone block that the actor reaches without looking at it.
    async fn stone(&self) -> Result<[i32; 3]> {
        let [x, y, z] = self.actor.bot.position().map(|v| v.floor() as i32);
        let block = [x + 1, y - 1, z];
        self.engine
            .run_console_command(&format!(
                "setblock {} {} {} minecraft:stone",
                block[0], block[1], block[2]
            ))
            .await?;
        Ok(block)
    }

    /// Wait for one decision and keep the ones before it out of the way.
    async fn until(&mut self, action: ItemActionKind) -> Result<ItemEvent> {
        tokio::time::timeout(LIMIT, async {
            loop {
                let event = self.events.recv().await.context("listener closed")?;
                if event.action == action {
                    return Ok(event);
                }
            }
        })
        .await
        .with_context(|| format!("no {action:?} event"))?
    }

    async fn finish(self) -> Result<()> {
        self.other.bot.disconnect().await?;
        self.actor.bot.disconnect().await?;
        Ok(())
    }
}

/// A stack without any Atoll component.
fn vanilla(stack: Option<&SlotStack>, material: &str, count: u8) -> Result<()> {
    let stack = stack.with_context(|| format!("no {material}"))?;
    assert_eq!((stack.material.as_str(), stack.count), (material, count));
    ensure!(stack.component("minecraft:custom_data").is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn use_is_denied_allowed_cooled_down_and_left_alone_for_vanilla() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let wand = stage.give(WAND, 1).await?;
        stage.step().await?;

        // Denied.
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        seen.refused(Use, WAND, Permission)?;
        assert_eq!(seen.slots, BTreeMap::from([(0, wand.clone())]));

        // Allowed. That it is not cooling down shows on the server too: the
        // denied use started nothing.
        stage.permit(WAND, true);
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(WAND)?, None)]);
        seen.started("port:wand");
        assert_eq!(seen.slots, BTreeMap::from([(0, wand.clone())]));

        // Repeated. The refusal does not restart the cooldown.
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        seen.refused(Use, WAND, Cooldown)?;
        assert_eq!(seen.slots, BTreeMap::from([(0, wand.clone())]));

        // Vanilla. An ender pearl is thrown and starts its own cooldown.
        stage.give_vanilla("minecraft:ender_pearl", 2).await?;
        stage.actor.bot.select_hotbar(1).await?;
        let before = stage.step().await?;
        vanilla(before.slots.get(&1), "minecraft:ender_pearl", 2)?;
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert!(seen.events.is_empty(), "{:?}", seen.events);
        let [(group, 20)] = seen.cooldowns.as_slice() else {
            anyhow::bail!("not the pearl's own cooldown: {:?}", seen.cooldowns);
        };
        ensure!(group.ends_with("ender_pearl"), "{group}");
        vanilla(seen.slots.get(&1), "minecraft:ender_pearl", 1)?;
        assert_eq!(seen.slots.get(&0), Some(&wand));
        stage.finish().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hit_is_denied_allowed_and_repeated_without_any_cooldown() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let victim = stage.other.bot.entity_id();
        let blade = stage.give(BLADE, 1).await?;
        stage.step().await?;

        // Denied: the victim takes no damage and the blade no wear.
        stage.actor.bot.attack(victim).await?;
        let seen = stage.step().await?;
        seen.refused(Hit, BLADE, Permission)?;
        assert_eq!(seen.slots, BTreeMap::from([(0, blade.clone())]));

        // Allowed.
        stage.permit(BLADE, true);
        stage.actor.bot.attack(victim).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Hit, id(BLADE)?, None)]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        ensure!(
            seen.effects.contains(&Effect::Damage { entity_id: victim }),
            "{:?}",
            seen.effects
        );
        let worn = seen.slots.get(&0).context("blade lost")?;
        ensure!(worn.component("minecraft:damage").is_some());
        same_but_wear(worn, &blade);

        // Repeated: never a cooldown, whether or not the victim is still
        // invulnerable from the first hit.
        stage.actor.bot.attack(victim).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Hit, id(BLADE)?, None)]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);

        // Three hits started no cooldown, so the first use is accepted. The
        // cooldown it starts refuses the next use but not the next hit.
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(BLADE)?, None)]);
        seen.started("port:blade");
        stage.actor.bot.attack(victim).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Hit, id(BLADE)?, None)]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(BLADE)?, Some(Cooldown))]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert_eq!(seen.slots.len(), 1);
        same_but_wear(seen.slots.get(&0).context("blade lost")?, &blade);

        // Vanilla, once the victim can be hurt again.
        stage.give_vanilla("minecraft:wooden_sword", 1).await?;
        stage.actor.bot.select_hotbar(1).await?;
        stage.ticks(25).await?;
        let before = stage.step().await?;
        vanilla(before.slots.get(&1), "minecraft:wooden_sword", 1)?;
        stage.actor.bot.attack(victim).await?;
        let seen = stage.step().await?;
        assert_eq!((seen.events.len(), seen.cooldowns.len()), (0, 0));
        ensure!(seen.effects.contains(&Effect::Damage { entity_id: victim }));
        vanilla(seen.slots.get(&1), "minecraft:wooden_sword", 1)?;
        ensure!(seen.slots[&1].component("minecraft:damage").is_some());
        stage.finish().await
    })
    .await
}

fn same_but_wear(worn: &SlotStack, fresh: &SlotStack) {
    let mut worn = worn.clone();
    worn.components.remove("minecraft:damage");
    assert_eq!(&worn, fresh);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn consume_is_denied_allowed_cooled_down_and_left_alone_for_vanilla() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let actor = stage.actor.bot.entity_id();
        let snacks = stage.give(SNACK, 3).await?;
        stage.step().await?;

        // Denied where it begins. Eating takes 4 ticks, so 20 later nothing
        // can still be pending.
        stage.actor.use_item().await?;
        stage.ticks(20).await?;
        let seen = stage.step().await?;
        seen.refused(Use, SNACK, Permission)?;
        assert_eq!(seen.slots, BTreeMap::from([(0, snacks.clone())]));

        // Allowed: one snack is gone and the cooldown starts at the end.
        stage.permit(SNACK, true);
        stage.actor.use_item().await?;
        let used = stage.until(Use).await?;
        assert_eq!((used.item, used.refused), (id(SNACK)?, None));
        let eaten = stage.until(Consume).await?;
        assert_eq!((eaten.item, eaten.refused), (id(SNACK)?, None));
        let seen = stage.step().await?;
        assert!(seen.events.is_empty(), "{:?}", seen.events);
        seen.started("port:snack");
        let two = engine.describe_item(id(SNACK)?, 2)?;
        assert_eq!(seen.slots, BTreeMap::from([(0, two.clone())]));
        ensure!(
            seen.effects.contains(&Effect::Data { entity_id: actor }),
            "eating stayed invisible: {:?}",
            seen.effects
        );

        // Repeated: refused as a use, so no second snack is eaten.
        stage.actor.use_item().await?;
        stage.ticks(20).await?;
        let seen = stage.step().await?;
        seen.refused(Use, SNACK, Cooldown)?;
        assert_eq!(seen.slots, BTreeMap::from([(0, two.clone())]));

        // Vanilla.
        stage.give_vanilla("minecraft:golden_apple", 2).await?;
        stage.actor.bot.select_hotbar(1).await?;
        let before = stage.step().await?;
        vanilla(before.slots.get(&1), "minecraft:golden_apple", 2)?;
        stage.actor.use_item().await?;
        tokio::time::timeout(LIMIT, async {
            while engine
                .inventory(stage.actor.bot.uuid())?
                .get(&1)
                .is_some_and(|apples| apples.count == 2)
            {
                stage.ticks(1).await?;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("the apple was never eaten")??;
        let seen = stage.step().await?;
        assert_eq!((seen.events.len(), seen.cooldowns.len()), (0, 0));
        vanilla(seen.slots.get(&1), "minecraft:golden_apple", 1)?;
        assert_eq!(seen.slots.get(&0), Some(&two));
        stage.finish().await
    })
    .await
}

/// A right click on an entity is a use: a refused one leaves the sheep and the
/// stack alone, an accepted one dyes the sheep and starts the cooldown.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_right_click_on_an_entity_is_one_checked_use() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let [x, y, z] = stage.stone().await?;
        engine
            .run_console_command(&format!(
                "summon minecraft:sheep {}.5 {} {}.5 {{NoAI:1b}}",
                x,
                y + 1,
                z
            ))
            .await?;
        let dyes = stage.give(DYE, 3).await?;
        stage.give_vanilla("minecraft:blue_dye", 2).await?;
        let sheep = stage
            .step()
            .await?
            .effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Spawned { entity_id, kind } if *kind == "sheep" => Some(*entity_id),
                _ => None,
            })
            .context("no sheep")?;
        let changed = Effect::Data { entity_id: sheep };

        // Denied. The second packet of the click repeats no decision.
        stage.actor.click_entity(sheep).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(DYE)?, Some(Permission))]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert!(!seen.effects.contains(&changed), "{:?}", seen.effects);
        assert_eq!(seen.slots.get(&0), Some(&dyes));

        // Allowed.
        stage.permit(DYE, true);
        stage.actor.click_entity(sheep).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(DYE)?, None)]);
        seen.started("port:dye");
        ensure!(seen.effects.contains(&changed), "{:?}", seen.effects);
        let left = engine.describe_item(id(DYE)?, 2)?;
        assert_eq!(seen.slots.get(&0), Some(&left));

        // Repeated.
        stage.actor.click_entity(sheep).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(DYE)?, Some(Cooldown))]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert_eq!(seen.slots.get(&0), Some(&left));

        // Vanilla. An ordinary dye works without any event.
        stage.actor.bot.select_hotbar(1).await?;
        stage.actor.click_entity(sheep).await?;
        let seen = stage.step().await?;
        assert!(seen.events.is_empty(), "{:?}", seen.events);
        ensure!(seen.effects.contains(&changed), "{:?}", seen.effects);
        vanilla(seen.slots.get(&1), "minecraft:blue_dye", 1)?;
        stage.finish().await
    })
    .await
}

/// Without hunger nobody eats, so no finished meal starts the cooldown. The use
/// starts it instead, or it could be repeated without limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_use_of_food_without_hunger_starts_the_cooldown() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let block = stage.stone().await?;
        let loaves = stage.give(LOAF, 2).await?;
        stage.permit(LOAF, true);
        stage.step().await?;
        for on_block in [true, false] {
            // Two clicks at once: the second meets the noted cooldown.
            for _ in 0..2 {
                if on_block {
                    stage.actor.click_block(block).await?;
                } else {
                    stage.actor.use_item().await?;
                }
            }
            let seen = stage.step().await?;
            assert_eq!(
                seen.events,
                [(Use, id(LOAF)?, None), (Use, id(LOAF)?, Some(Cooldown))]
            );
            assert_eq!(seen.cooldowns, [("port:loaf".to_owned(), 20)]);
            assert_eq!(seen.slots, BTreeMap::from([(0, loaves.clone())]));
            stage.ticks(25).await?;
        }
        stage.finish().await
    })
    .await
}

/// The permission is checked again when the item would take effect.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn consume_is_denied_when_the_permission_ends_while_eating() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let rations = stage.give(RATION, 2).await?;
        stage.permit(RATION, true);
        stage.step().await?;
        stage.actor.use_item().await?;
        let used = stage.until(Use).await?;
        assert_eq!((used.item, used.refused), (id(RATION)?, None));
        // Eating takes 40 ticks from here.
        stage.permit(RATION, false);
        let eaten = stage.until(Consume).await?;
        assert_eq!((eaten.item, eaten.refused), (id(RATION)?, Some(Permission)));
        let seen = stage.step().await?;
        assert_eq!((seen.events.len(), seen.cooldowns.len()), (0, 0));
        assert_eq!(seen.slots, BTreeMap::from([(0, rations.clone())]));

        // On the server nothing cools down either: the next use is accepted.
        stage.permit(RATION, true);
        stage.actor.use_item().await?;
        let used = stage.until(Use).await?;
        assert_eq!((used.item, used.refused), (id(RATION)?, None));
        stage.finish().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn equip_is_denied_allowed_and_repeated_without_any_cooldown() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let actor = stage.actor.bot.entity_id();
        let crown = stage.give(CROWN, 1).await?;
        // An empty hand, so that moving the crown shows no hand change.
        stage.actor.bot.select_hotbar(4).await?;
        stage.step().await?;

        // Denied: by shift-click before the move, and by number key when the
        // tick finds the piece in the armor slot and puts it back.
        for swap in [false, true] {
            if swap {
                stage.actor.bot.click(HEAD_SLOT, 0, Click::Swap).await?;
            } else {
                stage.actor.bot.quick_move(36).await?;
            }
            let seen = stage.step().await?;
            seen.refused(Equip, CROWN, Permission)?;
            assert_eq!(seen.slots, BTreeMap::from([(0, crown.clone())]));
        }

        // Allowed.
        stage.permit(CROWN, true);
        stage.actor.bot.quick_move(36).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Equip, id(CROWN)?, None)]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert_eq!(seen.slots, BTreeMap::from([(HEAD, crown.clone())]));
        assert_eq!(seen.helmets(actor), [Some(&crown)]);

        // Repeated: taking it off is no equip, and putting it on again is
        // accepted at once.
        stage.actor.bot.quick_move(HEAD_SLOT).await?;
        let seen = stage.step().await?;
        assert!(seen.events.is_empty(), "{:?}", seen.events);
        assert_eq!(seen.slots, BTreeMap::from([(9, crown.clone())]));
        stage.actor.bot.quick_move(9).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Equip, id(CROWN)?, None)]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);

        // Two equips started no cooldown, so putting it on by a use is
        // accepted. That use starts one, which the next equip does not obey.
        stage.actor.bot.quick_move(HEAD_SLOT).await?;
        stage.actor.bot.click(9, 4, Click::Swap).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.slots, BTreeMap::from([(4, crown.clone())]));
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(
            seen.events,
            [(Use, id(CROWN)?, None), (Equip, id(CROWN)?, None)]
        );
        seen.started("port:crown");
        assert_eq!(seen.slots, BTreeMap::from([(HEAD, crown.clone())]));
        stage.actor.bot.quick_move(HEAD_SLOT).await?;
        stage.actor.bot.quick_move(9).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Equip, id(CROWN)?, None)]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert_eq!(seen.slots, BTreeMap::from([(HEAD, crown.clone())]));

        // The use itself is refused, and with it the equip it would cause.
        stage.actor.bot.quick_move(HEAD_SLOT).await?;
        stage.actor.bot.click(9, 4, Click::Swap).await?;
        stage.step().await?;
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        seen.refused(Use, CROWN, Cooldown)?;
        assert_eq!(seen.slots, BTreeMap::from([(4, crown.clone())]));

        // Vanilla.
        stage.give_vanilla("minecraft:iron_helmet", 1).await?;
        let before = stage.step().await?;
        vanilla(before.slots.get(&0), "minecraft:iron_helmet", 1)?;
        stage.actor.bot.quick_move(36).await?;
        let seen = stage.step().await?;
        assert_eq!((seen.events.len(), seen.cooldowns.len()), (0, 0));
        vanilla(seen.slots.get(&HEAD), "minecraft:iron_helmet", 1)?;
        assert_eq!(seen.helmets(actor), [seen.slots.get(&HEAD)]);
        assert_eq!(seen.slots.get(&4), Some(&crown));
        stage.finish().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_click_on_a_block_is_one_use() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let block = stage.stone().await?;
        for (item, count) in [(WAND, 1), (FANG, 3), (BLADE, 1), (SNACK, 3)] {
            stage.give(item, count).await?;
        }
        let given = stage.step().await?.slots;

        // Refused: one refusal, not one per packet.
        stage.actor.click_block(block).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(WAND)?, Some(Permission))]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert_eq!(seen.slots, given);

        // With a cooldown: the click does not run into its own cooldown.
        for item in [WAND, FANG, BLADE, SNACK] {
            stage.permit(item, true);
        }
        stage.actor.click_block(block).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(WAND)?, None)]);
        seen.started("port:wand");
        stage.actor.click_block(block).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(WAND)?, Some(Cooldown))]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);

        // Without a cooldown: two clicks are two uses.
        stage.actor.bot.select_hotbar(1).await?;
        stage.actor.click_block(block).await?;
        stage.actor.click_block(block).await?;
        let seen = stage.step().await?;
        assert_eq!(
            seen.events,
            [(Use, id(FANG)?, None), (Use, id(FANG)?, None)]
        );

        // Each packet alone is a use as well.
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(FANG)?, None)]);
        stage.actor.bot.select_hotbar(2).await?;
        stage.actor.use_on(block).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(BLADE)?, None)]);
        seen.started("port:blade");
        assert_eq!(seen.slots, given);

        // The second packet still performs the use that the first one passed.
        stage.actor.bot.select_hotbar(3).await?;
        stage.actor.click_block(block).await?;
        let mut events = stage.step().await?.events;
        stage.ticks(20).await?;
        let seen = stage.step().await?;
        events.extend(seen.events);
        assert_eq!(
            events,
            [(Use, id(SNACK)?, None), (Consume, id(SNACK)?, None)]
        );
        assert_eq!(seen.slots.get(&3).map(|stack| stack.count), Some(2));

        // Without a second packet nobody eats. The click still was a use, so
        // it starts the cooldown and cannot be repeated.
        stage.give(RATION, 1).await?;
        stage.permit(RATION, true);
        stage.actor.bot.select_hotbar(4).await?;
        stage.step().await?;
        stage.actor.use_on(block).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(RATION)?, None)]);
        seen.started("port:ration");
        stage.actor.use_on(block).await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(RATION)?, Some(Cooldown))]);
        assert!(seen.cooldowns.is_empty(), "{:?}", seen.cooldowns);
        assert_eq!(seen.slots.get(&4).map(|stack| stack.count), Some(1));
        stage.finish().await
    })
    .await
}

/// The next number alone does not make two packets one click. No marker is
/// sent between them here, because it would use up that number.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_use_after_a_finished_click_is_a_new_use() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let block = stage.stone().await?;
        stage.give(FANG, 1).await?;
        let pearls = stage.give(PEARL, 2).await?;
        stage.step().await?;

        // A door takes the first click, the second one goes into the air.
        for refused in [Some(Permission), None] {
            stage.permit(FANG, refused.is_none());
            stage.actor.use_on(block).await?;
            assert_eq!(stage.until(Use).await?.refused, refused);
            stage.ticks(4).await?;
            stage.actor.use_item().await?;
            let seen = stage.step().await?;
            assert_eq!(seen.events, [(Use, id(FANG)?, refused)]);
        }

        // A client that waits out a short cooldown between the two packets
        // gets no use that nobody hears of. The host starts the first of the
        // two cooldowns and the engine the second. They are equally long.
        stage.permit(PEARL, true);
        stage.actor.bot.select_hotbar(1).await?;
        stage.actor.use_on(block).await?;
        assert_eq!(stage.until(Use).await?.refused, None);
        assert_eq!(
            engine.inventory(stage.actor.bot.uuid())?.get(&1),
            Some(&pearls)
        );
        stage.ticks(30).await?;
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(PEARL)?, None)]);
        let cooldown = ("port:pearl".to_owned(), 20);
        assert_eq!(seen.cooldowns, [cooldown.clone(), cooldown]);
        assert_eq!(seen.slots.get(&1).map(|stack| stack.count), Some(1));
        stage.finish().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_use_with_a_cooldown_performs_the_use_of_its_carrier() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let pearls = stage.give(PEARL, 3).await?;
        stage.step().await?;
        let left = |seen: &Seen| seen.slots.get(&0).map(|stack| stack.count);

        // Denied: nothing is thrown and nothing cools down.
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        seen.refused(Use, PEARL, Permission)?;
        assert_eq!(seen.slots.get(&0), Some(&pearls));

        // Allowed once. The second use is in flight at the same time, so it
        // meets the running cooldown on any machine.
        stage.permit(PEARL, true);
        stage.actor.use_item().await?;
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(
            seen.events,
            [(Use, id(PEARL)?, None), (Use, id(PEARL)?, Some(Cooldown))]
        );
        assert_eq!(seen.cooldowns, [("port:pearl".to_owned(), 20)]);
        assert_eq!(left(&seen), Some(2));
        ensure!(seen.effects.contains(&Effect::Sound), "a silent throw");

        // Allowed again once the cooldown is over.
        stage.ticks(25).await?;
        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, [(Use, id(PEARL)?, None)]);
        assert_eq!(seen.cooldowns, [("port:pearl".to_owned(), 20)]);
        assert_eq!(left(&seen), Some(1));
        stage.finish().await
    })
    .await
}

/// Hold the use key until the crossbow in the first slot is loaded.
async fn load(stage: &mut Stage<'_>) -> Result<Seen> {
    let uuid = stage.actor.bot.uuid();
    stage.actor.use_item().await?;
    tokio::time::timeout(LIMIT, async {
        while !is_loaded(&stage.engine.inventory(uuid)?) {
            stage.ticks(1).await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("the crossbow was never loaded")??;
    stage.actor.bot.release_item().await?;
    stage.step().await
}

fn is_loaded(slots: &BTreeMap<usize, SlotStack>) -> bool {
    slots
        .get(&0)
        .is_some_and(|stack| stack.component("minecraft:charged_projectiles").is_some())
}

/// The engine writes the arrow into the stack. That is a state of the same
/// item, like wear, so the crossbow keeps working and can be moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crossbow_loads_shoots_and_loads_again() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let empty = stage.give(CROSSBOW, 1).await?;
        stage.give_vanilla("minecraft:arrow", 2).await?;
        stage.permit(CROSSBOW, true);
        stage.step().await?;
        let accepted = [(Use, id(CROSSBOW)?, None)];
        let arrows = |seen: &Seen| seen.slots.get(&1).map(|stack| stack.count);

        let seen = load(&mut stage).await?;
        assert_eq!(seen.events, accepted);
        assert_eq!(arrows(&seen), Some(1));

        // A release switch keeps the arrow, and the stack can be moved.
        let loaded = seen.slots[&0].clone();
        engine.install_items(registry()?, "en").await?;
        stage.actor.bot.quick_move(36).await?;
        assert_eq!(stage.step().await?.slots.get(&9), Some(&loaded));
        stage.actor.bot.click(9, 0, Click::Swap).await?;
        assert_eq!(stage.step().await?.slots.get(&0), Some(&loaded));

        stage.actor.use_item().await?;
        let seen = stage.step().await?;
        assert_eq!(seen.events, accepted);
        ensure!(!is_loaded(&seen.slots), "still loaded");
        same_but_wear(&seen.slots[&0], &empty);
        assert_eq!(arrows(&seen), Some(1));

        stage.ticks(15).await?;
        let seen = load(&mut stage).await?;
        assert_eq!(seen.events, accepted);
        ensure!(is_loaded(&seen.slots), "not loaded again");
        assert_eq!(arrows(&seen), None);
        stage.finish().await
    })
    .await
}

/// The player window after a click: result, four grid slots, armor, storage,
/// hotbar and off hand. The server answers every click with all of it.
async fn window(client: &mut Client) -> Result<Vec<Option<SlotStack>>> {
    client
        .fence()
        .await?
        .into_iter()
        .rev()
        .find_map(|event| match event {
            BotEvent::Item(ItemPacket::Content { window: 0, slots }) => Some(slots),
            _ => None,
        })
        .context("the click was not answered")
}

/// Every way to take a crafting result: with the cursor, by shift-click, with
/// a number key and by throwing it.
const TAKES: [(i8, Click); 4] = [
    (0, Click::Pickup),
    (0, Click::QuickMove),
    (8, Click::Swap),
    (1, Click::Throw),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_custom_stack_in_the_crafting_grid_crafts_nothing() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let fangs = stage.give(FANG, 3).await?;
        stage.give_vanilla("minecraft:bone", 2).await?;
        stage.give_vanilla("minecraft:bone_meal", 1).await?;
        let before = stage.step().await?;
        vanilla(before.slots.get(&1), "minecraft:bone", 2)?;
        vanilla(before.slots.get(&2), "minecraft:bone_meal", 1)?;
        let untouched = |slots: &BTreeMap<usize, SlotStack>| -> Result<()> {
            assert_eq!(slots.len(), 2, "{slots:?}");
            vanilla(slots.get(&1), "minecraft:bone", 2)?;
            vanilla(slots.get(&2), "minecraft:bone_meal", 1)
        };

        // Place the custom stack by hand and try to take what the carrier
        // would craft. It stays in the grid, complete.
        let client = &mut stage.actor;
        client.bot.click(36, 0, Click::Pickup).await?;
        client.bot.click(1, 0, Click::Pickup).await?;
        assert_eq!(window(client).await?[1].as_ref(), Some(&fangs));
        for (button, mode) in TAKES {
            client.bot.click(0, button, mode).await?;
            assert_eq!(window(client).await?[1].as_ref(), Some(&fangs), "{mode:?}");
            untouched(&engine.inventory(client.bot.uuid())?)?;
            assert!(engine.item_entities().is_empty());
        }

        // Collecting onto a stack of the same result does not reach it either.
        client.bot.click(38, 0, Click::Pickup).await?;
        client.bot.click(38, 0, Click::PickupAll).await?;
        client.bot.click(38, 0, Click::Pickup).await?;
        assert_eq!(window(client).await?[1].as_ref(), Some(&fangs));
        untouched(&engine.inventory(client.bot.uuid())?)?;

        // A vanilla bone next to it does not make the pair craftable.
        client.bot.click(37, 0, Click::Pickup).await?;
        client.bot.click(2, 1, Click::Pickup).await?;
        client.bot.click(37, 0, Click::Pickup).await?;
        client.bot.click(0, 0, Click::QuickMove).await?;
        let slots = window(client).await?;
        assert_eq!(slots[1].as_ref(), Some(&fangs));
        vanilla(slots[2].as_ref(), "minecraft:bone", 1)?;

        // Back in the inventory the stack is what the server gave out.
        client.bot.click(1, 0, Click::Pickup).await?;
        client.bot.click(36, 0, Click::Pickup).await?;
        let slots = window(client).await?;
        assert_eq!(
            (slots[1].as_ref(), slots[36].as_ref()),
            (None, Some(&fangs))
        );

        // The same clicks do craft with the vanilla bone alone.
        client.bot.click(0, 0, Click::QuickMove).await?;
        let slots = window(client).await?;
        assert_eq!(slots[2], None);
        let inventory = engine.inventory(client.bot.uuid())?;
        let meal: u8 = inventory
            .values()
            .filter(|stack| stack.material == "minecraft:bone_meal")
            .map(|stack| stack.count)
            .sum();
        assert_eq!(meal, 4);
        assert_eq!(inventory.get(&0), Some(&fangs));
        assert!(stage.step().await?.events.is_empty());
        stage.finish().await
    })
    .await
}

/// Place a block next to the actor and open its window.
async fn open_block(stage: &mut Stage<'_>, block: &str) -> Result<i32> {
    let [x, y, z] = stage.stone().await?;
    let place = format!("setblock {x} {} {z} {block}", y + 1);
    stage.engine.run_console_command(&place).await?;
    let client = &mut stage.actor;
    client.use_on([x, y + 1, z]).await?;
    let opened = client
        .bot
        .wait_for(
            |event| matches!(event, BotEvent::Window(WindowPacket::Open { .. })),
            LIMIT,
        )
        .await
        .with_context(|| format!("{block} did not open"))?;
    let BotEvent::Window(WindowPacket::Open { window, .. }) = opened else {
        unreachable!()
    };
    Ok(window)
}

/// Click in an open window and return all its slots afterwards. The outdated
/// state ID makes the server answer with the whole window.
async fn click_open(
    client: &mut Client,
    id: i32,
    (slot, button, mode): (i16, i8, ClickMode),
) -> Result<Vec<Option<SlotStack>>> {
    client.bot.click_window(id, -1, slot, button, mode).await?;
    client
        .fence()
        .await?
        .into_iter()
        .rev()
        .find_map(|event| match event {
            BotEvent::Item(ItemPacket::Content { window, slots }) if window == id => Some(slots),
            _ => None,
        })
        .context("the click was not answered")
}

/// The anvil would take the book and the levels, and the next refresh of the
/// item would remove what was paid for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_anvil_keeps_a_custom_item_its_book_and_the_levels() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let anvil = open_block(&mut stage, "minecraft:anvil").await?;
        let blade = stage.give(BLADE, 1).await?;
        stage
            .give_vanilla(
                "minecraft:enchanted_book[minecraft:stored_enchantments={\"minecraft:sharpness\":1}]",
                1,
            )
            .await?;
        stage
            .give_vanilla("minecraft:iron_pickaxe[minecraft:damage=100]", 1)
            .await?;
        stage.give_vanilla("minecraft:iron_ingot", 2).await?;
        // Exactly what the vanilla repair below costs, one level per ingot.
        engine
            .run_console_command("experience set Actor 2 levels")
            .await?;
        let given = stage.step().await?.slots;
        assert_eq!(given.len(), 4, "{given:?}");
        let (book, worn) = (&given[&1], &given[&2]);

        let client = &mut stage.actor;
        click_open(client, anvil, (0, 0, ClickMode::Swap)).await?;
        let slots = click_open(client, anvil, (1, 1, ClickMode::Swap)).await?;
        assert_eq!(slots[0].as_ref(), Some(&blade));
        assert_eq!(slots[1].as_ref(), Some(book));
        ensure!(slots[2].is_some(), "the anvil offers nothing to take");
        let rest = engine.inventory(client.bot.uuid())?;
        assert_eq!(rest.len(), 2, "{rest:?}");
        for (button, mode) in [
            (0, ClickMode::Pickup),
            (0, ClickMode::QuickMove),
            (8, ClickMode::Swap),
            (1, ClickMode::Throw),
            (0, ClickMode::PickupAll),
        ] {
            let slots = click_open(client, anvil, (2, button, mode)).await?;
            assert_eq!(slots[0].as_ref(), Some(&blade), "{mode:?}");
            assert_eq!(slots[1].as_ref(), Some(book), "{mode:?}");
            assert_eq!(engine.inventory(client.bot.uuid())?, rest, "{mode:?}");
            assert!(engine.item_entities().is_empty(), "{mode:?}");
        }

        // The same window repairs a vanilla tool. It could not if any click
        // above had taken a level.
        for (slot, button) in [(0, 0), (1, 1), (0, 2), (1, 3)] {
            click_open(client, anvil, (slot, button, ClickMode::Swap)).await?;
        }
        let slots = click_open(client, anvil, (2, 0, ClickMode::QuickMove)).await?;
        assert_eq!((&slots[0], &slots[1]), (&None, &None));
        let after = engine.inventory(client.bot.uuid())?;
        assert_eq!(after.len(), 3, "{after:?}");
        assert_eq!((&after[&0], &after[&1]), (&blade, book));
        let repaired = after
            .values()
            .find(|stack| stack.material == "minecraft:iron_pickaxe")
            .context("the repaired tool is gone")?;
        assert_ne!(
            repaired.component("minecraft:damage"),
            worn.component("minecraft:damage")
        );
        stage.finish().await
    })
    .await
}

/// The button takes levels and lapis at once, and the next refresh of the item
/// would remove the enchantment.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_enchanting_table_takes_no_payment_for_a_custom_item() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let table = open_block(&mut stage, "minecraft:enchanting_table").await?;
        let blade = stage.give(BLADE, 1).await?;
        stage.give_vanilla("minecraft:lapis_lazuli", 3).await?;
        stage.give_vanilla("minecraft:iron_pickaxe", 1).await?;
        engine
            .run_console_command("experience set Actor 30 levels")
            .await?;
        let given = stage.step().await?.slots;
        assert_eq!(given.len(), 3, "{given:?}");

        let client = &mut stage.actor;
        click_open(client, table, (0, 0, ClickMode::Swap)).await?;
        click_open(client, table, (1, 1, ClickMode::Swap)).await?;
        client.bot.press_button(table, 0).await?;
        // Take the item back out. Nothing was spent and nothing added.
        let slots = click_open(client, table, (0, 0, ClickMode::Swap)).await?;
        vanilla(slots[1].as_ref(), "minecraft:lapis_lazuli", 3)?;
        assert_eq!(engine.inventory(client.bot.uuid())?.get(&0), Some(&blade));

        // A vanilla tool is enchanted for one piece of lapis.
        click_open(client, table, (0, 2, ClickMode::Swap)).await?;
        client.bot.press_button(table, 0).await?;
        let slots = click_open(client, table, (0, 2, ClickMode::Swap)).await?;
        vanilla(slots[1].as_ref(), "minecraft:lapis_lazuli", 2)?;
        let after = engine.inventory(client.bot.uuid())?;
        assert_ne!(after.get(&2), given.get(&2));
        stage.finish().await
    })
    .await
}

/// Known limit: a client is shown the result of the plain carrier, which it
/// can never take. `ResultSlot::match_recipe` in pumpkin-inventory finds the
/// recipe by material. A hook there would ask the host whether any stack in
/// the grid is reserved, as `ItemHook::reserved` does for recipe-book
/// auto-fill, and return no recipe.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs an engine hook: ResultSlot::match_recipe must find no recipe while ItemHook::reserved holds for a stack in the grid"]
async fn a_custom_stack_in_the_crafting_grid_shows_no_result() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        stage.give(FANG, 1).await?;
        stage.step().await?;
        let client = &mut stage.actor;
        client.bot.click(36, 0, Click::Pickup).await?;
        client.bot.click(1, 0, Click::Pickup).await?;
        assert_eq!(window(client).await?[0], None);
        stage.finish().await
    })
    .await
}

/// A forged stack can only exist through an operator command or a damaged
/// save, because creative input is refused.
fn forged_fang(components: &str) -> String {
    format!("minecraft:bone[{components}]")
}

/// The identity that the server writes on a fang.
fn fang_identity() -> Result<String> {
    Ok(format!(
        "minecraft:custom_data={{\"atoll:id\":\"{}\",\"atoll:schema_version\":1}}",
        id(FANG)?
    ))
}

/// A stack that names no real item cannot be moved at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_forged_stack_never_enters_the_crafting_grid() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let forgeries = [
            // The real model without an identity.
            "minecraft:item_model=\"port:fang\"",
            // An identity nobody can read.
            "minecraft:custom_data={\"atoll:id\":\"nobody\"}",
        ];
        for components in forgeries {
            stage.give_vanilla(&forged_fang(components), 1).await?;
        }
        let forged = stage.step().await?.slots;
        assert_eq!(forged.len(), forgeries.len(), "{forged:?}");

        let client = &mut stage.actor;
        for index in 0..2i16 {
            // By cursor, by shift-click and by number key into the grid.
            let clicks = [
                (36 + index, 0, Click::Pickup),
                (1, 0, Click::Pickup),
                (36 + index, 0, Click::QuickMove),
                (1, index as i8, Click::Swap),
            ];
            for (slot, button, mode) in clicks {
                client.bot.click(slot, button, mode).await?;
                let slots = window(client).await?;
                ensure!(
                    slots[..5].iter().all(Option::is_none),
                    "{mode:?} filled the grid: {slots:?}"
                );
                assert_eq!(engine.inventory(client.bot.uuid())?, forged);
            }
        }
        assert!(engine.item_entities().is_empty());
        stage.finish().await
    })
    .await
}

/// A stack with the identity of a real item looks like one from an older
/// release, whatever else it carries. The first click on it makes it the
/// current item, with nothing left of the other components. From then on it
/// is a real item, which `a_custom_stack_in_the_crafting_grid_crafts_nothing`
/// covers. More pieces than a stack holds become the inert fallback.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_turns_a_stack_with_a_real_identity_into_the_current_item() -> Result<()> {
    run_scenario(async |engine: &RunningEngine| {
        let mut stage = Stage::new(engine).await?;
        let identity = fang_identity()?;
        // Everything the server writes on a real fang.
        let complete = format!(
            "{identity},minecraft:item_model=\"port:fang\",minecraft:max_stack_size=64,\
             minecraft:custom_name={{text:\"\",extra:[{{text:\"fang\",bold:false,italic:false}}]}}"
        );
        // The real identity without its name and model.
        stage.give_vanilla(&forged_fang(&identity), 1).await?;
        // The real item, made edible.
        let edible = format!(
            "{complete},minecraft:food={{nutrition:20,saturation:20.0f,can_always_eat:true}}"
        );
        stage.give_vanilla(&forged_fang(&edible), 1).await?;
        // The real item, but more than a stack holds. "give" would split it.
        engine
            .run_console_command(&format!(
                "item replace entity Actor container.2 with {} 65",
                forged_fang(&complete)
            ))
            .await?;
        let forged = stage.step().await?.slots;
        assert_eq!(forged.len(), 3, "{forged:?}");
        // The last two differ from the real item in nothing else.
        let real = engine.describe_item(id(FANG)?, 1)?;
        assert_ne!(forged[&0], real);
        let mut edible = forged[&1].clone();
        ensure!(edible.components.remove("minecraft:food").is_some());
        assert_eq!(edible, real);
        let mut many = forged[&2].clone();
        assert_eq!(std::mem::replace(&mut many.count, 1), 65);
        assert_eq!(many, real);

        // A middle click in survival refreshes the stack and moves nothing.
        let client = &mut stage.actor;
        for slot in 36..39 {
            client.bot.click(slot, 0, Click::Clone).await?;
            window(client).await?;
        }
        let slots = engine.inventory(client.bot.uuid())?;
        assert_eq!(slots.len(), 3, "{slots:?}");
        assert_eq!((&slots[&0], &slots[&1]), (&real, &real));
        let inert = &slots[&2];
        assert_eq!(inert.count, 65);
        ensure!(
            inert
                .component("minecraft:custom_data")
                .is_some_and(|data| data.contains("atoll:inert")),
            "{inert:?}"
        );
        assert!(engine.item_entities().is_empty());
        stage.finish().await
    })
    .await
}
