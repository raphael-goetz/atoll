//! Tern faces right by default. Perched drawings pivot on the feet, while
//! airborne drawings pivot on the breast so a wing beat never moves the bird.

use atoll_tide::{Frame, GLOW, How, Strip, ink};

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

/// The stills show two beats of the delivery. One bird has settled on the
/// edge, the other is braking in mid-air with wings spread and feet forward.
pub(super) fn card(frame: &mut Frame, land: bool, time: f32, look: Option<(i32, i32)>, tap: bool) {
    let x = frame.w() / 2;
    let y = frame.h();
    let t = (time + if land { 0.92 } else { 1.6 }).rem_euclid(8.9);
    if land && !(1.41..=7.72).contains(&t) {
        transit(frame, t, x, y, tap);
        return;
    }
    let head = if tap && land {
        Head::Up
    } else if tap {
        cycle(
            time,
            13.,
            &[
                Head::Sing,
                Head::Speak,
                Head::Forward,
                Head::Speak,
                Head::Sing,
            ],
        )
    } else if let Some((px, py)) = look {
        match px.saturating_sub(x) {
            13.. => Head::Back,
            7..=12 => Head::Returning,
            -9..=6 => Head::Front,
            -15..=-10 => Head::Turning,
            _ if py < y - 60 => Head::Up,
            _ if py > y - 26 => Head::Down,
            _ => Head::Forward,
        }
    } else if land && t < 2.1 {
        Head::Up
    } else if !land && (7.2..8.45).contains(&t) {
        expression(Bird::Preen, t - 7.2)
    } else {
        expression(Bird::Stand, time)
    };
    let lift = i32::from(time.rem_euclid(2.3) > 1.33 || tap);
    let how = How {
        flip: true,
        ..How::default()
    };
    frame.draw_with(TERNBODY.at(lift as usize), x + 10, y - 1, &how);
    if !land {
        // The scene drawing puts the far foot two pixels upstage. The
        // section edge is a single line, so both feet grip the same row.
        frame.rect(x - 13, y - 6, 11, 4, 0);
        frame.rect(x - 6, y - 6, 3, 3, ink::RED_1);
        frame.rect(x - 6, y - 6, 2, 3, ink::RED_3);
        frame.rect(x - 5, y - 6, 1, 3, ink::RED_7);
        frame.rect(x - 8, y - 4, 4, 1, ink::RED_7);
        frame.rect(x - 14, y - 3, 10, 3, ink::RED_1);
        frame.rect(x - 14, y - 3, 10, 2, ink::RED_5);
        frame.rect(x - 12, y - 3, 4, 1, ink::ORANGE_2);
    }
    frame.draw_with(TERNHEAD.at(head as usize), x - 13, y - 25 - lift, &how);
    if tap {
        if land {
            sparkle(frame, x + 4, y - 21, time);
        } else {
            chirp(frame, x - 44, y - 48, time);
        }
    } else if let Some(pointer) = look {
        follow(
            frame,
            head,
            x,
            y - lift,
            pointer,
            time.rem_euclid(3.71) > 3.58,
        );
    }
}

// Delay the descent until the last downstroke is clear of the card edge.
// On takeoff the feet leave first and the wings beat in the usual direction.
fn transit(frame: &mut Frame, t: f32, x: i32, y: i32, tap: bool) {
    use atoll_tide::ease::{smooth, span};
    let (act, phase, u, v) = if t < 0.92 {
        let dx = 130. * (1. - smooth(t / 0.92));
        let dy = 15. * smooth(span(t, 0.68, 0.92));
        (
            Bird::Flap,
            t + 0.46,
            x + dx.round() as i32,
            53 + dy.round() as i32,
        )
    } else if t < 1.41 {
        (Bird::Land, t - 0.92, x, y)
    } else if t < 7.99 {
        (Bird::Land, 0.49 * span(t, 7.99, 7.72), x, y)
    } else {
        let dx = 130. * smooth(span(t, 7.99, 8.87));
        let dy = 15. * smooth(span(t, 7.99, 8.59));
        (
            Bird::Flap,
            t - 7.99,
            x - dx.round() as i32,
            68 - dy.round() as i32,
        )
    };
    tern_big(frame, act, phase, u, v, true);
    if tap {
        sparkle(
            frame,
            u + 8,
            if act == Bird::Land { y - 37 } else { v + 5 },
            t,
        );
    }
}

