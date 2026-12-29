//! Convert lit palette indices into an RGBA image.

use crate::{
    Frame, GLOW, RGB,
    ease::{clamp01, lerp},
};

/// Light multipliers and the colour of the air between the scene and the eye.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mood {
    /// RGB multipliers in unlit areas.
    pub shade: [f32; 3],
    /// RGB multipliers at full illumination.
    pub lamp: [f32; 3],
    /// Haze colour in RGB units from 0 to 255.
    pub haze: [f32; 3],
    /// Fraction of haze, from zero to one.
    pub fog: f32,
}
impl Mood {
    /// Keep all ink exactly as painted.
    pub const PLAIN: Self = Self {
        shade: [1.0; 3],
        lamp: [1.0; 3],
        haze: [0.0; 3],
        fog: 0.0,
    };
    /// Coral light against purple shadows.
    pub const DUSK: Self = Self {
        shade: [0.94, 0.81, 0.97],
        lamp: [1.32, 1.15, 0.99],
        haze: [206., 74., 148.],
        fog: 0.025,
    };
    /// The cooler moments after sunset.
    pub const BLUE_HOUR: Self = Self {
        shade: [0.72, 0.76, 0.98],
        lamp: [1.31, 1.15, 1.03],
        haze: [72., 52., 162.],
        fog: 0.04,
    };
    /// Violet moonlight with warm lanterns.
    pub const NIGHT: Self = Self {
        shade: [0.61, 0.58, 0.88],
        lamp: [1.47, 1.25, 1.02],
        haze: [18., 13., 100.],
        fog: 0.035,
    };
    /// Sunlight filtered by water.
    pub const DEEP: Self = Self {
        shade: [0.38, 0.67, 0.86],
        lamp: [1.05, 1.44, 1.37],
        haze: [6., 50., 114.],
        fog: 0.09,
    };
    /// First sun, with gold highlights.
    pub const DAWN: Self = Self {
        shade: [0.91, 0.89, 0.96],
        lamp: [1.33, 1.2, 1.03],
        haze: [255., 184., 134.],
        fog: 0.05,
    };
    /// Interpolate between two times of day.
    pub fn mix(a: Self, b: Self, t: f32) -> Self {
        if t <= 0.0 {
            return a;
        }
        if t >= 1.0 {
            return b;
        }
        let t = clamp01(t);
        let blend = |a: [f32; 3], b: [f32; 3]| std::array::from_fn(|i| lerp(a[i], b[i], t));
        Self {
            shade: blend(a.shade, b.shade),
            lamp: blend(a.lamp, b.lamp),
            haze: blend(a.haze, b.haze),
            fog: lerp(a.fog, b.fog, t),
        }
    }
}
impl Default for Mood {
    fn default() -> Self {
        Self::PLAIN
    }
}

/// Reusable colour lookup. Keep one screen per canvas.
pub struct Screen {
    mood: Option<Mood>,
    ready: [bool; 256],
    table: Box<[[u8; 4]]>,
}
impl Default for Screen {
    fn default() -> Self {
        Self::new()
    }
}
impl Screen {
    /// Allocate the lookup once, outside the paint loop.
    pub fn new() -> Self {
        Self {
            mood: None,
            ready: [false; 256],
            table: vec![[0; 4]; 256 * 256].into_boxed_slice(),
        }
    }
    fn update(&mut self, mood: Mood, levels: &[bool; 256]) {
        if self.mood != Some(mood) {
            self.ready.fill(false);
            self.mood = Some(mood);
        }
        let fog = clamp01(mood.fog);
        for (light, row) in self.table.as_chunks_mut::<256>().0.iter_mut().enumerate() {
            // Ordered lamp steps usually occupy only a handful of levels.
            // Skip the rest without losing precision for hand-painted light.
            if !levels[light] || self.ready[light] {
                continue;
            }
            self.ready[light] = true;
            let shade: [f32; 3] =
                std::array::from_fn(|i| lerp(mood.shade[i], mood.lamp[i], light as f32 / 255.));
            for (index, rgb) in RGB.iter().enumerate().skip(1) {
                let paint = |glow: bool| {
                    let [r, g, b] = std::array::from_fn(|i| {
                        let factor = if glow { shade[i].max(1.0) } else { shade[i] };
                        (lerp(f32::from(rgb[i]) * factor, mood.haze[i], fog) + 0.5) as u8
                    });
                    [r, g, b, 255]
                };
                row[index] = paint(false);
                row[index | usize::from(GLOW)] = paint(true);
            }
        }
    }
    /// Write straight RGBA in row order, stopping at the last complete output pixel.
    pub fn show(&mut self, frame: &Frame, mood: &Mood, rgba: &mut [u8]) {
        // Plain artwork needs no light lookup. Keep the last lit table warm
        // when a transition alternates between a painting and a lit scene.
        if *mood == Mood::PLAIN {
            const PAINT: [[u8; 4]; 256] = painted_inks();
            for (&ink, dst) in frame.ink.iter().zip(rgba.as_chunks_mut::<4>().0) {
                *dst = PAINT[usize::from(ink)];
            }
            return;
        }
        self.update(*mood, &frame.levels);
        for ((&ink, &light), dst) in frame
            .ink
            .iter()
            .zip(&frame.light)
            .zip(rgba.as_chunks_mut::<4>().0)
        {
            *dst = self.table[usize::from(u16::from_be_bytes([light, ink]))];
        }
    }
}

const fn painted_inks() -> [[u8; 4]; 256] {
    let mut table = [[0; 4]; 256];
    let mut i = 1;
    while i < RGB.len() {
        let [r, g, b] = RGB[i];
        table[i] = [r, g, b, 255];
        table[i | GLOW as usize] = table[i];
        i += 1;
    }
    table
}
