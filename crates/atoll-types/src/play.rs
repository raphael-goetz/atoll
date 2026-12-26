//! Match-local commands shared by the component host and engine adapter.
//! All players are authenticated engine identities, never guest handles.

use uuid::Uuid;

/// Client mixer channel, in protocol order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(missing_docs)]
pub enum Category {
    Master,
    Music,
    Record,
    Weather,
    Block,
    Hostile,
    Neutral,
    Player,
    Ambient,
    Voice,
}

/// Colour of a boss bar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(missing_docs)]
pub enum BarColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

/// A title and its duration in ticks.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub struct TitleCard {
    pub text: String,
    pub subtitle: String,
    pub fade_in: u32,
    pub stay: u32,
    pub fade_out: u32,
}

/// A named progress indicator. Progress runs from zero to one.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub struct Bar {
    pub text: String,
    pub color: BarColor,
    pub progress: f32,
}

/// Weather fixed for a match.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(missing_docs)]
pub enum Weather {
    Clear,
    Rain,
    Thunder,
}

/// Opt-in restrictions. False leaves the normal engine rule in force.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[allow(missing_docs)]
pub struct Restrictions {
    pub no_hunger: bool,
    pub no_healing: bool,
    pub no_drops: bool,
    pub no_breaking: bool,
    pub no_placing: bool,
}

/// A command for one viewer, or the whole match if the viewer is absent.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum Presentation {
    Play {
        viewer: Option<Uuid>,
        name: String,
        at: Option<[f64; 3]>,
        volume: f32,
        pitch: f32,
        channel: Category,
    },
    Stop {
        viewer: Option<Uuid>,
        name: Option<String>,
        channel: Option<Category>,
    },
    Title {
        viewer: Option<Uuid>,
        card: Option<TitleCard>,
    },
    ActionBar {
        viewer: Option<Uuid>,
        text: String,
    },
    BossBar {
        viewer: Option<Uuid>,
        slot: u8,
        value: Option<Bar>,
    },
    Dust {
        viewer: Option<Uuid>,
        start: [f64; 3],
        end: Option<[f64; 3]>,
        count: u16,
        spread: f32,
        color: u32,
    },
    Restrict(Restrictions),
    Sky {
        time: u32,
        climate: Weather,
    },
    Lightning {
        at: [f64; 3],
    },
}

/// A timed status, with a one-based level.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
#[allow(missing_docs)]
pub enum Status {
    Darkness,
    Blindness,
    Slowness,
    Speed,
    Invisibility,
    Strength,
    Weakness,
    Regeneration,
    JumpBoost,
    Resistance,
    NightVision,
}

/// A change to a player or to the damage table of this match.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum PlayerAction {
    Effect {
        player: Uuid,
        kind: Status,
        ticks: u32,
        level: u8,
    },
    Health {
        player: Uuid,
        current: f32,
        maximum: f32,
    },
    Heal {
        player: Uuid,
        amount: f32,
    },
    Push {
        player: Uuid,
        velocity: [f64; 3],
    },
    Hold {
        player: Uuid,
        still: bool,
    },
    Hide {
        player: Uuid,
        viewer: Option<Uuid>,
        hidden: bool,
    },
    Glow {
        player: Uuid,
        viewer: Uuid,
        glowing: bool,
    },
    Side {
        player: Uuid,
        team: u8,
    },
    Allow {
        from: u8,
        to: u8,
        damage: bool,
    },
    Intercept {
        enabled: bool,
    },
    Watch {
        player: Uuid,
        enabled: bool,
    },
    Revive {
        player: Uuid,
        at: [f64; 3],
    },
    Lock {
        player: Uuid,
        slot: u8,
        locked: bool,
    },
    Cooldown {
        player: Uuid,
        item: String,
        ticks: u32,
    },
}

/// An observation captured by the engine before the guest's next tick.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs)]
pub enum MatchInput {
    ItemUsed {
        player: Uuid,
        item: String,
        slot: u8,
    },
    BlockUsed {
        player: Uuid,
        pos: [i32; 3],
    },
    Hit {
        player: Uuid,
        attacker: Option<Uuid>,
        damage: f32,
    },
    Down {
        player: Uuid,
        attacker: Option<Uuid>,
    },
}

/// Bounded, read-only access to the loaded blocks of one arena generation.
/// Implementations never generate chunks, fetch data from disk or wait for a tick.
pub trait WorldView: Send + Sync {
    /// Whether this kit item has an entry in the vanilla item registry.
    fn kit_item(&self, name: &str) -> bool;
    /// Resolve a vanilla name with optional block properties.
    fn state(&self, name: &str) -> Option<u16>;
    /// State and whether a player's body can occupy this block. Missing is solid.
    fn block(&self, pos: [i32; 3]) -> Option<(u16, bool)>;
}
