//! Atoll's nine scenes, shared by the browser and the native preview.

use atoll_tide::{Frame, Mood};

pub mod folk;
pub mod sound;
#[cfg(target_arch = "wasm32")]
pub mod web;
pub mod world;

/// Embedded artwork grouped by folder.
pub mod art {
    include!(concat!(env!("OUT_DIR"), "/art.rs"));
}

/// Scene constructors, in separate modules for the artists.
pub mod scenes {
    pub mod arena;
    pub mod chart;
    pub mod dawn;
    pub mod deep;
    pub mod map;
    pub mod raise;
    pub mod tern;
    pub mod title;
    pub mod workshop;
}

/// The part of the picture behind the page copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    /// Left column.
    #[default]
    Left,
    /// Right column.
    Right,
    /// Upper area.
    Top,
    /// Lower area.
    Bottom,
    /// Central area.
    Middle,
}

/// A single simulation step, in seconds and canvas pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Input<'a> {
    /// Time since the scene started.
    pub time: f32,
    /// Seconds since the previous step, capped at 0.05.
    pub dt: f32,
    /// Scroll progress through this scene, from zero to one.
    pub at: f32,
    /// Current pointer in frame coordinates, if present.
    pub pointer: Option<(i32, i32)>,
    /// Pointer is held.
    pub down: bool,
    /// Pointer was pressed in this step.
    pub tap: bool,
    /// Keep this region clear for words.
    pub side: Side,
    /// A still composition for visitors who prefer less motion.
    pub calm: bool,
    /// Ordered control events since the previous step.
    pub said: &'a [(&'a str, i32)],
}

/// Cues understood by the sound player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[allow(missing_docs)] // Each variant names its sound.
pub enum Sound {
    Splash,
    Plop,
    Bubble,
    Step,
    Jump,
    Bell,
    Chime,
    Pop,
    Whoosh,
    Bird,
    Click,
    Lamp,
    Cheer,
    Sparkle,
    Wind,
    Block,
}

/// Effects and text for the host, in delivery order within each channel.
#[derive(Default, Debug)]
pub struct Out {
    /// Cues emitted since the last clear.
    pub sounds: Vec<Sound>,
    /// Page text by destination name.
    pub messages: Vec<(&'static str, String)>,
}
impl Out {
    /// Prepare an empty queue.
    pub fn new() -> Self {
        Self::default()
    }
    /// Request a sound.
    pub fn sound(&mut self, cue: Sound) {
        self.sounds.push(cue);
    }
    /// Replace text in a named part of the page.
    pub fn tell(&mut self, name: &'static str, text: impl Into<String>) {
        self.messages.push((name, text.into()));
    }
    /// Discard handled events, preserving capacity for the next step.
    pub fn clear(&mut self) {
        self.sounds.clear();
        self.messages.clear();
    }
}

/// One chapter of the voyage. Simulation is independent of drawing.
pub trait Scene {
    /// Lay out a new canvas before drawing or on a change of side.
    fn resize(&mut self, w: i32, h: i32, side: Side);
    /// Advance the simulation and consume input.
    fn step(&mut self, input: &Input<'_>, out: &mut Out);
    /// Paint one frame without advancing simulation time.
    fn draw(&self, frame: &mut Frame, input: &Input<'_>);
    /// Colour the completed ink and light layers.
    fn mood(&self, input: &Input<'_>) -> Mood;
}

/// Scene ids in reading order.
pub const SCENES: [&str; 9] = [
    "title", "raise", "arena", "workshop", "map", "tern", "deep", "chart", "dawn",
];

/// Start a fresh scene by page id.
pub fn scene(name: &str) -> Option<Box<dyn Scene>> {
    Some(match name {
        "title" => scenes::title::new(),
        "raise" => scenes::raise::new(),
        "arena" => scenes::arena::new(),
        "workshop" => scenes::workshop::new(),
        "map" => scenes::map::new(),
        "tern" => scenes::tern::new(),
        "deep" => scenes::deep::new(),
        "chart" => scenes::chart::new(),
        "dawn" => scenes::dawn::new(),
        _ => return None,
    })
}
