//! Tern faces right by default. Perched drawings pivot on the feet, while
//! airborne drawings pivot on the breast so a wing beat never moves the bird.

use atoll_tide::{Frame, How, Strip};

use crate::art::folk::{
    TERNBODY, TERNDART, TERNFLY, TERNHEAD, TERNPERCH, TERNREST, TERNSOAR, TERNSTOP, TERNTINY,
};

/// Flight and perch gestures for the messenger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bird {
    /// Hold a shallow V, trimming the wing tips.
    Glide,
    /// Power down, then fold the wrists for the quicker recovery.
    Flap,
    /// Tuck the wings and aim the bill at the water.
    Dive,
    /// Brake and touch down. The anchor here is the perch.
    Land,
    /// Watch the horizon, occasionally looking straight at the visitor.
    Stand,
    /// Look over the far shoulder.
    LookBack,
    /// Open the bill in short phrases.
    Talk,
    /// Cock the head, looking up and then down.
    Think,
    /// Comb the shoulder feathers with the bill.
    Preen,
    /// Crouch and spring straight up.
    Hop,
    /// Dip the bill twice, then settle.
    Nod,
    /// Tuck the bill behind a wing.
    Sleep,
}

/// Draw a messenger about 18 pixels tall or 35 pixels long in flight.
/// `(x, y)` is below the feet or at the breast for Glide, Flap and Dive.
pub fn tern(frame: &mut Frame, act: Bird, time: f32, x: i32, y: i32, flip: bool) {
    draw(frame, Scale::Normal, act, time, x, y, flip);
}

/// Draw the close-up messenger with an independently moving head, about
/// 58 pixels tall. Same anchors as [`tern`].
pub fn tern_big(frame: &mut Frame, act: Bird, time: f32, x: i32, y: i32, flip: bool) {
    draw(frame, Scale::Big, act, time, x, y, flip);
}

/// Draw the distant messenger, about 8 pixels tall. Same anchors as [`tern`].
pub fn tern_small(frame: &mut Frame, act: Bird, time: f32, x: i32, y: i32, flip: bool) {
    draw(frame, Scale::Small, act, time, x, y, flip);
}

#[derive(Clone, Copy)]
enum Scale {
    Small,
    Normal,
    Big,
}

impl Scale {
    fn flight(self) -> &'static Strip {
        match self {
            Self::Small => &TERNDART,
            Self::Normal => &TERNFLY,
            Self::Big => &TERNSOAR,
        }
    }

    fn distance(self, small: i32, normal: i32, big: i32) -> i32 {
        match self {
            Self::Small => small,
            Self::Normal => normal,
            Self::Big => big,
        }
    }
}

fn draw(frame: &mut Frame, scale: Scale, act: Bird, time: f32, x: i32, y: i32, flip: bool) {
    let how = How {
        flip,
        ..How::default()
    };
    let landing = time.rem_euclid(2.4);
    let flight = match act {
        Bird::Flap => Some(cycle(
            time,
            24.,
            &[0, 0, 1, 2, 2, 3, 4, 5, 6, 7, 7, 8, 8, 9, 10, 11],
        )),
        Bird::Glide => Some(cycle(time, 3.5, &[12, 12, 13, 14, 14, 13, 13, 12])),
        Bird::Dive => Some(15),
        Bird::Land if landing < 0.24 => Some(if landing < 0.14 { 16 } else { 17 }),
        _ => None,
    };
    if let Some(index) = flight {
        let sprite = scale.flight().at(index);
        let drop = if act == Bird::Land {
            let height = (1. - landing / 0.24).powi(2);
            scale.distance(4, 6, 22) + (height * scale.distance(4, 8, 20) as f32).round() as i32
        } else {
            0
        };
        frame.draw_with(sprite, x, y + sprite.h() / 2 - drop, &how);
        return;
    }

    // The feet plant before the body compresses. On the recovery the tail
    // drops and the wrist folds back, keeping the toes on the same pixel.
    if act == Bird::Land && landing < 0.49 {
        let fold = if landing < 0.31 {
            0
        } else if landing < 0.41 {
            1
        } else {
            2
        };
        let sprite = match scale {
            Scale::Big => TERNREST.at(fold),
            Scale::Normal => TERNSTOP.at(fold),
            Scale::Small => {
                TERNTINY.at(if fold == 1 { Head::Down } else { Head::Forward } as usize)
            }
        };
        frame.draw_with(sprite, x, y - 1, &how);
        return;
    }

    let hop = if act == Bird::Hop {
        time.rem_euclid(1.7)
    } else {
        0.
    };
    let phase = ((hop - 0.11) / 0.35).clamp(0., 1.);
    let height = 4. * phase * (1. - phase);
    let y = y - (height * scale.distance(3, 7, 17) as f32).round() as i32;
    let head = expression(act, time) as usize;
    match scale {
        Scale::Small => frame.draw_with(TERNTINY.at(head), x, y - 1, &how),
        Scale::Normal => frame.draw_with(TERNPERCH.at(head), x, y - 1, &how),
        Scale::Big => {
            let crouch = act == Bird::Hop && (hop < 0.11 || (0.46..0.58).contains(&hop));
            let (body, lift) = if crouch {
                (2, -1)
            } else if time.rem_euclid(2.3) > 1.33 || height > 0. {
                (1, 1)
            } else {
                (0, 0)
            };
            // Both drawings include their own local offsets from the feet.
            let direction = if flip { -1 } else { 1 };
            frame.draw_with(TERNBODY.at(body), x - direction * 10, y - 1, &how);
            frame.draw_with(TERNHEAD.at(head), x + direction * 13, y - 25 - lift, &how);
        }
    }
}