// Origins of the six-pixel eye sockets on the left-facing portrait strip,
// relative to the feet. Keep the cap and bill still as the irises track.
fn sockets(head: Head) -> &'static [(i32, i32)] {
    match head {
        Head::Forward => &[(-21, -51)],
        Head::Turning => &[(-16, -51)],
        Head::Front => &[(-20, -51), (-6, -51)],
        Head::Returning => &[(-9, -51)],
        Head::Back => &[(-3, -51)],
        Head::Up => &[(-20, -54)],
        Head::Down => &[(-22, -48)],
        _ => &[],
    }
}

fn follow(frame: &mut Frame, head: Head, x: i32, y: i32, (px, py): (i32, i32), blink: bool) {
    for &(dx, dy) in sockets(head) {
        let (u, v) = (x + dx, y + dy);
        if blink {
            frame.rect(u, v, 6, 4, ink::BLUE_1);
            frame.rect(u, v + 4, 6, 2, ink::WHITE_2);
            frame.rect(u, v + 3, 6, 1, ink::STONE_1);
            continue;
        }
        let iris_x = u + 1 + (px.saturating_sub(u + 3) / 9).clamp(-1, 1);
        let iris_y = v + 1 + (py.saturating_sub(v + 3) / 12).clamp(-1, 1);
        frame.rect(u, v, 6, 6, ink::WHITE_2);
        frame.rect(iris_x, iris_y, 4, 4, ink::STONE_1);
        frame.rect(iris_x + 1, iris_y + 3, 2, 1, ink::VIOLET_8);
        frame.rect(iris_x, iris_y, 2, 2, ink::WHITE_1);
    }
}

fn chirp(frame: &mut Frame, x: i32, y: i32, time: f32) {
    let reach = cycle(time, 13., &[2, 1, 0, 1, 2]);
    for (dx, dy, w, h) in [(-3, -2, 5, 2), (-2, -4, 3, 3), (0, -5, 2, 5)] {
        let u = x + dx * (reach + 1);
        let v = y + dy * (reach + 1);
        frame.rect(u, v, w, h, ink::ORANGE_3 | GLOW);
        frame.rect(u, v, w - 1, h - 1, ink::GOLD_2 | GLOW);
    }
}

fn sparkle(frame: &mut Frame, x: i32, y: i32, time: f32) {
    for (dx, dy, offset) in [(0, 0, 0.), (13, -9, 0.17), (25, -5, 0.34)] {
        let r = cycle(time + offset, 14., &[1, 2, 3, 4, 3, 2, 1, 0]);
        if r > 0 {
            let (u, v) = (x + dx, y + dy - r);
            frame.rect(u - r, v, 2 * r + 2, 2, ink::GOLD_2 | GLOW);
            frame.rect(u, v - r, 2, 2 * r + 2, ink::GOLD_2 | GLOW);
            frame.rect(u, v, 2, 2, ink::WHITE_2 | GLOW);
        }
    }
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

    #[test]
    fn tracking_starts_on_each_painted_eye() {
        use Head::*;
        let mut frame = Frame::new(110, 84);
        for head in [Forward, Turning, Front, Returning, Back, Up, Down] {
            frame.clear(0);
            frame.draw_with(
                TERNHEAD.at(head as usize),
                55 - 13,
                84 - 25,
                &How {
                    flip: true,
                    ..How::default()
                },
            );
            let glint = if matches!(head, Returning | Back) {
                3
            } else {
                1
            };
            for &(dx, dy) in sockets(head) {
                assert_eq!(frame.get(55 + dx + glint, 84 + dy + 1), ink::WHITE_1);
            }
        }
    }

    #[test]
    fn only_the_perched_poster_touches_the_edge() {
        for (land, w, h) in [(false, 110, 84), (true, 150, 110)] {
            let mut frame = Frame::new(w, h);
            card(&mut frame, land, 0., None, false);
            assert!(frame.row(h / 2).iter().any(|&v| v != 0));
            assert_eq!(frame.row(h - 1).iter().all(|&v| v == 0), land);
            if !land {
                assert_ne!(frame.get(w / 2 - 7, h - 1), 0);
                assert_ne!(frame.get(w / 2 + 5, h - 1), 0);
            }
        }
    }

    #[test]
    fn the_whole_wing_beat_fits_the_landing_card() {
        let mut frame = Frame::new(150, 110);
        for start in [0., 7.99] {
            for tick in 0..22 {
                frame.clear(0);
                transit(&mut frame, start + tick as f32 / 24., 75, 110, false);
                assert!(frame.row(0).iter().all(|&v| v == 0));
                assert!(frame.row(109).iter().all(|&v| v == 0));
            }
        }
    }
}
