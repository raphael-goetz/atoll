//! Match-local commands shared by the component host and engine adapter.
//! All players are authenticated engine identities, never guest handles.

use uuid::Uuid;

/// Static lobby bounds shared by map selection and the running server.
#[derive(Clone, Copy, Debug)]
pub struct LobbyBorder {
    center: [f64; 2],
    radius: f64,
}

impl LobbyBorder {
    /// Width in blocks when the server does not specify a diameter.
    pub const DEFAULT_DIAMETER: u32 = 512;

    /// The border is centered on the middle of the shared spawn block.
    pub fn new([x, y, z]: [i32; 3], diameter: u32) -> Option<Self> {
        let center = [x, z].map(|v| f64::from(v) + 0.5);
        let radius = f64::from(diameter) / 2.;
        (diameter >= 2
            && (-64..=318).contains(&y)
            && center.iter().all(|v| v.abs() + radius <= 29_999_984.))
        .then_some(Self { center, radius })
    }

    /// Leave room for the player's full width, including at a fractional start.
    pub fn admits(&self, [x, y, z]: [f64; 3]) -> bool {
        (-63.0..319.0).contains(&y)
            && (x - self.center[0]).abs() + 0.3 <= self.radius
            && (z - self.center[1]).abs() + 0.3 <= self.radius
    }
}

/// Maximum width and depth of a match with map lighting, in chunks.
pub const LIT_MAP_SIDE: u32 = 24;

/// Stored overworld terrain, including any gaps between occupied region slots.
/// Deployment checks the immutable index. The server checks the mounted files.
#[derive(Default)]
pub struct LitMap {
    bounds: Option<([i32; 2], [i32; 2])>,
}

/// A lit match must fit in memory before players can enter.
#[derive(Debug, thiserror::Error)]
#[error(
    "Map lighting requires the stored overworld to fit within {LIT_MAP_SIDE} by {LIT_MAP_SIDE} chunks"
)]
pub struct LitMapTooLarge;

impl LitMap {
    /// Add one occupied slot of a 32 by 32 region and return its chunk coordinates.
    pub fn include(&mut self, region: [i32; 2], slot: usize) -> Result<[i32; 2], LitMapTooLarge> {
        if slot >= 1024 {
            return Err(LitMapTooLarge);
        }
        let coordinate = |r: i32, offset: usize| {
            r.checked_mul(32)
                .and_then(|v| v.checked_add(offset as i32))
                .filter(|v| (-1_875_000..1_875_000).contains(v))
                .ok_or(LitMapTooLarge)
        };
        let pos = [
            coordinate(region[0], slot % 32)?,
            coordinate(region[1], slot / 32)?,
        ];
        let (mut min, mut max) = self.bounds.unwrap_or((pos, pos));
        for axis in 0..2 {
            min[axis] = min[axis].min(pos[axis]);
            max[axis] = max[axis].max(pos[axis]);
            if max[axis].abs_diff(min[axis]) >= LIT_MAP_SIDE {
                return Err(LitMapTooLarge);
            }
        }
        self.bounds = Some((min, max));
        Ok(pos)
    }

    /// Include a ring of air. Light travels at most 14 blocks horizontally.
    pub fn pinned_chunks(&self) -> impl Iterator<Item = [i32; 2]> {
        self.bounds
            .into_iter()
            .flat_map(|([x, z], [right, bottom])| {
                (x - 1..=right + 1).flat_map(move |cx| (z - 1..=bottom + 1).map(move |cz| [cx, cz]))
            })
    }
}

#[test]
fn lit_map_includes_holes_and_corners_across_negative_region_boundaries() {
    let mut map = LitMap::default();
    assert_eq!(map.pinned_chunks().count(), 0);
    assert_eq!(map.include([-1, -1], 20 + 20 * 32).unwrap(), [-12, -12]);
    assert_eq!(map.include([0, 0], 11 + 11 * 32).unwrap(), [11, 11]);
    assert_eq!(map.pinned_chunks().count(), 26 * 26);
    assert!(map.pinned_chunks().any(|pos| pos == [-13, 12]));
    assert!(map.include([0, 0], 12).is_err());
    assert!(map.include([0, 0], 12 * 32).is_err());
    assert!(map.include([i32::MAX, 0], 0).is_err());
    assert!(map.include([0, 0], 1024).is_err());
}

