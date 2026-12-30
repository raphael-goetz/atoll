//! One public figure. The host pairs new viewers at the current pose and
//! walls occlude it on the client. Only the dust needs private sight checks.

use super::{
    assets, check,
    house::{Hunter, Person},
};
use atoll_game_sdk::{Ctx, Dust, Prop, PropTransform, Vec3};

const GLIDE: u8 = 3;
const SHROUD: u8 = 0;
const EYES: u8 = 1;

#[derive(Default)]
pub(super) struct Body {
    // Slots are always a prefix: no eyes without a body.
    slots: u8,
    bright: bool,
    retiring: bool,
    previous: Option<Vec3>,
    next: u64,
    yaw: f32,
    pitch: f32,
}

impl Body {
    fn face(&mut self, at: Vec3, goal: Option<Vec3>) {
        let Some(goal) = goal else { return };
        let (x, y, z) = (goal.x - at.x, goal.y - at.y, goal.z - at.z);
        let horizontal = x.hypot(z);
        if horizontal > 0.001 {
            self.yaw = (-x).atan2(z).to_degrees() as f32;
        }
        // A whole shroud tilts with its head. Keep it upright on stairs.
        self.pitch = (-y).atan2(horizontal).to_degrees().clamp(-18., 18.) as f32;
    }

    fn show(&mut self, ctx: &Ctx, at: Vec3, bright: bool) {
        let head = ctx.released_item(assets::HEAD).ok().flatten();
        let released = head.is_some();
        let mut prop = Prop::new(head.unwrap_or_else(|| assets::SKULL.into()), at);
        prop.transform = PropTransform::Head;
        prop.yaw = self.yaw;
        prop.pitch = self.pitch;
        // The visibility API outlines players only. A display can use
        // full brightness for the same three-second and one-second pulses.
        prop.full_bright = bright;
        // Match the scale of a head slot. The shroud already has a 1.6x
        // display transform in the pack.
        if released {
            prop.scale = 0.625;
        }
        if ctx.show_prop(SHROUD, None, prop.clone()).is_err() {
            return;
        }
        self.bright = bright;
        if self.slots > 0 {
            return;
        }
        self.slots = 1;
        if released && let Ok(Some(eyes)) = ctx.released_item(assets::EYES) {
            prop.item = eyes;
            prop.full_bright = true;
            if ctx.show_prop(EYES, None, prop).is_ok() {
                self.slots = 2;
            }
        }
    }

    fn remove(&mut self, ctx: &Ctx) {
        while self.slots > 0 {
            if ctx.remove_prop(self.slots - 1).is_err() {
                self.retiring = true;
                return;
            }
            self.slots -= 1;
        }
        self.retiring = false;
    }

    pub(super) fn clear(&mut self, ctx: &Ctx) {
        self.previous = None;
        self.remove(ctx);
    }

    pub(super) fn draw(&mut self, ctx: &Ctx, hunter: &Hunter, people: &[Person]) {
        let Some(at) = hunter.at else {
            return self.clear(ctx);
        };
        let now = ctx.tick();
        let before = self.previous.replace(at);
        if self.retiring {
            self.remove(ctx);
        }
        if before.is_none() || now >= self.next || self.bright != hunter.bright {
            self.next = now + u64::from(GLIDE);
            self.face(at, hunter.goal);
            let head = Vec3 {
                y: at.y + 1.62,
                ..at
            };
            // Never retry a refused appearance partway through a chase.
            // Only the very first position has passed the safe spawn test.
            if before.is_none() && self.slots == 0 {
                self.show(ctx, head, hunter.bright);
            } else {
                if self.slots != 0 && self.bright != hunter.bright {
                    self.show(ctx, head, hunter.bright);
                }
                if (0..self.slots).any(|slot| {
                    ctx.glide_prop(slot, head, self.yaw, self.pitch, GLIDE)
                        .is_err()
                }) {
                    self.remove(ctx);
                }
            }
        }
        if let Some(from) = before {
            trail(ctx, people, from, at, self.slots == 0);
        }
    }
}

// Sight was tested at the beginning of this step for at most four viewers.
// Keep two motes behind the hem, or the whole four-sample column if the
// host declined props. Never draw the final step after a touch or a hit.
fn trail(ctx: &Ctx, people: &[Person], from: Vec3, at: Vec3, column: bool) {
    let bottom = Vec3 {
        y: from.y + 0.22,
        ..from
    };
    let end = if column {
        Vec3 {
            y: from.y + 1.62,
            ..from
        }
    } else {
        Vec3 {
            x: from.x + (from.x - at.x) * 2.,
            y: from.y + 0.42,
            z: from.z + (from.z - at.z) * 2.,
        }
    };
    for (i, p) in people.iter().enumerate() {
        if p.clear && (people.len() > 4 || (ctx.tick() + i as u64).is_multiple_of(3)) {
            let count = if column { 4 } else { 2 };
            let mut dust = Dust::point(bottom, count, 0xd4eff2).line_to(end);
            dust.spread = 0.07;
            check(ctx, ctx.particles(Some(p.id), dust));
        }
    }
}
