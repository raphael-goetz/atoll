use super::*;
use atoll_testkit::Terrain;
use atoll_wire::{
    items::{Click, ItemPacket},
    player::PlayerPacket,
};

pub(super) struct Pair {
    pub(super) java: Bot,
    pub(super) bed: bedrock::Bot,
    terrain: Terrain,
}

pub(super) fn near(a: [f64; 3], b: [f64; 3]) -> bool {
    a.into_iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01)
}

impl Pair {
    async fn join(server: &RunningEngine, address: SocketAddr) -> Result<Self> {
        Self::join_with_locale(server, address, "en_US").await
    }

    pub(super) async fn join_with_locale(
        server: &RunningEngine,
        address: SocketAddr,
        locale: &str,
    ) -> Result<Self> {
        let java = Bot::connect(
            server.local_addr(),
            BotOptions {
                observe_chunks: true,
                observe_effects: true,
                connect_timeout: WAIT,
                ..BotOptions::named("West")
            },
        )
        .await
        .context("Java login")?;
        let bed = bedrock::Bot::connect(
            address,
            bedrock::BotOptions {
                locale: locale.into(),
                ..bedrock::BotOptions::named("East")
            },
        )
        .await
        .context("Bedrock login")?;
        let mut pair = Self {
            java,
            bed,
            terrain: Terrain::default(),
        };
        let mut health = None;
        pair.java
            .wait_for(
                |event| {
                    pair.terrain.observe(event);
                    if let BotEvent::Player(PlayerPacket::Health { health: value, .. }) = event {
                        health = Some(*value);
                    }
                    health.is_some() && pair.terrain.block([0, 69, 0]).is_some()
                },
                WAIT,
            )
            .await
            .context("Java initial health and centre")?;
        pair.bed
            .wait_until(
                |s| s.health > 0. && s.terrain.block([0, 69, 0]).is_some(),
                WAIT,
            )
            .await
            .context("Bedrock initial health and centre")?;
        ensure!(health == Some(pair.bed.state().health));
        pair.compare([0, -64, 0])?;
        pair.compare([0, -61, 0])?;
        pair.compare([0, 69, 0])?;
        // A platform with headroom keeps this independent of spawn search.
        server
            .run_console_command("fill -5 69 -5 5 69 5 minecraft:stone")
            .await?;
        pair.block([0, 69, 0], "stone").await?;
        server.run_console_command("tp West -0.5 70 0.5").await?;
        server.run_console_command("tp East 1.5 70 0.5").await?;
        pair.java
            .wait_for(
                |e| {
                    matches!(e, BotEvent::PositionSync { position, .. }
                if near(*position, [-0.5, 70., 0.5]))
                },
                WAIT,
            )
            .await
            .context("Java teleport")?;
        pair.bed
            .wait_until(|s| near(s.position, [1.5, 70., 0.5]), WAIT)
            .await
            .context("Bedrock teleport")?;
        Ok(pair)
    }

    fn compare(&self, pos: [i32; 3]) -> Result<()> {
        let state = self.terrain.block(pos).context("unseen Java block")?;
        let [primary, water] = Engine::bedrock_test_layers(state).context("unknown Java state")?;
        let bed = self.bed.state();
        ensure!(
            bed.terrain.block(pos) == Some(primary) && bed.terrain.water_layer(pos) == Some(water),
            "different layers at {pos:?} for Java {state}: expected {primary}/{water}, got {:?}/{:?}",
            bed.terrain.block(pos),
            bed.terrain.water_layer(pos)
        );
        Ok(())
    }