/// Client mixer channel, in protocol order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    /// Master output.
    Master,
    /// Background music.
    Music,
    /// Jukeboxes and note blocks.
    Record,
    /// Rain and thunder.
    Weather,
    /// Blocks and mechanisms.
    Block,
    /// Hostile creatures.
    Hostile,
    /// Passive creatures.
    Neutral,
    /// Player actions.
    Player,
    /// Environmental ambience.
    Ambient,
    /// Voice and speech.
    Voice,
}

/// Colour of a boss bar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BarColor {
    /// Pink.
    Pink,
    /// Blue.
    Blue,
    /// Red.
    Red,
    /// Green.
    Green,
    /// Yellow.
    Yellow,
    /// Purple.
    Purple,
    /// White.
    White,
}

/// A title and its duration in ticks.
#[derive(Clone, Debug, PartialEq)]
pub struct TitleCard {
    /// Large line in the middle of the screen.
    pub text: String,
    /// Smaller line below the title.
    pub subtitle: String,
    /// Ticks to reach full opacity.
    pub fade_in: u32,
    /// Ticks at full opacity.
    pub stay: u32,
    /// Ticks to fade out.
    pub fade_out: u32,
}

/// A named progress indicator. Progress runs from zero to one.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// Label above the progress indicator.
    pub text: String,
    /// Client bar colour.
    pub color: BarColor,
    /// Filled fraction in the inclusive range 0–1.
    pub progress: f32,
}

/// Weather fixed for a match.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Weather {
    /// No precipitation.
    Clear,
    /// Precipitation without thunder.
    Rain,
    /// Thunderstorm.
    Thunder,
}

/// Opt-in restrictions. False leaves the normal engine rule in force.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Restrictions {
    /// Suspend exhaustion and hunger depletion.
    pub no_hunger: bool,
    /// Disable natural regeneration from food.
    pub no_healing: bool,
    /// Keep inventory on death and prevent new item drops.
    pub no_drops: bool,
    /// Prevent players breaking terrain.
    pub no_breaking: bool,
    /// Prevent players placing blocks.
    pub no_placing: bool,
}

/// Model transform of a displayed item.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PropTransform {
    /// As worn on a head.
    Head,
    /// As shown in an item frame.
    Fixed,
}

/// An item display with no collision or interaction surface.
#[derive(Clone, Debug, PartialEq)]
pub struct PropBody {
    /// Vanilla registry key or release content ID.
    pub item: String,
    /// Match-world coordinates.
    pub at: [f64; 3],
    /// Minecraft yaw in degrees.
    pub yaw: f32,
    /// Minecraft pitch in degrees.
    pub pitch: f32,
    /// Uniform model scale.
    pub scale: f32,
    /// Force maximum sky and block light.
    pub full_bright: bool,
    /// Which transform from the item model to use.
    pub transform: PropTransform,
}

/// A change to one match-local item display.
#[derive(Clone, Debug, PartialEq)]
pub enum PropChange {
    /// Replace the display.
    Show(PropBody),
    /// Interpolate on the client to a new pose.
    Glide {
        /// Target in match-world coordinates.
        to: [f64; 3],
        /// Target yaw in degrees.
        yaw: f32,
        /// Target pitch in degrees.
        pitch: f32,
        /// Client interpolation duration. Zero snaps.
        ticks: u8,
    },
    /// Discard this display for all its viewers.
    Remove,
}

/// Grace period for boss bars and sounds without an explicit duration.
pub const ROUND_END_CUE_TICKS: u64 = 100;

