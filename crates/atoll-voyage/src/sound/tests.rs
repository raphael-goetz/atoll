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
            if matches!(
                part,
                Part::Kick | Part::Rim | Part::Brush | Part::Whale | Part::WhaleReply
            ) {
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
        assert_eq!(
            space.process([0.0; 2], [0.0; 2], frame as f32 / HZ, 0.0),
            [0.0; 2]
        );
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

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn full_voyage_meets_at_the_seam_without_dc_or_clipping() {
    let mut next = wav::capture("all");
    let start = next();
    let mut last = start;
    let mut sums = start.map(f64::from);
    let mut peak = 0.0_f32;
    for _ in 1..TOTAL {
        last = next();
        for (sum, value) in sums.iter_mut().zip(last) {
            assert!(value.abs() <= 0.9);
            peak = peak.max(value.abs());
            *sum += f64::from(value);
        }
    }
    assert!(peak > 0.1);
    for sum in sums {
        assert!((sum / f64::from(TOTAL)).abs() < 0.00001);
    }
    assert_eq!(start.map(pcm), last.map(pcm));
    assert_eq!(last, next());

    fn pcm(value: f32) -> i16 {
        (value * 32767.0).round() as i16
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn every_cue_has_short_distinct_variants_and_soft_edges() {
    for kind in wav::CUES {
        let mut last = Vec::new();
        for seed in 971_331..971_335 {
            let mut cue = Cue::action(kind, seed, 0.0, 0);
            let audio: Vec<_> = (0..cue.length()).map(|_| cue.sample()).collect();
            assert!(cue.done());
            assert!(audio.len() < RATE as usize * 4 / 5, "{kind:?}");
            assert_eq!(audio.first(), Some(&0.0));
            assert_eq!(audio.last(), Some(&0.0));
            assert!(audio.iter().any(|v| v.abs() > 0.005), "{kind:?}");
            assert!(audio.iter().all(|v| v.abs() <= 0.25), "{kind:?}");
            assert_ne!(audio, last, "{kind:?}");
            last = audio;
        }
    }
}

#[test]
fn bursts_are_bounded_and_action_variants_do_not_repeat() {
    let mut player = Player::new("workshop");
    for _ in 0..50 {
        player.play(Sound::Bell);
    }
    assert_eq!(player.cues.len(), 1);
    let mut previous = player.seed;
    for _ in 0..15 {
        for _ in 0..RATE / 40 {
            player.sample();
        }
        let count = player.cues.len();
        player.play(Sound::Bell);
        assert!(player.cues.len() <= 8);
        if count < 8 {
            assert_ne!(player.seed % 4, previous % 4);
        }
        previous = player.seed;
    }
}

#[test]
fn interactive_notes_follow_the_bar_across_all_inversions() {
    for bar in 0..40 {
        let mut keys = Vec::new();
        for tick in 0..48 {
            score::play(bar, tick, |part, pitch, _, _, _| {
                if matches!(part, Part::Flute | Part::Reed | Part::Strings) {
                    keys.push(pitch);
                }
            });
        }
        let mut previous = 0;
        for inversion in 0..4 {
            let pitches = score::ornament(bar, inversion);
            assert!(pitches.is_sorted() && pitches[0] > previous);
            assert_eq!(pitches[3] - pitches[0], 12);
            previous = pitches[0];
            for key in pitches {
                for &line in &keys {
                    assert!(
                        !matches!(key.abs_diff(line) % 12, 1 | 11),
                        "bar {bar}: {key} against {line}"
                    );
                }
            }
        }
    }
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn action_sounds_leave_no_echo_after_eight_tenths() {
    let mut music = Player::new("title");
    let mut busy = Player::new("title");
    for group in wav::CUES.chunks(8) {
        for &kind in group {
            busy.play(kind);
        }
        assert_eq!(busy.cues.len(), group.len());
        for _ in 0..RATE * 4 / 5 {
            music.sample();
            let stereo = busy.sample();
            assert!(stereo.iter().all(|v| v.abs() <= 0.9));
        }
        assert!(busy.cues.is_empty());
        for _ in 0..512 {
            for (a, b) in music.sample().into_iter().zip(busy.sample()) {
                assert!((a - b).abs() < 0.000_01);
            }
        }
    }
}

#[test]
fn browser_slices_match_continuous_pcm_while_scrolling() {
    let mut continuous = Player::new("title");
    let mut sliced = Player::new("title");
    let capacity = sliced.voices.capacity();
    // Offset every scene request slightly from the beat and put a partial
    // slice at every boundary. Neither should perturb the sample clock.
    let frames = BAR as usize / 4 + 19;
    let [mut left, mut right, mut a, mut b] = [(); 4].map(|_| vec![0.0; frames]);
    for name in SCENES {
        for player in [&mut continuous, &mut sliced] {
            player.scene(name);
            player.play(Sound::Chime);
        }
        continuous.render(&mut left, &mut right);
        for (l, r) in a.chunks_mut(147).zip(b.chunks_mut(147)) {
            sliced.render(l, r);
        }
        assert!(left == a && right == b, "slice boundary in {name}");
        assert_eq!(sliced.voices.capacity(), capacity);
    }
}
