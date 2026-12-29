//! Exercise the same public interface as a page visit, including size changes.

use atoll_tide::{Frame, Screen};
use atoll_voyage::{Input, Out, SCENES, Side, scene};

#[test]
fn every_scene_resizes_and_draws_the_full_scroll_range() {
    let mut screen = Screen::new();
    let mut out = Out::new();
    for id in SCENES {
        let Some(mut chapter) = scene(id) else {
            panic!("missing constructor for {id}");
        };
        for (w, h) in [(170, 230), (195, 422), (480, 270), (640, 460)] {
            let side = if w < h { Side::Top } else { Side::Left };
            chapter.resize(w, h, side);
            let mut frame = Frame::new(w, h);
            let mut rgba = vec![0; 4 * w as usize * h as usize];
            for calm in [false, true] {
                for at in [0.0, 0.5, 1.0] {
                    let input = Input {
                        side,
                        at,
                        calm,
                        time: at,
                        dt: 1.0 / 60.0,
                        ..Input::default()
                    };
                    out.clear();
                    chapter.step(&input, &mut out);
                    frame.clear(0);
                    chapter.draw(&mut frame, &input);
                    screen.show(&frame, &chapter.mood(&input), &mut rgba);
                    assert!(
                        rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0),
                        "empty {id} at {at}, {w}x{h}, calm {calm}"
                    );
                }
            }
        }
    }
    assert!(scene("missing").is_none());
}
