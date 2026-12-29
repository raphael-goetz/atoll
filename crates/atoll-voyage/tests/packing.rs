//! Keep the build-time encoder in lockstep with the run-time decoder.

#[path = "../build/pack.rs"]
mod pack;
use atoll_tide::{Rng, Sprite};

fn roundtrip(data: &[u8]) -> usize {
    // Generated art has process lifetime, as do these small in-memory fixtures.
    let bytes = pack::pack(data).leak();
    let s = Sprite::packed(data.len() as i32, 1, 0, 0, bytes);
    assert_eq!(s.pixels(), data);
    assert!(std::ptr::eq(s.pixels(), s.pixels()));
    bytes.len()
}

#[test]
fn repeated_ink_and_overlapping_backreferences_shrink() {
    assert!(roundtrip(&[255; 512]) < 24);
    let wave = [1, 2, 3, 4, 0, 0, 0, 0, 0, 135].repeat(500);
    assert!(roundtrip(&wave) < wave.len() / 8);
}

#[test]
fn literals_runs_and_final_short_packets_roundtrip() {
    let mut random = Rng::new(12);
    for size in [0, 1, 2, 3, 4, 64, 65, 66, 67, 127, 128, 129, 257, 65_600] {
        let data: Vec<_> = (0..size).map(|_| random.next() as u8).collect();
        roundtrip(&data);
    }
    for size in [1, 2, 3, 64, 65, 66, 67, 130, 131, 132, 133] {
        let mut pixels = vec![1, 2, 3, 4];
        pixels.extend(std::iter::repeat_n(7, size));
        pixels.extend([5, 6]);
        roundtrip(&pixels);
    }
}