/// A command for one viewer, or the whole match if the viewer is absent.
#[derive(Clone, Debug, PartialEq)]
pub enum Presentation {
    /// Control a packet-only item display.
    Prop {
        /// Match-local index from zero to 31.
        slot: u8,
        /// A single connection or the match.
        viewer: Option<Uuid>,
        /// Appearance or movement.
        change: PropChange,
    },
    /// Play a vanilla sound event or a sound of the active release.
    Play {
        /// Listener, or the match.
        viewer: Option<Uuid>,
        /// Event key. An omitted namespace means Minecraft.
        name: String,
        /// World position, or each listener's own position.
        at: Option<[f64; 3]>,
        /// Gain from zero to four.
        volume: f32,
        /// Playback rate from half to double speed.
        pitch: f32,
        /// Mixer category.
        channel: Category,
    },
    /// Stop the game's matching sounds. Both filters are optional.
    Stop {
        /// Listener, or the match.
        viewer: Option<Uuid>,
        /// Limit the stop to one event.
        name: Option<String>,
        /// Limit the stop to one mixer category.
        channel: Option<Category>,
    },
    /// Borrow or release the central title surface.
    Title {
        /// Recipient, or the match.
        viewer: Option<Uuid>,
        /// None releases the title.
        card: Option<TitleCard>,
    },
    /// Temporarily borrow the title for an image in a released HUD.
    Picture {
        /// Recipient, or the match.
        viewer: Option<Uuid>,
        /// Namespaced key of a title HUD.
        hud: String,
        /// Text for viewers without this pack or with pictures disabled.
        fallback: String,
        /// Duration in game ticks.
        ticks: u32,
    },
    /// Write above the hotbar.
    ActionBar {
        /// Recipient, or the match.
        viewer: Option<Uuid>,
        /// Empty releases the surface.
        text: String,
    },
    /// Set or remove one progress indicator.
    BossBar {
        /// Recipient, or the match.
        viewer: Option<Uuid>,
        /// Match-local index from zero to three.
        slot: u8,
        /// None removes this bar.
        value: Option<Bar>,
    },
    /// A burst or line of coloured particles.
    Dust {
        /// Recipient, or the match.
        viewer: Option<Uuid>,
        /// Burst origin or beginning of the line.
        start: [f64; 3],
        /// End of a line, absent for bursts.
        end: Option<[f64; 3]>,
        /// Total samples, including both endpoints of a line.
        count: u16,
        /// Random offset scale in blocks.
        spread: f32,
        /// Packed RGB in the low 24 bits.
        color: u32,
    },
    /// Replace the set of gameplay restrictions.
    Restrict(Restrictions),
    /// Fix the world's clock and weather.
    Sky {
        /// Time of day in ticks, 0–23999.
        time: u32,
        /// Weather to show until the next change.
        climate: Weather,
    },
    /// Flash a visual bolt without damage or fire.
    Lightning {
        /// Base of the bolt in world coordinates.
        at: [f64; 3],
    },
}

/// A timed status, with a one-based level.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub enum Status {
    /// Pulsing darkness.
    Darkness,
    /// Reduced sight distance.
    Blindness,
    /// Lower movement speed.
    Slowness,
    /// Higher movement speed.
    Speed,
    /// Vanilla invisibility, distinct from hiding the entire body per viewer.
    Invisibility,
    /// Increased melee damage.
    Strength,
    /// Reduced melee damage.
    Weakness,
    /// Periodic healing.
    Regeneration,
    /// Increased jump height.
    JumpBoost,
    /// Reduced incoming damage.
    Resistance,
    /// Improved vision in darkness.
    NightVision,
}

/// A change to a player or to the damage table of this match.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerAction {
    /// Apply, replace or remove a timed status.
    Effect {
        /// Affected player.
        player: Uuid,
        /// Vanilla status.
        kind: Status,
        /// Remaining ticks, zero to remove.
        ticks: u32,
        /// One-based strength.
        level: u8,
    },
    /// Set health and its limit together.
    Health {
        /// Affected player.
        player: Uuid,
        /// Positive health in half hearts.
        current: f32,
        /// Maximum health in half hearts.
        maximum: f32,
    },
    /// Add health up to the current maximum.
    Heal {
        /// Recipient of healing.
        player: Uuid,
        /// Positive number of health points.
        amount: f32,
    },
    /// Replace a player's velocity.
    Push {
        /// Affected player.
        player: Uuid,
        /// Blocks per tick along each axis.
        velocity: [f64; 3],
    },
    /// Launch a player upward without fall damage on that landing.
    Leap {
        /// Affected player.
        player: Uuid,
        /// Blocks per tick along each axis, with positive vertical speed.
        velocity: [f64; 3],
    },
    /// Acquire or release a movement lock.
    Hold {
        /// Affected player.
        player: Uuid,
        /// True while the player must stay in place.
        still: bool,
    },
    /// Change whether other players can see a body and its equipment.
    Hide {
        /// Subject of the visibility change.
        player: Uuid,
        /// One other player, or everyone.
        viewer: Option<Uuid>,
        /// True hides the subject from this audience.
        hidden: bool,
    },
    /// Override the outline for exactly one viewer.
    Glow {
        /// Subject of the outline.
        player: Uuid,
        /// Other player who sees the outline.
        viewer: Uuid,
        /// True adds an outline, false releases the override.
        glowing: bool,
    },
    /// Assign a player to a combat side.
    Side {
        /// Player joining the side.
        player: Uuid,
        /// Side index from zero to fifteen.
        team: u8,
    },
    /// Set one cell in the directional damage table.
    Allow {
        /// Attacking side.
        from: u8,
        /// Defending side.
        to: u8,
        /// True permits damage subject to the engine's usual rules.
        damage: bool,
    },
    /// Restrict outgoing player damage and counted swings to one main-hand item.
    RequireWeapon {
        /// Player whose attacks are checked.
        player: Uuid,
        /// Vanilla item name or released item ID. None removes the restriction.
        item: Option<String>,
    },
    /// Choose how lethal hits are handled for the whole match.
    Intercept {
        /// True keeps the victim alive until the game chooses a role.
        enabled: bool,
    },
    /// Enter or leave the spectator role.
    Watch {
        /// Player changing roles.
        player: Uuid,
        /// True to watch, false to return to the saved location.
        enabled: bool,
    },
    /// Return a player to play at full health.
    Revive {
        /// Returning player.
        player: Uuid,
        /// New position in the match.
        at: [f64; 3],
    },
    /// Change whether the owner may move a kit slot's contents.
    Lock {
        /// Owner of the inventory.
        player: Uuid,
        /// Inventory slot, zero through forty.
        slot: u8,
        /// True blocks moves and drops.
        locked: bool,
    },
    /// Set a visible cooldown on an item group.
    Cooldown {
        /// Owner of the inventory.
        player: Uuid,
        /// Namespaced vanilla item name.
        item: String,
        /// Duration in ticks, zero to clear.
        ticks: u32,
    },
}

