//! Exercise the pure browser calculations on the native test runner.
#[path = "../src/web/reader/chapter.rs"]
mod chapter;
#[path = "../src/web/reader/navigation.rs"]
mod navigation;
#[path = "../src/web/rule.rs"]
mod rule;
#[path = "../src/web/scroll.rs"]
mod scroll;
#[path = "../src/web/reader/search.rs"]
mod search;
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
            let (rgba, _) = pixels.as_chunks::<4>();
            assert!(
                rgba.iter().any(|p| p != &rgba[0]),
                "{name} blank at {w}x{h}"
            );
        }
    }
}

/// Run with --ignored --nocapture to measure local input latency. Keep
/// machine speed out of the pass criteria on shared CI runners.
#[test]
#[ignore = "local timing sample for the documentation reader"]
fn reader_typing_on_35000_words() {
    use search::{Index, Query, Section};
    use std::{hint::black_box, time::Instant};

    let index = Index::new(
        (0..350)
            .map(|i| Section {
                url: format!("guide-{}.html#{i}", i / 10),
                title: "Configure servers".into(),
                heading: format!("Version {i}"),
                text: (0..100)
                    .map(|n| format!("setting{} ", (i * 100 + n) % 5000))
                    .collect(),
            })
            .collect(),
    );
    for term in [
        "s",
        "sett",
        "settnig",
        "version setting9",
        "server settign123",
        "missing",
    ] {
        let start = Instant::now();
        for _ in 0..50 {
            let query = Query::new(black_box(term));
            for hit in index.find(&query) {
                black_box(query.marks(hit.excerpt).count());
            }
        }
        eprintln!("{term:?}: {:?} per input", start.elapsed() / 50);
    }
}
