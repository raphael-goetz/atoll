//! Shared by the game and the walking bot. The shuffled first colour stays
//! the same for every roster. Subsequent turns prefer distant, unused plates.

pub(super) fn turns(override_count: usize, haunted: usize, house: bool) -> usize {
    match (override_count, haunted) {
        // One hunter without a body to wound, however many people run.
        (0, _) if house => 3,
        (0, 1) => 3,
        (0, 2 | 3) => 2,
        (0, _) => 1,
        (count, _) => count.min(4),
    }
}

pub(super) fn next_colour(
    colour: usize,
    visited: &mut u8,
    colours: usize,
    distance: impl Fn(usize) -> f64,
) -> usize {
    *visited |= 1 << colour;
    if visited.count_ones() as usize == colours {
        *visited = 1 << colour;
    }
    (0..colours)
        .filter(|&i| *visited & (1 << i) == 0)
        .max_by(|&a, &b| distance(a).total_cmp(&distance(b)))
        .unwrap_or((colour + 1) % colours)
}
