//! Match presentation, player controls and interactions on [`Ctx`].
//!
//! `Some(player)` addresses one viewer, `None` the whole match. Durations
//! are in ticks. Player inputs arrive through [`crate::Game::input`]. A hit
//! is an observation of a decision the engine already made from the sides
//! and damage rules you set.
//!
//! Native tests can drive the same callbacks with `MockGame::<MyGame>::create(info)`.
//! Supply query answers through `game.mock()`, call `game.on_input(event)`, then
//! inspect `game.mock().take()`. The mock records requests in order. It does
//! not run a world or enforce the host's grants and budgets.

#[cfg(target_arch = "wasm32")]
use crate::bindings::atoll::game as host;
#[cfg(not(target_arch = "wasm32"))]
pub use crate::game::Runner as MockGame;
use crate::{
    Bar, BlockPos, Category, Ctx, Dust, HostError, PlayerId, Prop, PropTransform, Restrictions,
    Sound, Status, TitleCard, Vec3, Vitality, Weather,
};

impl Prop {
    /// An upright, life-size item using the frame transform and local light.
    pub fn new(item: impl Into<String>, at: Vec3) -> Self {
        Self {
            item: item.into(),
            at,
            yaw: 0.,
            pitch: 0.,
            scale: 1.,
            full_bright: false,
            transform: PropTransform::Fixed,
        }
    }
}

impl Sound {
    /// Play at the listener in the ambient channel, at normal volume and pitch.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            at: None,
            volume: 1.0,
            pitch: 1.0,
            channel: Category::Ambient,
        }
    }

    /// Place the sound in the match world.
    pub fn at(mut self, position: Vec3) -> Self {
        self.at = Some(position);
        self
    }
}

impl Dust {
    /// Dust of one RGB colour at a point, with no spread.
    pub fn point(start: Vec3, count: u16, color: u32) -> Self {
        Self {
            start,
            end: None,
            count,
            spread: 0.0,
            color,
        }
    }

    /// Distribute the particles along the line from the start to this endpoint.
    pub fn line_to(mut self, end: Vec3) -> Self {
        self.end = Some(end);
        self
    }
}

// Separate the native and guest paths at compile time. In particular a guest
// never allocates strings or keeps a transcript for the benefit of the mock.
macro_rules! call {
    ($live:expr, $mock:expr) => {{
        #[cfg(target_arch = "wasm32")]
        {
            $live
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            $mock
        }
    }};
}

pub(crate) use call;

impl Ctx {
    /// Resolve an optional item of this release to its kit ID (`kits`).
    pub fn released_item(&self, key: &str) -> Result<Option<String>, HostError> {
        call!(
            host::kits::released_item(key),
            Ok(self.mock.items.get(key).cloned())
        )
    }

    /// Replace a display slot (0–31) for one viewer or the match (`props`).
    pub fn show_prop(
        &self,
        slot: u8,
        viewer: Option<PlayerId>,
        body: Prop,
    ) -> Result<(), HostError> {
        call!(
            host::props::show(slot, viewer, &body),
            self.mock.record(Action::ShowProp(slot, viewer, body))
        )
    }

    /// Move a display over 0–59 client ticks, with angles in degrees (`props`).
    pub fn glide_prop(
        &self,
        slot: u8,
        to: Vec3,
        yaw: f32,
        pitch: f32,
        ticks: u8,
    ) -> Result<(), HostError> {
        call!(
            host::props::glide(slot, to, yaw, pitch, ticks),
            self.mock
                .record(Action::GlideProp(slot, to, yaw, pitch, ticks))
        )
    }

    /// Remove a display from its viewers, if present (`props`).
    pub fn remove_prop(&self, slot: u8) -> Result<(), HostError> {
        call!(
            host::props::remove(slot),
            self.mock.record(Action::RemoveProp(slot))
        )
    }

    /// Play a vanilla sound or a sound of the release (`sounds`).
    pub fn sound(&self, viewer: Option<PlayerId>, clip: Sound) -> Result<(), HostError> {
        call!(
            host::sounds::play(viewer, &clip),
            self.mock.record(Action::Sound(viewer, clip))
        )
    }

    /// Stop sounds matching both filters. Leave either filter open with `None` (`sounds`).
    pub fn stop_sound(
        &self,
        viewer: Option<PlayerId>,
        name: Option<&str>,
        channel: Option<Category>,
    ) -> Result<(), HostError> {
        call!(
            host::sounds::stop(viewer, name, channel),
            self.mock
                .record(Action::StopSound(viewer, name.map(str::to_owned), channel))
        )
    }

