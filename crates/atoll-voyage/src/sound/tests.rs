use super::*;

#[test]
fn no_sustained_minor_seconds_even_when_layers_overlap() {
    // All tonal parts can meet during a transition. Compare the events the
    // conductor actually emits, including tails from the preceding cycle.
    let mut held = Vec::new();
    let mut clashes = Vec::new();
    for now in 0..(41 * 48) {
        let bar = now / 48 % 40;
        let tick = (now % 48) as u8;
        held.retain(|&(_, _, end)| end > now);
        score::play(bar, tick, |part, pitch, length, _, _| {
            if matches!(part, Part::Kick | Part::Rim | Part::Brush | Part::Whale) {
                return;
            }
            let end = now + usize::from(length);
            for &(other, key, until) in &held {
                if matches!(pitch.abs_diff(key) % 12, 1 | 11) && end.min(until) - now > 6 {
                    clashes.push((bar + 1, tick, part, pitch, other, key, end.min(until) - now));
                }
            }
            held.push((part, pitch, end));
        });
        assert!(held.len() <= 28);
    }
    assert!(clashes.is_empty(), "bar, tick, voices, ticks: {clashes:?}");
}

#[test]
fn silence_stays_silent_and_master_has_headroom() {
    let mut space = Space::new();
    for frame in 0..RATE {
        assert_eq!(space.process([0.0; 2], frame as f32 / HZ, 0.0), [0.0; 2]);
    }
    for i in -10_000..=10_000 {
        assert!(space::limit(i as f32 / 100.0).abs() <= 0.9);
    }
}

#[test]
fn scrolling_starts_on_beats_and_retargets_without_a_jump() {
    let mut player = Player::new("title");
    player.sample();
    player.scene("dawn");
    for _ in 1..BAR / 4 {
        player.sample();
    }
    assert_eq!(player.faders.current, MIX[0]);
    player.sample();
    assert_eq!(player.faders.scene, 8);
    for _ in 1..BAR {
        player.sample();
    }
    let before = player.faders.current;
    assert!((before[6] - 0.5).abs() < 0.0001);
    player.scene("deep");
    player.scene("map");
    player.sample();
    assert_eq!(player.faders.from, before);
    for _ in 1..BAR * 2 {
        player.sample();
    }
    for (actual, expected) in player.faders.current.into_iter().zip(MIX[4]) {
        assert!((actual - expected).abs() < 0.0001);
    }
}
