//! Deterministic simulation and per-stage timing for native previews.

use super::{Image, Result, args::Options, contact::Sheet, help};
use atoll_tide::{Frame, Rect, Screen};
use atoll_voyage::{Input, Out, SCENES, Side, art, scene};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Times {
    total: Duration,
    worst: Duration,
    count: u32,
}
impl Times {
    fn record(&mut self, since: Instant) {
        let t = since.elapsed();
        self.total += t;
        self.worst = self.worst.max(t);
        self.count += 1;
    }
    fn report(&self, label: &str) {
        println!(
            "  {label:4}  {:>7.3} ms avg  {:>7.3} ms max  ({})",
            self.total.as_secs_f64() * 1000. / f64::from(self.count.max(1)),
            self.worst.as_secs_f64() * 1000.,
            self.count
        );
    }
}

pub(crate) fn preview(args: &[String]) -> Result<()> {
    if help(args) {
        return Ok(());
    }
    let options = Options::read(&args[1..])?;
    let names = if args[0] == "all" {
        &SCENES[..]
    } else {
        &[args[0].as_str()]
    };
    let count = names.len() * options.film * options.at.len();
    let area = options
        .sizes
        .iter()
        .map(|&(w, h)| w as usize * h as usize)
        .sum::<usize>();
    if count.saturating_mul(area) > 64_000_000 {
        return Err("too many pixels for a single sheet".into());
    }
    let mut sheet = Sheet::default();
    let mut screen = Screen::new();
    for &name in names {
        for &(w, h) in &options.sizes {
            let side = options.side.unwrap_or_else(|| side_for(name, w, h));
            let (mut step, mut draw, mut show) =
                (Times::default(), Times::default(), Times::default());
            let mut frame = Frame::new(w, h);
            for &at in &options.at {
                let mut scene = scene(name)
                    .or_else(|| (name == "folk").then(atoll_voyage::folk::cast))
                    .or_else(|| {
                        (name == "blocks").then(|| {
                            Box::new(super::blocks::Village) as Box<dyn atoll_voyage::Scene>
                        })
                    })
                    .ok_or_else(|| format!("unknown scene {name:?} (see look --help)"))?;
                scene.resize(w, h, side);
                let mut out = Out::new();
                let mut input = Input {
                    at,
                    side,
                    calm: options.calm,
                    pointer: options.tap.or(options.pointer),
                    down: options.tap.is_some(),
                    tap: options.tap.is_some(),
                    said: &options.said,
                    ..Input::default()
                };
                let start = Instant::now();
                scene.step(&input, &mut out);
                step.record(start);
                // Sample a single 60 Hz simulation. An intermediate film exposure
                // must never insert an extra step into a later still.
                let mut tick = 0u32;
                for i in 0..options.film {
                    let time = options.time + options.every * i as f32;
                    while tick < (time * 60.).floor() as u32 {
                        tick += 1;
                        input.dt = 1. / 60.;
                        input.time = tick as f32 / 60.;
                        input.tap = false;
                        input.down = false;
                        input.pointer = options.pointer.or(options.tap);
                        input.said = &[];
                        out.clear();
                        let start = Instant::now();
                        scene.step(&input, &mut out);
                        step.record(start);
                    }
                    input.time = time;
                    let mut image = Image {
                        width: w as usize,
                        height: h as usize,
                        pixels: vec![[0; 4]; w as usize * h as usize],
                    };
                    let start = Instant::now();
                    frame.clear(0);
                    scene.draw(&mut frame, &input);
                    let mood = scene.mood(&input);
                    draw.record(start);
                    let start = Instant::now();
                    screen.show(&frame, &mood, image.pixels.as_flattened_mut());
                    show.record(start);
                    if options.words {
                        outline(&mut image, side);
                    }
                    let label = format!(
                        "{name}  {w}x{h}  {at:.2}  {time:.2}s  {side:?}{}",
                        if options.calm { "  calm" } else { "" }
                    );
                    sheet.push(label, image);
                }
            }
            println!("{name}  {w}x{h}  {side:?}");
            step.report("step");
            draw.report("draw");
            show.report("show");
        }
    }
    let (mut raw, mut packed) = (0, 0);
    for &(path, before, after) in art::SIZES {
        if names.iter().any(|name| {
            path.split_once('/')
                .is_some_and(|(owner, _)| owner == *name)
        }) {
            println!("  {path}  {before} -> {after} B");
        }
        raw += before;
        packed += after;
    }
    println!("Art total  {raw} ink bytes -> {packed} packed bytes");
    sheet.save(&options, false)
}
fn side_for(name: &str, w: i32, h: i32) -> Side {
    if name == "blocks" || super::args::FRAMES.iter().any(|&(_, size)| size == (w, h)) {
        Side::Middle
    } else if h > w || matches!(name, "arena" | "workshop" | "map" | "dawn") {
        Side::Top
    } else {
        Side::Left
    }
}
fn outline(image: &mut Image, side: Side) {
    let (w, h) = (image.width as i32, image.height as i32);
    let r = match side {
        Side::Left => Rect::new(0, h * 14 / 100, w * 42 / 100, h * 86 / 100 - h * 14 / 100),
        Side::Right => Rect::new(
            w - w * 42 / 100,
            h * 14 / 100,
            w * 42 / 100,
            h * 86 / 100 - h * 14 / 100,
        ),
        Side::Top => Rect::new(0, 0, w, h * 46 / 100),
        Side::Bottom => Rect::new(0, h - h * 46 / 100, w, h * 46 / 100),
        Side::Middle => Rect::new(w * 29 / 100, h * 27 / 100, w * 42 / 100, h * 46 / 100),
    };
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            if y == r.y || x == r.x || y == r.bottom() - 1 || x == r.right() - 1 {
                image.pixels[y as usize * image.width + x as usize] = if (x + y) & 7 < 4 {
                    [255, 247, 227, 255]
                } else {
                    [10, 9, 32, 255]
                };
            }
        }
    }
}