    /// Show a title and subtitle. Pass `None` for the card to clear it (`screen`).
    pub fn title(
        &self,
        viewer: Option<PlayerId>,
        card: Option<TitleCard>,
    ) -> Result<(), HostError> {
        call!(
            host::screen::title(viewer, card.as_ref()),
            self.mock.record(Action::Title(viewer, card))
        )
    }

    /// Show a release title HUD for 1–200 ticks, or text when the viewer
    /// disabled pictures or lacks its pack (`screen`). Clear with `title(viewer, None)`.
    pub fn picture(
        &self,
        viewer: Option<PlayerId>,
        hud: &str,
        fallback: &str,
        ticks: u32,
    ) -> Result<(), HostError> {
        call!(
            host::screen::picture(viewer, hud, fallback, ticks),
            self.mock
                .record(Action::Picture(viewer, hud.into(), fallback.into(), ticks))
        )
    }

    /// Write a short line above the hotbar (`screen`).
    pub fn action_bar(&self, viewer: Option<PlayerId>, text: &str) -> Result<(), HostError> {
        call!(
            host::screen::action_bar(viewer, text),
            self.mock.record(Action::ActionBar(viewer, text.into()))
        )
    }

    /// Show or replace a bar in slot 0 to 3, or remove it with `None` (`screen`).
    pub fn boss_bar(
        &self,
        viewer: Option<PlayerId>,
        slot: u8,
        value: Option<Bar>,
    ) -> Result<(), HostError> {
        call!(
            host::screen::boss_bar(viewer, slot, value.as_ref()),
            self.mock.record(Action::BossBar(viewer, slot, value))
        )
    }

    /// Show a cloud or line of RGB dust (`particles`).
    pub fn particles(&self, viewer: Option<PlayerId>, cloud: Dust) -> Result<(), HostError> {
        call!(
            host::particles::show(viewer, cloud),
            self.mock.record(Action::Particles(viewer, cloud))
        )
    }

    /// Add a status at level one or higher. Zero ticks removes it (`condition`).
    pub fn effect(
        &self,
        player: PlayerId,
        kind: Status,
        ticks: u32,
        level: u8,
    ) -> Result<(), HostError> {
        call!(
            host::condition::effect(player, kind, ticks, level),
            self.mock.record(Action::Effect(player, kind, ticks, level))
        )
    }

    /// Current and maximum health in points, two per heart (`condition`).
    pub fn health(&self, player: PlayerId) -> Result<Vitality, HostError> {
        call!(
            host::condition::health(player),
            self.mock
                .health
                .get(&player)
                .copied()
                .ok_or(HostError::InvalidHandle)
        )
    }

    /// Change both health values together (`condition`).
    pub fn set_health(&self, player: PlayerId, value: Vitality) -> Result<(), HostError> {
        call!(
            host::condition::set_health(player, value),
            self.mock.record(Action::SetHealth(player, value))
        )
    }

    /// Heal up to the player's maximum (`condition`).
    pub fn heal(&self, player: PlayerId, amount: f32) -> Result<(), HostError> {
        call!(
            host::condition::heal(player, amount),
            self.mock.record(Action::Heal(player, amount))
        )
    }

    /// Push a player with a velocity in blocks per tick (`condition`).
    pub fn push(&self, player: PlayerId, velocity: Vec3) -> Result<(), HostError> {
        call!(
            host::condition::push(player, velocity),
            self.mock.record(Action::Push(player, velocity))
        )
    }

    /// Push upward and prevent fall damage on the resulting landing (`condition`).
    /// Velocity is in blocks per tick and must have a positive vertical component.
    pub fn leap(&self, player: PlayerId, velocity: Vec3) -> Result<(), HostError> {
        call!(
            host::condition::leap(player, velocity),
            self.mock.record(Action::Leap(player, velocity))
        )
    }

    /// Hold a player still or release them (`condition`).
    pub fn hold(&self, player: PlayerId, still: bool) -> Result<(), HostError> {
        call!(
            host::condition::hold(player, still),
            self.mock.record(Action::Hold(player, still))
        )
    }

    /// Hide or reveal a player to one viewer or the match (`visibility`).
    pub fn hide(
        &self,
        player: PlayerId,
        viewer: Option<PlayerId>,
        hidden: bool,
    ) -> Result<(), HostError> {
        call!(
            host::visibility::hide(player, viewer, hidden),
            self.mock.record(Action::Hide(player, viewer, hidden))
        )
    }

