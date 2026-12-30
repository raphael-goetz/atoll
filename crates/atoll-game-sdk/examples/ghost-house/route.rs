//! The game and the walking bots use the same draw, independent of the lot.

pub(super) fn keys(override_count: usize, haunted: usize) -> usize {
    match (override_count, haunted) {
        (0, 1) => 4,
        (0, 2..=4) => 3,
        (0, _) => 2,
        (count, _) => count.min(4),
    }
}

/// Visit each occupied floor once before drawing a second site on any floor.
/// Within each pass, keep the order of the round's shuffle.
pub(super) fn draw(
    floors: impl Iterator<Item = i32>,
    shuffle: impl FnOnce(&mut [usize]),
) -> Vec<usize> {
    let floors: Vec<_> = floors.collect();
    let mut order: Vec<_> = (0..floors.len()).collect();
    shuffle(&mut order);
    let mut visits = std::collections::BTreeMap::new();
    let mut passes = vec![Vec::new(); order.len()];
    for i in order {
        let pass = visits.entry(floors[i]).or_insert(0_usize);
        passes[*pass].push(i);
        *pass += 1;
    }
    passes.into_iter().flatten().collect()
}

#[test]
fn each_pass_uses_only_distinct_floors_even_when_one_runs_out() {
    let floors = [3, 3, 3, 5, 5, 8];
    assert_eq!(
        draw(floors.into_iter(), |order| order.reverse()),
        [5, 4, 2, 3, 1, 0]
    );
}
