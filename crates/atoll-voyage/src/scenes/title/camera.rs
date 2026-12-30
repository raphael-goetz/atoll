//! One set of landmarks, seen from the channel at dusk and from the hill at dawn.
use crate::{Input, Side};
use atoll_tide::ease::{lerp, smooth, span};

pub(crate) type Point = (i32, i32);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Closing,
    Panorama,
    Phone,
    Ring,
    // Trade the keep and near bridge for a clear view of two islands.
    Channel,
    Quay,
    Cove,
}

pub(crate) struct View {
    pub w: i32,
    pub h: i32,
    pub t: f32,
    pub dawn: bool,
    layout: Layout,
    pub open: f32,
    pub horizon: i32,
    pub sun: i32,
    pub gate: Point,
    pub castle: Point,
    pub yard: Point,
    pub drift: Point,
}

pub(crate) fn mix(a: i32, b: i32, p: f32) -> i32 {
    lerp(a as f32, b as f32, p).round() as i32
}

// Shorter panoramas lose whole courses of timber, preserving the size of
// the moving stone and the sill height of the cottage.
fn mast(h: i32) -> i32 {
    match h {
        ..=143 => 48,
        144..=155 => 56,
        _ => 64,
    }
}

impl View {
    pub(super) fn from_input(w: i32, h: i32, input: &Input, dawn: bool, drift: Point) -> Self {
        let t = if input.calm { 0.0 } else { input.time };
        let open = if input.calm || dawn {
            1.0
        } else {
            span(t, 0.0, 3.5)
        };
        let title_band = !dawn && input.side == Side::Middle && (130..=190).contains(&h);
        let layout = if dawn && input.side == Side::Middle && w >= 480 && (128..=136).contains(&h) {
            Layout::Closing
        } else if title_band && w >= 380 {
            Layout::Panorama
        } else if title_band && (160..=230).contains(&w) && h >= 138 {
            Layout::Phone
        } else if w >= 360 && h >= 182 {
            Layout::Ring
        } else if w >= 288 && h >= 152 {
            Layout::Channel
        } else if (w >= 188 && h >= 138) || (w >= 232 && h >= 126) {
            Layout::Quay
        } else {
            Layout::Cove
        };
        let small = layout == Layout::Cove;
        let wide = layout == Layout::Ring;
        let channel = layout == Layout::Channel;
        // Scroll nudges the foreground past a steady skyline. Leave the lamps
        // and mast inside the mat even with the pointer at a corner.
        let pan = mix(-3, 3, smooth(span(input.at, 0.12, 0.88)));
        let (dx, dy) = if input.calm {
            (0, 0)
        } else if small {
            ((drift.0 + pan) / 2, drift.1 / 3)
        } else {
            (drift.0 + pan, drift.1 * 2 / 3)
        };
        if layout == Layout::Closing {
            // Reserve both the centre third and the fixed-width text on
            // narrow windows. The two headlands bracket the open channel.
            let margin = w / 2 - (w / 6).max(100);
            let island = (w / 5).min(margin - 68);
            return Self {
                w,
                h,
                t,
                dawn,
                layout,
                open,
                horizon: h * 44 / 100 + dy / 4,
                sun: (w / 16).min(island - 54) + dx / 6,
                gate: (island + dx / 2, h - 54 + dy / 2),
                yard: (w - island + dx / 2, h - 50 + dy / 2),
                castle: (w - 50, h / 2),
                drift: (dx, dy),
            };
        }
        if matches!(layout, Layout::Panorama | Layout::Phone) {
            let phone = layout == Layout::Phone;
            // Keep the brass finial and hoist below the page's upper fade
            // even when pointer parallax pulls both islands upwards.
            let sky = (h + 4) / 5;
            let deck = sky + if h < 170 { 65 } else { 81 };
            let horizon = h * 51 / 100 + dy / 4;
            let headland = if phone {
                w * 36 / 100
            } else {
                (w * 22 / 100).min(w / 2 - 122)
            };
            let sunset = if phone {
                w / 10
            } else {
                (w * 7 / 100).min(headland - 54)
            };
            return Self {
                w,
                h,
                t,
                dawn,
                layout,
                open,
                horizon,
                sun: sunset + dx / 6,
                gate: (headland + dx / 2, deck + dy / 2),
                castle: (
                    w * if phone { 76 } else { 44 } / 100 + dx / 6,
                    if phone { sky + 38 } else { horizon + 4 },
                ),
                yard: (
                    w * 67 / 100 + dx / 2,
                    if h < 170 {
                        sky + mast(h) + 3 + dy / 4
                    } else {
                        sky + 78 + dy / 2
                    },
                ),
                drift: (dx, dy),
            };
        }
        // Cards start above water, with the lamp sweep and ignition intact.
        let rise = if input.side == Side::Middle {
            0
        } else {
            mix(-h / 6, 0, smooth(span(open, 0.04, 0.53)))
        };
        let horizon = h * (if dawn { 41 } else { 49 }) / 100 + rise + dy / 4;
        let sun = w * (if wide || channel { 8 } else { 11 }) / 100 + dx / 6;
        let deck = match (dawn, wide || channel) {
            (true, true) => 48,
            (true, false) => 52,
            (false, true) => 54,
            (false, false) => 58,
        } * h
            / 100
            + rise;
        let gx = if wide {
            w * 24 / 100
        } else if channel {
            w * 28 / 100
        } else if small {
            w * 38 / 100
        } else {
            (w * 36 / 100).max(70)
        };
        let gy = if small { deck } else { deck.max(81 + rise) };
        let gate = (gx + dx / 2, gy + dy / 2);
        let castle = (
            w * if wide { 49 } else { 79 } / 100 + dx / 6,
            (horizon
                + if wide {
                    h / 32
                } else if h < 138 && !small {
                    -7
                } else {
                    -2
                }
                + dy / 6)
                .max(40),
        );
        let yard = (
            w * if channel { 74 } else { 76 } / 100 + dx / 2,
            gy + if dawn { 4 } else { -2 },
        );
        Self {
            w,
            h,
            t,
            dawn,
            layout,
            open,
            horizon,
            sun,
            gate,
            castle,
            yard,
            drift: (dx, dy),
        }
    }