    /// Turn a player's glow on or off for one viewer (`visibility`).
    pub fn glow(&self, player: PlayerId, viewer: PlayerId, glowing: bool) -> Result<(), HostError> {
        call!(
            host::visibility::glow(player, viewer, glowing),
            self.mock.record(Action::Glow(player, viewer, glowing))
        )
    }

    /// Assign a side from 0 to 15. Players start on side zero (`combat`).
    pub fn side(&self, player: PlayerId, team: u8) -> Result<(), HostError> {
        call!(
            host::combat::side(player, team),
            self.mock.record(Action::Side(player, team))
        )
    }

    /// Set whether attackers on `from` can hurt players on `to` (`combat`).
    pub fn allow_damage(&self, from: u8, to: u8, damage: bool) -> Result<(), HostError> {
        call!(
            host::combat::allow(from, to, damage),
            self.mock.record(Action::AllowDamage(from, to, damage))
        )
    }

    /// Require a main-hand item to damage other players or count swings (`combat`).
    /// Pass a vanilla item name, a released item ID or `None` to clear the rule.
    pub fn require_weapon(&self, player: PlayerId, item: Option<&str>) -> Result<(), HostError> {
        call!(
            host::combat::require_weapon(player, item),
            self.mock
                .record(Action::RequireWeapon(player, item.map(str::to_owned)))
        )
    }

    /// Intercept lethal hits. On [`crate::InputEvent::Down`], call [`Self::watch`]
    /// or [`Self::revive`] to decide what happens next (`combat`, `events`, `watching`).
    pub fn intercept(&self, enabled: bool) -> Result<(), HostError> {
        call!(
            host::combat::intercept(enabled),
            self.mock.record(Action::Intercept(enabled))
        )
    }

    /// Move a player into or out of spectator mode (`watching`).
    pub fn watch(&self, player: PlayerId, enabled: bool) -> Result<(), HostError> {
        call!(
            host::watching::watch(player, enabled),
            self.mock.record(Action::Watch(player, enabled))
        )
    }

    /// Return a downed player to play at this position (`watching`).
    pub fn revive(&self, player: PlayerId, at: Vec3) -> Result<(), HostError> {
        call!(
            host::watching::revive(player, at),
            self.mock.record(Action::Revive(player, at))
        )
    }

    /// Read a block state ID in the match world (`world-view`).
    pub fn block(&self, pos: BlockPos) -> Result<u32, HostError> {
        call!(
            host::world_view::block(pos),
            self.mock
                .blocks
                .get(&[pos.x, pos.y, pos.z])
                .copied()
                .ok_or(HostError::InvalidArgument)
        )
    }

    /// Resolve a state such as `minecraft:candle[candles=3,lit=true]` (`world-view`).
    pub fn block_state(&self, name: &str) -> Result<u32, HostError> {
        call!(
            host::world_view::state(name),
            self.mock
                .states
                .get(name)
                .copied()
                .ok_or(HostError::InvalidArgument)
        )
    }

    /// Whether a standing player fits here on a safe, loaded floor (`world-view`).
    pub fn can_stand(&self, at: Vec3) -> Result<bool, HostError> {
        call!(host::world_view::can_stand(at), {
            let _ = at;
            Ok(!self.mock.unsafe_ground)
        })
    }

    /// The direction a player faces (`world-view`).
    pub fn look(&self, player: PlayerId) -> Result<Vec3, HostError> {
        call!(
            host::world_view::look(player),
            self.mock
                .look
                .get(&player)
                .copied()
                .ok_or(HostError::InvalidHandle)
        )
    }

    /// Sneaking, sprinting and a wrapping main-hand swing counter (`world-view`).
    /// Compare consecutive samples for the same player. A simulator can omit them.
    pub fn motion(&self, player: PlayerId) -> Result<Option<(bool, bool, u32)>, HostError> {
        call!(
            host::world_view::motion(player),
            Ok(self.mock.motion.get(&player).copied())
        )
    }

    /// Whether a ray up to 32 blocks long crosses only passable terrain (`world-view`).
    /// Equal endpoints test one point. Unknown blocks occlude the ray.
    pub fn line_clear(&self, start: Vec3, end: Vec3) -> Result<bool, HostError> {
        call!(host::world_view::line_clear(start, end), {
            let _ = (start, end);
            Ok(!self.mock.obstructed)
        })
    }

