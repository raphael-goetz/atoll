//! Jointed figures with a shared wardrobe and three separately drawn scales.

mod big;
mod cards;
pub(super) use cards::card;
mod costume;
mod motion;
mod small;
mod swim;
mod town;

use crate::art::folk as art;
use atoll_tide::{Frame, How, Ink, Sprite, ink::*};

use costume::Extra;
pub use costume::Person;

/// A looping action. Pass a fixed time for a still.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Act {
    /// At rest, breathing.
    Stand,
    /// Walk in place.
    Walk,
    /// Sprint in place.
    Run,
    /// Spring upward.
    Jump,
    /// Descend with arms spread.
    Fall,
    /// Crouch on impact.
    Land,
    /// Sit facing the viewer.
    Sit,
    /// Sit facing away.
    SitBack,
    /// Greet someone.
    Wave,
    /// Raise both arms.
    Cheer,
    /// Hold something out in front.
    Carry,
    /// Indicate a spot ahead.
    Point,
    /// Swim horizontally, with the body centered at the anchor.
    Swim,
    /// Hold a fishing pole.
    Fish,
    /// Swing a hammer.
    Hammer,
    /// Paint with a brush.
    Paint,
    /// Doze with closed eyes.
    Sleep,
    /// Glance up.
    Look,
    /// Speak (visible mouth on close-ups).
    Talk,
    /// Watch the horizon.
    StandBack,
    /// Point into the distance.
    PointBack,
    /// Wave from behind.
    WaveBack,
    /// Wave from a seat facing away.
    SitWaveBack,
}

impl Act {
    fn back(self) -> bool {
        matches!(
            self,
            Self::StandBack | Self::SitBack | Self::PointBack | Self::WaveBack | Self::SitWaveBack
        )
    }
    fn seated(self) -> bool {
        matches!(
            self,
            Self::Sit | Self::SitBack | Self::SitWaveBack | Self::Sleep
        )
    }
}

type Point = (i32, i32);
fn offset((x, y): Point, (dx, dy): Point) -> Point {
    (x + dx, y + dy)
}
fn cycle(time: f32, rate: f32, count: usize) -> usize {
    (time * rate).floor().rem_euclid(count as f32) as usize % count
}

/// All poses face right in local coordinates. Mirror around the foot anchor,
/// including the width of each stroke, so feet never slip when turning.
struct Actor<'a> {
    frame: &'a mut Frame,
    who: &'a Person,
    act: Act,
    t: f32,
    x: i32,
    y: i32,
    flip: bool,
    look: Option<Point>,
}
impl Actor<'_> {
    fn screen_x(&self, x: i32) -> i32 {
        if self.flip { self.x - x } else { self.x + x }
    }
    fn dot(&mut self, x: i32, y: i32, ink: Ink) {
        self.frame.set(self.screen_x(x), self.y + y, ink);
    }
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, ink: Ink) {
        self.frame.rect(
            self.screen_x(if self.flip { x + w - 1 } else { x }),
            self.y + y,
            w,
            h,
            ink,
        );
    }
    fn line(&mut self, (ax, ay): Point, (bx, by): Point, ink: Ink) {
        self.frame.line(
            self.screen_x(ax),
            self.y + ay,
            self.screen_x(bx),
            self.y + by,
            ink,
        );
    }
    fn part(&mut self, sprite: &Sprite, (x, y): Point, swap: &[Ink; 256]) {
        self.frame.draw_with(
            sprite,
            self.screen_x(x),
            self.y + y,
            &How {
                flip: self.flip,
                swap: Some(swap),
                ..How::default()
            },
        );
    }
    fn gaze(&self) -> Point {
        if let Some((dx, dy)) = self.look {
            return ((dx / 9).clamp(-1, 1), (dy / 9).clamp(-1, 1));
        }
        let glance = cycle(self.t + f32::from(self.who.phase) * 0.03, 2.4, 19);
        if self.act == Act::Look {
            (-1, -1)
        } else if (11..14).contains(&glance) {
            (-1, 0)
        } else {
            (1, 0)
        }
    }
    fn blink(&self) -> bool {
        let phase = f32::from(self.who.phase);
        let tick = (self.t + 0.41 + phase * 0.007).rem_euclid(3.71 + phase * 0.003);
        self.act == Act::Sleep || tick < 0.11
    }
}

/// Draw a 16-pixel islander. The ground is just below the feet.
/// Swimmers use their body center. Faces right unless flipped.
pub fn person(frame: &mut Frame, who: &Person, act: Act, time: f32, x: i32, y: i32, flip: bool) {
    Actor {
        frame,
        who,
        act,
        t: time,
        x,
        y,
        flip,
        look: None,
    }
    .normal();
}

/// Draw a distant 8-pixel islander with the same anchor as [person].
pub fn person_small(
    frame: &mut Frame,
    who: &Person,
    act: Act,
    time: f32,
    x: i32,
    y: i32,
    flip: bool,
) {
    Actor {
        frame,
        who,
        act,
        t: time,
        x,
        y,
        flip,
        look: None,
    }
    .small();
}

/// Draw a close 40-pixel islander with the same anchor as [person].
pub fn person_big(
    frame: &mut Frame,
    who: &Person,
    act: Act,
    time: f32,
    x: i32,
    y: i32,
    flip: bool,
) {
    Actor {
        frame,
        who,
        act,
        t: time,
        x,
        y,
        flip,
        look: None,
    }
    .big();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outfits_recur_and_teams_keep_the_same_faces() {
        for n in (0..256).chain([u32::MAX]) {
            let p = Person::nth(n);
            assert_eq!(p, Person::nth(n));
            let (blue, red) = (Person::team(n, false), Person::team(n, true));
            assert_ne!(red.shirt, blue.shirt);
            assert_eq!(p.skin, blue.skin);
            assert_eq!(p.hair, red.hair);
        }
    }

    #[test]
    fn run_has_eight_distinct_frames_and_loops_after_half_a_second() {
        let mut f = Frame::new(72, 56);
        let who = Person::team(0, true);
        for (size, draw) in [person_small, person, person_big].into_iter().enumerate() {
            let mut frames = Vec::new();
            for i in 0..=8 {
                f.clear(0);
                draw(&mut f, &who, Act::Run, i as f32 / 16., 36, 52, false);
                let pixels: Vec<_> = (0..56).flat_map(|y| f.row(y).to_vec()).collect();
                if i == 8 {
                    assert!(pixels == frames[0], "scale {size} does not loop");
                } else {
                    assert!(
                        !frames.contains(&pixels),
                        "scale {size}, duplicate pose {i}"
                    );
                    frames.push(pixels);
                }
            }
        }
    }

    #[test]
    fn grounded_poses_do_not_sink_below_the_floor() {
        let mut f = Frame::new(96, 64);
        for (size, draw) in [person, person_small, person_big].into_iter().enumerate() {
            for n in 0..12 {
                for act in [
                    Act::Stand,
                    Act::Sit,
                    Act::SitBack,
                    Act::SitWaveBack,
                    Act::Sleep,
                    Act::Land,
                ] {
                    f.clear(0);
                    draw(&mut f, &Person::nth(n), act, 0., 48, 56, false);
                    assert!(
                        f.row(55).iter().any(|&v| v != 0),
                        "scale {size}, {act:?}, {n}"
                    );
                    assert!(
                        (56..64).all(|y| f.row(y).iter().all(|&v| v == 0)),
                        "scale {size}, {act:?}, {n}"
                    );
                }
            }
        }
    }
}