    pub(crate) fn small(&self) -> bool {
        self.layout == Layout::Cove
    }
    pub(crate) fn wide(&self) -> bool {
        matches!(self.layout, Layout::Ring | Layout::Panorama)
    }
    pub(crate) fn closing(&self) -> bool {
        self.layout == Layout::Closing
    }
    pub(super) fn panorama(&self) -> bool {
        self.layout == Layout::Panorama
    }
    pub(super) fn phone(&self) -> bool {
        self.layout == Layout::Phone
    }
    pub(super) fn low_roof(&self) -> bool {
        self.closing() || ((self.panorama() || self.phone()) && self.h < 170)
    }
    pub(super) fn mast_height(&self) -> i32 {
        if self.panorama() { mast(self.h) } else { 64 }
    }
    pub(super) fn small_boat(&self) -> bool {
        self.small() || self.phone() || (self.panorama() && self.w < 460)
    }
    pub(crate) fn channel(&self) -> bool {
        self.layout == Layout::Channel
    }
    pub(super) fn arena(&self) -> bool {
        !self.closing() && !self.channel() && self.w >= 176
    }

    pub(super) fn block(&self) -> i32 {
        if self.small() { 4 } else { 8 }
    }

    pub(super) fn beacon(&self) -> Point {
        let (x, y) = self.gate;
        let s = self.block();
        let courses = if self.low_roof() { 9 } else { 13 };
        (x - 5 * s / 2, y - courses * s / 2)
    }

    pub(super) fn portal(&self) -> Point {
        let (x, y) = self.gate;
        let s = self.block();
        (x + 3 * s, y - 3 * s / 2)
    }

    pub(super) fn boat(&self) -> Point {
        // The middle 120 pixels carry the item bar from h-36 to h-16.
        // On a phone the skiff sails above it. At desktop widths it has
        // its own channel beyond the orchard on the right.
        if self.phone() {
            return (
                (self.w * 82 / 100 + self.drift.0 / 2).min(self.w - 24),
                self.h - 42 + self.drift.1 / 2,
            );
        }
        if self.panorama() {
            let berth = if self.small_boat() { 27 } else { 43 };
            let x = (self.w * 89 / 100 + self.drift.0).min(self.w - berth);
            return (x, self.h * 82 / 100 + self.drift.1 / 2);
        }
        let x = self.w
            * match self.layout {
                Layout::Ring => 66,
                Layout::Channel => 51,
                _ => 73,
            }
            / 100;
        (
            (x + self.drift.0).min(self.w - if self.small() { 23 } else { 36 }),
            self.h - (self.h / 13).max(7) + self.drift.1,
        )
    }
}