    /// Whether a moving arrow crossed a sphere this tick (`world-view`).
    pub fn arrow_crossed(&self, centre: Vec3, radius: f64) -> Result<bool, HostError> {
        call!(host::world_view::arrow_crossed(centre, radius), {
            let _ = (centre, radius);
            Ok(self.mock.arrow_crossed)
        })
    }

    /// Find a destination up to `distance` blocks away, stopping before a wall (`world-view`).
    pub fn free_way(&self, start: Vec3, direction: Vec3, distance: f64) -> Result<Vec3, HostError> {
        call!(host::world_view::free_way(start, direction, distance), {
            self.mock
                .record(Action::FreeWay(start, direction, distance))?;
            self.mock.destination.ok_or(HostError::InvalidArgument)
        })
    }

    /// Prevent moving or dropping the contents of a kit slot, or unlock it (`items`).
    pub fn lock_slot(&self, player: PlayerId, slot: u8, locked: bool) -> Result<(), HostError> {
        call!(
            host::items::lock(player, slot, locked),
            self.mock.record(Action::LockSlot(player, slot, locked))
        )
    }

    /// Show an item cooldown. Zero ticks clears it (`items`).
    pub fn item_cooldown(&self, player: PlayerId, item: &str, ticks: u32) -> Result<(), HostError> {
        call!(
            host::items::cooldown(player, item, ticks),
            self.mock
                .record(Action::ItemCooldown(player, item.into(), ticks))
        )
    }

    /// Set the match restrictions together (`rules`).
    pub fn restrict(&self, limits: Restrictions) -> Result<(), HostError> {
        call!(
            host::rules::restrict(limits),
            self.mock.record(Action::Restrict(limits))
        )
    }

    /// Set fixed time of day and weather (`rules`).
    pub fn sky(&self, time: u32, climate: Weather) -> Result<(), HostError> {
        call!(
            host::rules::sky(time, climate),
            self.mock.record(Action::Sky(time, climate))
        )
    }

    /// Show lightning at a position in the match (`rules`).
    pub fn lightning(&self, at: Vec3) -> Result<(), HostError> {
        call!(
            host::rules::lightning(at),
            self.mock.record(Action::Lightning(at))
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::{Action, Mock};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, BTreeSet},
    };

    use super::*;