    pub(super) async fn block(&mut self, pos: [i32; 3], name: &str) -> Result<()> {
        self.java
            .wait_for(
                |event| {
                    self.terrain.observe(event);
                    self.terrain.block(pos).and_then(atoll_pumpkin::block_name) == Some(name)
                },
                WAIT,
            )
            .await
            .with_context(|| format!("Java block {name} at {pos:?}"))?;
        let [primary, water] = self
            .terrain
            .block(pos)
            .and_then(Engine::bedrock_test_layers)
            .context("missing layers")?;
        self.bed
            .wait_until(
                |s| {
                    s.terrain.block(pos) == Some(primary)
                        && s.terrain.water_layer(pos) == Some(water)
                },
                WAIT,
            )
            .await
            .with_context(|| {
                format!(
                    "Bedrock block {name} at {pos:?}, got {:?}",
                    self.bed.state().terrain.block(pos)
                )
            })?;
        self.compare(pos)
    }

    pub(super) async fn leave(self) -> Result<()> {
        self.bed.disconnect().await?;
        self.java.disconnect().await?;
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_tracks_terrain_players_and_containers() -> Result<()> {
    scenario(track_world).await
}

async fn track_world(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let mut pair = Pair::join(server, address).await?;
    let id = pair.java.entity_id();
    pair.bed
        .wait_until(
            |s| {
                s.players.contains_key(&pair.java.uuid())
                    && s.entities.get(&id).is_some_and(|p| p.name == "West")
            },
            WAIT,
        )
        .await
        .context("Java player listed and tracked")?;
    pair.java.move_to(-1.5, 70., 0.5).await?;
    pair.bed
        .wait_until(
            |s| {
                s.entities
                    .get(&id)
                    .is_some_and(|p| near(p.position, [-1.5, 70., 0.5]))
            },
            WAIT,
        )
        .await
        .context("Java movement visible on Bedrock")?;
    pair.bed.move_to(0.5, 70., 0.5).await?;
    let id = pair.bed.entity_id();
    pair.java
        .wait_for(
            |e| {
                matches!(e, BotEvent::EntityMoved { entity_id, position, .. }
            if *entity_id == id && near(*position, [0.5, 70., 0.5]))
            },
            WAIT,
        )
        .await
        .context("Bedrock movement visible on Java")?;
    pair.bed.jump().await?;
    let mut airborne = false;
    pair.java
        .wait_for(
            |event| {
                if let BotEvent::EntityMoved {
                    entity_id,
                    position,
                    ..
                } = event
                    && *entity_id == id
                {
                    airborne |= position[1] > 70.5;
                    return airborne && near(*position, [0.5, 70., 0.5]);
                }
                false
            },
            WAIT,
        )
        .await
        .context("Java sees the jump and landing")?;
    for (pos, name) in [
        ([1, 70, 1], "chest"),
        ([6, 70, 1], "chest"),
        ([2, 70, 2], "stone"),
        ([2, 70, 1], "ladder"),
        ([-3, 70, -3], "water"),
    ] {
        let [x, y, z] = pos;
        server
            .run_console_command(&format!("setblock {x} {y} {z} minecraft:{name}"))
            .await?;
        pair.block(pos, name).await?;
    }
    // At x=0.5 the far chest is just beyond survival reach including the
    // server's one-block tolerance. The first open must be the nearby chest.
    pair.bed.use_item_on([6, 70, 1], 1).await?;
    pair.bed.use_item_on([1, 70, 1], 2).await?;
    let first = pair
        .bed
        .wait_for(|e| matches!(e, bedrock::Event::Window(Some(_))), WAIT)
        .await
        .context("chest open")?;
    let bedrock::Event::Window(Some(window)) = first else {
        unreachable!()
    };
    ensure!(window.position == [1, 70, 1], "opened {window:?}");
    pair.bed.close_window(i32::from(window.id)).await?;
    pair.bed
        .wait_until(|s| s.window.is_none(), WAIT)
        .await
        .context("chest closed")?;
    pair.leave().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_receive_clock_and_mode_changes() -> Result<()> {
    scenario(clock_and_mode).await
}

async fn clock_and_mode(server: &RunningEngine, address: SocketAddr) -> Result<()> {
    let mut pair = Pair::join(server, address).await?;
    server.run_console_command("time set 6000").await?;
    pair.java
        .wait_for(|e| matches!(e, BotEvent::DayTime(6000)), WAIT)
        .await
        .context("Java clock")?;
    pair.bed
        .wait_for(|e| matches!(e, bedrock::Event::Time(6000)), WAIT)
        .await
        .context("Bedrock clock")?;
    for (mode, number) in [("creative", 1), ("survival", 0)] {
        server
            .run_console_command(&format!("gamemode {mode} @a"))
            .await?;
        pair.java
            .wait_for(|e| matches!(e,BotEvent::GameMode(n) if *n==number), WAIT)
            .await
            .context("Java mode")?;
        pair.bed
            .wait_until(|s| s.gamemode == i32::from(number), WAIT)
            .await
            .context("Bedrock mode")?;
    }
    pair.leave().await
}

impl Pair {
    fn only_stack(
        &self,
        server: &RunningEngine,
        slot: usize,
        material: &str,
        count: u8,
    ) -> Result<()> {
        for id in [self.java.uuid(), self.bed.uuid()] {
            let slots = server.inventory(id)?;
            ensure!(
                slots.len() == 1
                    && slots
                        .get(&slot)
                        .is_some_and(|s| s.material == material && s.count == count),
                "expected only {count} {material} in slot {slot}, got {slots:?}"
            );
        }
        Ok(())
    }

    async fn stack(&mut self, slot: u8, material: &str, count: u8) -> Result<()> {
        let window_slot = i16::from(slot) + 36;
        self.java
            .wait_for(
                |event| {
                    let stack = match event {
                        BotEvent::Item(ItemPacket::Slot {
                            window: 0,
                            slot: i,
                            stack,
                        }) if *i == window_slot => stack.as_ref(),
                        BotEvent::Item(ItemPacket::Inventory { slot: i, stack })
                            if *i == i32::from(slot) =>
                        {
                            stack.as_ref()
                        }
                        BotEvent::Item(ItemPacket::Content { window: 0, slots }) => {
                            slots.get(window_slot as usize).and_then(Option::as_ref)
                        }
                        _ => return false,
                    };
                    stack.is_some_and(|s| s.material == material && s.count == count)
                },
                WAIT,
            )
            .await
            .with_context(|| format!("Java slot {slot} should contain {count} {material}"))?;
        self.bed
            .wait_until(
                |s| {
                    s.inventory().get(usize::from(slot)).is_some_and(|item| {
                        s.item_name(item) == Some(material) && item.count == u16::from(count)
                    })
                },
                WAIT,
            )
            .await
            .with_context(|| format!("Bedrock slot {slot} should contain {count} {material}"))?;
        Ok(())
    }

    async fn accepted(&mut self, request: i32) -> Result<()> {
        let result = self
            .bed
            .wait_for(
                |event| {
                    matches!(event, bedrock::Event::StackResponse(r)
                if r.iter().any(|(id, _)| *id == request))
                },
                WAIT,
            )
            .await?;
        ensure!(
            matches!(result,bedrock::Event::StackResponse(ref r) if r.contains(&(request,0))),
            "stack response {result:?}"
        );
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_moves_and_drops_the_same_stack_as_java() -> Result<()> {
    use bedrock::Slot;
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        server
            .run_console_command("give @a minecraft:stone 4")
            .await?;
        pair.stack(0, "minecraft:stone", 4).await?;
        pair.java.click(36, 1, Click::Swap).await?;
        let moved = pair
            .bed
            .move_stack(Slot::Inventory(0), Slot::Inventory(1), 4)
            .await?;
        pair.accepted(moved).await.context("move stack")?;
        pair.stack(1, "minecraft:stone", 4).await?;
        pair.java.select_hotbar(1).await?;
        pair.bed.select_hotbar(1).await?;
        // Drop straight down, so each player can pick up their own stack
        // once the normal pickup delay expires.
        pair.java.look(0., 90.).await?;
        pair.bed.look(0., 90.).await?;
        pair.java.click(37, 0, Click::Throw).await?;
        let dropped = pair.bed.drop_stack(1).await?;
        pair.accepted(dropped).await.context("drop item")?;
        pair.stack(1, "minecraft:stone", 3).await?;
        pair.stack(1, "minecraft:stone", 4)
            .await
            .context("pick the drop back up")?;
        pair.only_stack(server, 1, "minecraft:stone", 4)?;
        pair.leave().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_take_the_same_damage_and_knockback() -> Result<()> {
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        // A teleport alone doesn't put the player on the ground. Each player
        // looks at the other and takes one grounded step towards them.
        pair.java.look(-90., 0.).await?;
        pair.bed.look(90., 0.).await?;
        let west = [-0.25, 70., 0.5];
        let east = [1.25, 70., 0.5];
        pair.java.step(west, -90., 0., true).await?;
        pair.bed.step(east, 90., 0., true).await?;
        // Fists recharge at 1.6 attacks per second on this 20 TPS server.
        // The players signed in at different ticks. Compare two full hits.
        let charged = server.metrics().tick_count + 13;
        timeout(WAIT, async {
            loop {
                let players = server.online_players();
                let at = |id, pos| {
                    players
                        .iter()
                        .any(|p| p.uuid == id && near([p.x, p.y, p.z], pos))
                };
                if server.metrics().tick_count >= charged
                    && at(pair.java.uuid(), west)
                    && at(pair.bed.uuid(), east)
                {
                    return Ok::<_, anyhow::Error>(());
                }
                server.commands().try_enqueue(|_| ())?.wait().await?;
            }
        })
        .await
        .context("fighters did not reach their starting positions with a charged attack")??;
        // Fight in both directions. Each player takes one unarmed hit.
        pair.java.attack(pair.bed.entity_id()).await?;
        let mut bed_damage = None;
        let mut bed_motion = None;
        let target = pair.bed.entity_id();
        pair.bed
            .wait_for(
                |e| {
                    match e {
                        bedrock::Event::Health(h) if *h < 20. => bed_damage = Some(20. - h),
                        bedrock::Event::Motion { id, velocity }
                            if *id == target && velocity[0] > 0. =>
                        {
                            bed_motion = Some(*velocity)
                        }
                        _ => {}
                    }
                    bed_damage.is_some() && bed_motion.is_some()
                },
                WAIT,
            )
            .await
            .with_context(|| format!("Bedrock damage {bed_damage:?}, motion {bed_motion:?}"))?;
        pair.bed.attack(pair.java.entity_id()).await?;
        let mut java_damage = None;
        let mut java_motion = None;
        let target = pair.java.entity_id();
        pair.java
            .wait_for(
                |e| {
                    match e {
                        BotEvent::Player(PlayerPacket::Health { health, .. }) if *health < 20. => {
                            java_damage = Some(20. - health)
                        }
                        BotEvent::Motion {
                            entity_id,
                            velocity,
                        } if *entity_id == target && velocity[0] < 0. => {
                            java_motion = Some(*velocity)
                        }
                        _ => {}
                    }
                    java_damage.is_some() && java_motion.is_some()
                },
                WAIT,
            )
            .await
            .with_context(|| format!("Java damage {java_damage:?}, motion {java_motion:?}"))?;
        ensure!(
            bed_damage == java_damage,
            "damage {bed_damage:?} vs {java_damage:?}"
        );
        let [x, y, z] = bed_motion.context("missing Bedrock motion")?.map(f64::from);
        let java_motion = java_motion.context("missing Java motion")?;
        ensure!(
            near([-x, y, z], java_motion),
            "knockback {:?} vs {java_motion:?}",
            [x, y, z]
        );
        pair.leave().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_return_after_death() -> Result<()> {
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        server.run_console_command("kill @a").await?;
        pair.java
            .wait_for(|e| matches!(e, BotEvent::Died), WAIT)
            .await
            .context("Java death")?;
        pair.bed
            .wait_for(
                |e| matches!(e, bedrock::Event::Respawn { state: 0, .. }),
                WAIT,
            )
            .await
            .context("Bedrock death")?;
        pair.java
            .wait_for(
                |e| matches!(e, BotEvent::Player(PlayerPacket::Respawn { .. })),
                WAIT,
            )
            .await
            .context("Java respawn packet")?;
        pair.bed
            .wait_for(
                |e| matches!(e, bedrock::Event::Respawn { state: 1, .. }),
                WAIT,
            )
            .await
            .context("Bedrock ready to spawn")?;
        pair.java
            .wait_for(
                |e| matches!(e,BotEvent::Player(PlayerPacket::Health{health,..}) if *health==20.),
                WAIT,
            )
            .await
            .context("Java respawn")?;
        pair.bed
            .wait_for(|e| matches!(e,bedrock::Event::Health(h) if *h==20.), WAIT)
            .await
            .context("Bedrock respawn")?;
        pair.leave().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_craft_planks_from_one_log() -> Result<()> {
    use bedrock::Slot;
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        server
            .run_console_command("give @a minecraft:oak_log 1")
            .await?;
        pair.stack(0, "minecraft:oak_log", 1).await?;
        let recipe = {
            let state = pair.bed.state();
            state
                .recipes
                .iter()
                .find_map(|(&id, recipe)| {
                    let &(result, count) = recipe.outputs.first()?;
                    (count == 4
                        && state.item_names.get(&result)?.as_str() == "minecraft:oak_planks")
                        .then_some(id)
                })
                .context("missing oak plank recipe")?
        };
        pair.java.click(36, 0, Click::Pickup).await?;
        pair.java.click(1, 0, Click::Pickup).await?;
        let fill = pair
            .bed
            .move_stack(Slot::Inventory(0), Slot::Crafting(0), 1)
            .await?;
        pair.accepted(fill)
            .await
            .context("fill the personal grid")?;
        pair.java.click(0, 0, Click::Pickup).await?;
        pair.java.click(36, 0, Click::Pickup).await?;
        let take = pair.bed.craft(recipe, 1, Slot::Inventory(0)).await?;
        pair.accepted(take).await.context("take the result")?;
        pair.stack(0, "minecraft:oak_planks", 4).await?;
        pair.only_stack(server, 0, "minecraft:oak_planks", 4)?;
        pair.leave().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_see_the_same_door_toggle() -> Result<()> {
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        let base = [0, 70, 1];
        for (height, half) in [(70, "lower"), (71, "upper")] {
            server
                .run_console_command(&format!(
                    "setblock 0 {height} 1 minecraft:oak_door[half={half}]"
                ))
                .await?;
            pair.block([0, height, 1], "oak_door").await?;
        }
        let closed = pair.terrain.block(base).context("door base")?;
        pair.bed.use_item_on(base, 1).await?;
        pair.wait_for_change(base, closed)
            .await
            .context("Bedrock opens door")?;
        let open = pair.terrain.block(base).context("open door")?;
        pair.java.use_item_on(base, 2).await?;
        pair.wait_for_change(base, open)
            .await
            .context("Java closes door")?;
        ensure!(pair.terrain.block(base) == Some(closed));
        pair.leave().await
    })
    .await
}

impl Pair {
    async fn wait_for_change(&mut self, pos: [i32; 3], old: u16) -> Result<()> {
        self.java
            .wait_for(
                |event| {
                    self.terrain.observe(event);
                    self.terrain.block(pos).is_some_and(|state| state != old)
                },
                WAIT,
            )
            .await
            .context("Java block change")?;
        let [primary, water] = self
            .terrain
            .block(pos)
            .and_then(Engine::bedrock_test_layers)
            .context("missing block state")?;
        self.bed
            .wait_until(
                |s| {
                    s.terrain.block(pos) == Some(primary)
                        && s.terrain.water_layer(pos) == Some(water)
                },
                WAIT,
            )
            .await
            .context("Bedrock block change")?;
        self.compare(pos)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_land_after_the_same_fall() -> Result<()> {
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        server.run_console_command("tp West -0.5 77 0.5").await?;
        server.run_console_command("tp East 1.5 77 0.5").await?;
        pair.java
            .wait_for(
                |event| {
                    matches!(event, BotEvent::PositionSync { position, .. }
            if near(*position, [-0.5, 77., 0.5]))
                },
                WAIT,
            )
            .await
            .context("Java ledge")?;
        pair.bed
            .wait_until(|s| near(s.position, [1.5, 77., 0.5]), WAIT)
            .await
            .context("Bedrock ledge")?;
        let mut y: f64 = 77.;
        let mut velocity = 0.;
        while y > 70. {
            velocity = (velocity - 0.08) * 0.98;
            y = (y + velocity).max(70.);
            pair.java.step([-0.5, y, 0.5], 0., 0., y == 70.).await?;
            pair.bed.step([1.5, y, 0.5], 0., 0., y == 70.).await?;
            server.commands().try_enqueue(|_| ())?.wait().await?;
        }
        let health = pair
            .java
            .wait_for(
                |event| {
                    matches!(event,
            BotEvent::Player(PlayerPacket::Health { health, .. }) if *health < 20.)
                },
                WAIT,
            )
            .await
            .context("Java fall damage")?;
        let BotEvent::Player(PlayerPacket::Health { health, .. }) = health else {
            unreachable!()
        };
        let bed = pair
            .bed
            .wait_for(|e| matches!(e, bedrock::Event::Health(h) if *h < 20.), WAIT)
            .await
            .context("Bedrock fall damage")?;
        ensure!(
            health == 16.,
            "expected four damage on Java, got {}",
            20. - health
        );
        ensure!(
            bed == bedrock::Event::Health(health),
            "first health after the fall was {health} on Java and {bed:?} on Bedrock"
        );
        pair.leave().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_can_walk_inside_a_small_border() -> Result<()> {
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        server.run_console_command("worldborder set 8").await?;
        pair.java
            .wait_for(|event| matches!(event, BotEvent::BorderDiameter(8.)), WAIT)
            .await
            .context("Java world border")?;
        // Both players can still move on the inside of the new boundary.
        walk(&mut pair.java, server).await?;
        walk(&mut pair.bed, server).await?;
        pair.leave().await
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_and_java_receive_rain_after_joining() -> Result<()> {
    scenario(async |server, address| {
        let mut pair = Pair::join(server, address).await?;
        server.run_console_command("weather rain").await?;
        pair.java
            .wait_for(
                |event| matches!(event, BotEvent::Weather { thunder: false, level } if *level > 0.),
                WAIT,
            )
            .await
            .context("Java rain")?;
        pair.bed
            .wait_until(|s| s.rain > 0., WAIT)
            .await
            .context("Bedrock rain")?;
        server.run_console_command("weather thunder").await?;
        pair.java
            .wait_for(
                |event| matches!(event, BotEvent::Weather { thunder: true, level } if *level > 0.),
                WAIT,
            )
            .await
            .context("Java thunder")?;
        pair.bed
            .wait_until(|s| s.thunder > 0., WAIT)
            .await
            .context("Bedrock thunder")?;
        server.run_console_command("weather clear").await?;
        let mut cleared = [false; 2];
        pair.java
            .wait_for(
                |event| {
                    if let BotEvent::Weather { thunder, level } = event {
                        cleared[usize::from(*thunder)] = *level == 0.;
                    }
                    cleared == [true; 2]
                },
                WAIT,
            )
            .await
            .context("Java clear sky")?;
        pair.bed
            .wait_until(|s| s.rain == 0. && s.thunder == 0., WAIT)
            .await
            .context("Bedrock clear sky")?;
        pair.leave().await
    })
    .await
}
