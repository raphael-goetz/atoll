//! Exercise the pure browser calculations on the native test runner.
#[path = "../src/web/rule.rs"]
mod rule;
#[path = "../src/web/scroll.rs"]
mod scroll;
#[path = "../src/web/wipe.rs"]
mod wipe;

#[test]
fn the_hotbar_and_closing_band_fit_the_panorama() {
    use atoll_tide::{Frame, Screen};
    use atoll_voyage::{Input, Out, Side, scene};
    let mut screen = Screen::new();
    for (w, h) in [
        (160, 150),
        (195, 150),
        (195, 180),
        (384, 240),
        (342, 100),
        (342, 150),
        (427, 120),
        (480, 160),
        (854, 100),
        (427, 140),
        (480, 190),
        (854, 190),
        (960, 143),
    ] {
        let mut frame = Frame::new(w, h);
        let mut pixels = vec![0; (w * h * 4) as usize];
        for name in ["title", "arena", "workshop", "map", "tern", "deep", "dawn"] {
            let mut scene = scene(name).expect("known hotbar scene");
            let h = if name == "dawn" { 130 } else { h };
            scene.resize(w, h, Side::Middle);
            if frame.h() != h {
                frame = Frame::new(w, h);
                pixels.resize((w * h * 4) as usize, 0);
            }
            let input = Input {
                side: Side::Middle,
                at: 0.5,
                ..Input::default()
            };
            scene.step(&input, &mut Out::default());
            frame.clear(0);
            scene.draw(&mut frame, &input);
            screen.show(&frame, &scene.mood(&input), &mut pixels);
            assert!(
                pixels.as_chunks::<4>().0.windows(2).any(|p| p[0] != p[1]),
                "{name} blank at {w}x{h}"
            );
        }
    }
}
