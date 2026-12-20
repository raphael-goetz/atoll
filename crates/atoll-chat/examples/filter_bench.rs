//! Single-thread filter throughput. Run with
//! `cargo run -p atoll-chat --release --example filter_bench`.
//! Compilation and fixture generation are outside the timed interval.

use std::{error::Error, hint::black_box, time::Instant};

use atoll_chat::filter::CompiledFilter;
use atoll_types::chat::filter::{Action, FilterSet, Matcher, Rule};

fn main() -> Result<(), Box<dyn Error>> {
    const MESSAGES: usize = 20_000;
    const PATTERNS: usize = 5_000;
    let pattern = |index: usize| {
        let suffix: String = [676, 26, 1]
            .map(|place| char::from(b'a' + ((index / place) % 26) as u8))
            .into_iter()
            .collect();
        format!("marker{suffix}")
    };
    let filter = CompiledFilter::compile(&FilterSet {
        name: "bench".into(),
        revision: 1,
        rules: (0..PATTERNS)
            .map(|i| Rule {
                matcher: Matcher::Pattern(pattern(i)),
                action: Action::Mask,
            })
            .collect(),
    })?;
    let samples: Vec<_> = (0..PATTERNS)
        .map(|i| {
            let tail = if i.is_multiple_of(2) {
                pattern(i)
            } else {
                "unmatched".into()
            };
            format!("{}{tail}", "sample ".repeat(70) + " ")
        })
        .collect();
    for sample in samples.iter().take(100) {
        black_box(filter.evaluate(sample)?);
    }
    let start = Instant::now();
    let mut hits = 0;
    for sample in samples.iter().cycle().take(MESSAGES) {
        let result = black_box(filter.evaluate(black_box(sample))?);
        hits += usize::from(result.action == Action::Mask);
    }
    let elapsed = start.elapsed().as_secs_f64();
    if hits != MESSAGES / 2 {
        return Err("unexpected match count".into());
    }
    println!(
        "single thread, {PATTERNS} patterns, {MESSAGES} messages of 500 bytes, {hits} hits, {elapsed:.3}s, {:.0} messages/s",
        MESSAGES as f64 / elapsed,
    );
    Ok(())
}