// Common order of the three portrait strips. The front and three-quarter
// drawings only flash past on a turn, while a longer hold sells the glance.
#[derive(Clone, Copy)]
enum Head {
    Forward,
    Blink,
    Up,
    Down,
    Dip,
    Turning,
    Front,
    Returning,
    Back,
    Preen,
    Tucked,
    Speak,
    Sing,
    DownBlink,
    BackBlink,
}

fn expression(act: Bird, time: f32) -> Head {
    use Head::*;
    let look = match act {
        Bird::LookBack => cycle(
            time,
            10.,
            &[Back, Back, Back, Back, Back, Back, Preen, Back, Back],
        ),
        Bird::Talk => cycle(
            time,
            13.,
            &[
                Speak, Sing, Speak, Forward, Speak, Sing, Sing, Speak, Forward, Forward, Speak,
                Forward, Forward, Down, Down, Forward, Speak, Sing, Speak, Speak, Forward, Speak,
                Sing, Forward, Forward, Up, Up, Forward, Forward, Forward, Speak, Speak, Sing,
                Speak, Forward, Speak, Forward, Forward, Forward,
            ],
        ),
        Bird::Think => cycle(
            time,
            5.,
            &[
                Up, Up, Up, Up, Forward, Down, Down, Down, Down, Forward, Forward, Up,
            ],
        ),
        Bird::Preen => cycle(
            time,
            8.,
            &[
                Back, Preen, Preen, Tucked, Preen, Tucked, Preen, Back, Back, Back,
            ],
        ),
        Bird::Nod => cycle(
            time,
            12.,
            &[
                Forward, Down, Dip, Down, Forward, Up, Forward, Down, Dip, Down, Forward, Forward,
                Forward, Forward,
            ],
        ),
        Bird::Sleep => Tucked,
        Bird::Hop | Bird::Land => Forward,
        _ => match (time.rem_euclid(8.7) * 20.) as i32 {
            29..=35 => Up,
            49 | 64 | 114 | 135 => Turning,
            50..=63 | 115 | 134 => Front,
            116 | 133 => Returning,
            117..=132 => Back,
            _ => Forward,
        },
    };
    if time.rem_euclid(3.71) > 3.58 {
        match look {
            Forward => Blink,
            Down => DownBlink,
            Back => BackBlink,
            _ => look,
        }
    } else {
        look
    }
}

fn cycle<T: Copy>(time: f32, hz: f32, poses: &[T]) -> T {
    let tick = (time * hz).floor().rem_euclid(poses.len() as f32) as usize;
    poses[tick % poses.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toes_stay_planted_while_the_wing_folds() {
        let mut frame = Frame::new(120, 100);
        for draw in [tern_small, tern, tern_big] {
            for flip in [false, true] {
                for t in [0.26, 0.35, 0.44, 0.52, 1.9] {
                    frame.clear(0);
                    draw(&mut frame, Bird::Land, t, 60, 90, flip);
                    assert!(frame.row(89).iter().any(|&v| v != 0));
                    assert!(frame.row(90).iter().all(|&v| v == 0));
                }
            }
        }
    }
}