/// An observation captured by the engine before the guest's next tick.
#[derive(Clone, Debug, PartialEq)]
pub enum MatchInput {
    /// The player used an item held in either hand.
    ItemUsed {
        /// Player using the item.
        player: Uuid,
        /// Actual item name or content ID.
        item: String,
        /// Hotbar index, or forty for the off hand.
        slot: u8,
    },
    /// The player used a block.
    BlockUsed {
        /// Player who clicked.
        player: Uuid,
        /// Block under the crosshair.
        pos: [i32; 3],
    },
    /// A damaging hit passed the side rules.
    Hit {
        /// Victim of the hit.
        player: Uuid,
        /// Attacking player, if still available.
        attacker: Option<Uuid>,
        /// Damage to health after mitigation.
        damage: f32,
    },
    /// A lethal hit, including an intercepted one.
    Down {
        /// Downed player.
        player: Uuid,
        /// Attacking player, if still available.
        attacker: Option<Uuid>,
    },
}

/// Bounded, read-only access to the loaded blocks of one arena generation.
/// Implementations never generate chunks, fetch data from disk or wait for a tick.
pub trait WorldView: Send + Sync {
    /// False as soon as the arena replaces or removes this world.
    fn current(&self) -> bool {
        true
    }
    /// Whether a release item can be displayed on this map.
    fn release_prop(&self, _id: crate::ContentId) -> bool {
        false
    }
    /// Is this vanilla item or released content ID available here?
    fn kit_item(&self, name: &str) -> bool;
    /// Resolve a release key to a permanent item ID. A bare simulation has no pack.
    fn released_item(&self, _key: &str) -> Option<String> {
        None
    }
    /// Check the count before replacing any part of an inventory.
    fn kit_stack(&self, name: &str, _count: u8) -> bool {
        self.kit_item(name)
    }
    /// Resolve a vanilla name with optional block properties.
    fn state(&self, name: &str) -> Option<u16>;
    /// Current sneak and sprint flags and a per-connection main-hand swing counter.
    fn motion(&self, _player: Uuid) -> Option<(bool, bool, u32)> {
        None
    }
    /// Did a moving arrow pass through this sphere during the sampled tick?
    fn arrow_crossed(&self, _centre: [f64; 3], _radius: f64) -> bool {
        false
    }
    /// Whether a standing player fits on a safe, loaded floor. Views
    /// without terrain information cannot confirm a landing.
    fn can_stand(&self, _at: [f64; 3]) -> bool {
        false
    }
    /// State and whether a player's body can occupy this block. Missing is solid.
    fn block(&self, pos: [i32; 3]) -> Option<(u16, bool)>;
    /// Can the segment from `start` to `start + delta` miss every collision
    /// shape of this occupied cell? Both vectors use world coordinates.
    /// Views without shape data treat occupied cells as full cubes.
    fn sight_through(
        &self,
        _state: u16,
        _pos: [i32; 3],
        _start: [f64; 3],
        _delta: [f64; 3],
    ) -> bool {
        false
    }
}