    /// One request in a native test. Arguments are in the same order as
    /// on the corresponding [`Ctx`] method.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Action {
        /// [`Ctx::show_prop`]
        ShowProp(u8, Option<PlayerId>, Prop),
        /// [`Ctx::glide_prop`]
        GlideProp(u8, Vec3, f32, f32, u8),
        /// [`Ctx::remove_prop`]
        RemoveProp(u8),
        /// [`Ctx::sound`]
        Sound(Option<PlayerId>, Sound),
        /// [`Ctx::stop_sound`]
        StopSound(Option<PlayerId>, Option<String>, Option<Category>),
        /// [`Ctx::title`]
        Title(Option<PlayerId>, Option<TitleCard>),
        /// [`Ctx::picture`]
        Picture(Option<PlayerId>, String, String, u32),
        /// [`Ctx::action_bar`]
        ActionBar(Option<PlayerId>, String),
        /// [`Ctx::boss_bar`]
        BossBar(Option<PlayerId>, u8, Option<Bar>),
        /// [`Ctx::particles`]
        Particles(Option<PlayerId>, Dust),
        /// [`Ctx::effect`]
        Effect(PlayerId, Status, u32, u8),
        /// [`Ctx::set_health`]
        SetHealth(PlayerId, Vitality),
        /// [`Ctx::heal`]
        Heal(PlayerId, f32),
        /// [`Ctx::push`]
        Push(PlayerId, Vec3),
        /// [`Ctx::leap`]
        Leap(PlayerId, Vec3),
        /// [`Ctx::hold`]
        Hold(PlayerId, bool),
        /// [`Ctx::hide`]
        Hide(PlayerId, Option<PlayerId>, bool),
        /// [`Ctx::glow`]
        Glow(PlayerId, PlayerId, bool),
        /// [`Ctx::side`]
        Side(PlayerId, u8),
        /// [`Ctx::allow_damage`]
        AllowDamage(u8, u8, bool),
        /// [`Ctx::require_weapon`]
        RequireWeapon(PlayerId, Option<String>),
        /// [`Ctx::intercept`]
        Intercept(bool),
        /// [`Ctx::watch`]
        Watch(PlayerId, bool),
        /// [`Ctx::revive`]
        Revive(PlayerId, Vec3),
        /// [`Ctx::free_way`]
        FreeWay(Vec3, Vec3, f64),
        /// [`Ctx::lock_slot`]
        LockSlot(PlayerId, u8, bool),
        /// [`Ctx::item_cooldown`]
        ItemCooldown(PlayerId, String, u32),
        /// [`Ctx::restrict`]
        Restrict(Restrictions),
        /// [`Ctx::sky`]
        Sky(u32, Weather),
        /// [`Ctx::lightning`]
        Lightning(Vec3),
        /// [`Ctx::log`]
        Log(String),
        /// [`Ctx::broadcast`] or [`Ctx::send`]
        Message(Option<PlayerId>, String),
        /// [`Ctx::teleport`]
        Teleport(PlayerId, Vec3),
        /// [`Ctx::equip`]
        Equip(
            PlayerId,
            String,
            Vec<crate::bindings::atoll::game::kits::KitSlot>,
        ),
        /// [`Ctx::show_figure`] or [`Ctx::remove_figure`]
        Figure(String, bool),
        /// [`Ctx::after`], including the timer ID returned to the game.
        After(u32, u32, u32),
        /// [`Ctx::cancel`]
        Cancel(u32),
        /// [`Ctx::commit`]
        Commit(crate::progress::Outcome),
        /// [`Ctx::finish_round`]
        FinishRound,
    }

    /// The native test double for one game's [`Ctx`] methods. Set query
    /// answers before the callback. Updates take effect only when the test
    /// changes those answers. Supply timer callbacks with `on_event`.
    #[derive(Debug, Default)]
    pub struct Mock {
        /// Previous round counts returned by [`Ctx::rounds_since_stat`].
        pub stat_ages: BTreeMap<(PlayerId, String), u32>,
        /// Permanent item IDs by release key.
        pub items: BTreeMap<String, String>,
        /// Snapshot returned by [`Ctx::position`].
        pub positions: BTreeMap<PlayerId, Vec3>,
        /// Snapshot returned by [`Ctx::look`].
        pub look: BTreeMap<PlayerId, Vec3>,
        /// Player movement and swing samples for [`Ctx::motion`].
        pub motion: BTreeMap<PlayerId, (bool, bool, u32)>,
        /// Obstruct every [`Ctx::line_clear`] ray.
        pub obstructed: bool,
        /// Return false for [`Ctx::can_stand`] queries.
        pub unsafe_ground: bool,
        /// Answer for [`Ctx::arrow_crossed`].
        pub arrow_crossed: bool,
        /// Snapshot returned by [`Ctx::health`].
        pub health: BTreeMap<PlayerId, Vitality>,
        /// State IDs at block coordinates.
        pub blocks: BTreeMap<[i32; 3], u32>,
        /// State IDs by name, including any properties.
        pub states: BTreeMap<String, u32>,
        /// Endpoint returned by [`Ctx::free_way`].
        pub destination: Option<Vec3>,
        /// Refuse the next recorded request with this error, then resume accepting calls.
        pub refuse_next: Cell<Option<HostError>>,
        actions: RefCell<Vec<Action>>,
        next_timer: Cell<u32>,
        timers: RefCell<BTreeSet<u32>>,
    }

    impl Mock {
        /// Drain the requests made since the last call.
        pub fn take(&mut self) -> Vec<Action> {
            std::mem::take(self.actions.get_mut())
        }

        pub(crate) fn record(&self, action: Action) -> Result<(), HostError> {
            if let Some(error) = self.refuse_next.take() {
                return Err(error);
            }
            self.actions.borrow_mut().push(action);
            Ok(())
        }

        pub(crate) fn after(&self, ticks: u32, tag: u32) -> Result<u32, HostError> {
            let id = self
                .next_timer
                .get()
                .checked_add(1)
                .ok_or(HostError::LimitExceeded)?;
            self.record(Action::After(ticks, tag, id))?;
            self.next_timer.set(id);
            self.timers.borrow_mut().insert(id);
            Ok(id)
        }

        pub(crate) fn cancel(&self, id: u32) -> Result<bool, HostError> {
            self.record(Action::Cancel(id))?;
            Ok(self.timers.borrow_mut().remove(&id))
        }

        pub(crate) fn fired(&mut self, id: u32) {
            self.timers.get_mut().remove(&id);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::{
        BlockUse, DownInfo, Game, GameEvent, HitInfo, InputEvent, ItemUse, MatchInfo, Player,
        TimerFired,
    };

    #[derive(Default)]
    struct Trial {
        last_error: Option<HostError>,
    }

    impl Game for Trial {
        fn new(_: &Ctx) -> Result<Self, String> {
            Ok(Self::default())
        }

        fn player_joined(&mut self, ctx: &Ctx, player: PlayerId) {
            self.last_error = ctx.lock_slot(player, 0, true).err();
        }

        fn input(&mut self, ctx: &Ctx, event: InputEvent) {
            let result = match event {
                InputEvent::ItemUsed(used) => ctx
                    .item_cooldown(used.player, &used.item, 20)
                    .and_then(|()| ctx.look(used.player))
                    .and_then(|direction| ctx.free_way(ctx.position(used.player)?, direction, 4.0))
                    .and_then(|at| ctx.teleport(used.player, at)),
                InputEvent::BlockUsed(used) => ctx.block(used.pos).and_then(|id| {
                    if id == ctx.block_state("minecraft:stone")? {
                        ctx.sound(Some(used.player), Sound::new("minecraft:block.stone.step"))?;
                    }
                    Ok(())
                }),
                InputEvent::Hit(hit) => {
                    ctx.action_bar(Some(hit.player), &format!("-{}", hit.damage))
                }
                InputEvent::Down(down) => ctx.watch(down.player, true),
            };
            self.last_error = result.err();
        }
    }

    fn trial() -> Result<MockGame<Trial>, String> {
        MockGame::create(MatchInfo {
            match_id: 7,
            seed: 1,
            game: "trial".into(),
            version: "1".into(),
            settings: vec![],
        })
    }

    #[test]
    fn native_callbacks_keep_a_private_ordered_transcript() -> Result<(), String> {
        let mut game = trial()?;
        let mut other = trial()?;
        let player = 3;
        let start = Vec3 {
            x: 0.0,
            y: 1.0,
            z: 2.0,
        };
        let direction = Vec3 {
            x: 1.0,
            y: 0.0,
            z: 0.0,
        };
        let end = Vec3 { x: 1.5, ..start };
        let mock = game.mock();
        mock.positions.insert(player, start);
        mock.look.insert(player, direction);
        mock.destination = Some(end);
        mock.blocks.insert([1, 2, 3], 1);
        mock.states.insert("minecraft:stone".into(), 1);
        game.player_joined(Player {
            id: player,
            name: "One".into(),
        });
        game.on_input(InputEvent::ItemUsed(ItemUse {
            player,
            item: "minecraft:stick".into(),
            slot: 0,
        }));
        game.on_input(InputEvent::BlockUsed(BlockUse {
            player,
            pos: BlockPos { x: 1, y: 2, z: 3 },
        }));
        game.on_input(InputEvent::Hit(HitInfo {
            player,
            attacker: Some(2),
            damage: 4.0,
        }));
        game.on_input(InputEvent::Down(DownInfo {
            player,
            attacker: Some(2),
        }));
        assert_eq!(game.game().last_error, None);
        assert!(other.mock().take().is_empty());
        assert_eq!(
            game.mock().take(),
            [
                Action::LockSlot(player, 0, true),
                Action::ItemCooldown(player, "minecraft:stick".into(), 20),
                Action::FreeWay(start, direction, 4.0),
                Action::Teleport(player, end),
                Action::Sound(Some(player), Sound::new("minecraft:block.stone.step")),
                Action::ActionBar(Some(player), "-4".into()),
                Action::Watch(player, true),
            ]
        );
        assert!(game.mock().take().is_empty());
        Ok(())
    }

    #[test]
    fn authors_can_test_a_refusal_before_any_effect() -> Result<(), String> {
        let mut game = trial()?;
        game.mock().refuse_next.set(Some(HostError::Denied));
        game.player_joined(Player {
            id: 1,
            name: "One".into(),
        });
        assert_eq!(game.game().last_error, Some(HostError::Denied));
        assert!(game.mock().take().is_empty());
        game.player_joined(Player {
            id: 2,
            name: "Two".into(),
        });
        assert_eq!(game.game().last_error, None);
        assert_eq!(game.mock().take(), [Action::LockSlot(2, 0, true)]);
        Ok(())
    }

    #[test]
    fn a_fired_mock_timer_is_no_longer_pending() -> Result<(), String> {
        let mut game = trial()?;
        let id = game.mock().after(2, 7).map_err(|e| format!("{e:?}"))?;
        game.on_event(GameEvent::Timer(TimerFired { id, tag: 7 }));
        assert_eq!(game.mock().cancel(id), Ok(false));
        Ok(())
    }
}
