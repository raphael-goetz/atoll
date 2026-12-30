//! The game and the walking bots use the same draw, independent of the lot.

pub(super) fn haunted(players: usize, ghosts: usize, house: u8) -> usize {
    if house == 2 || (players == 1 && house == 1) {
        return players;
    }
    let count = if ghosts == 0 {
        players.div_ceil(8)
    } else {
        ghosts
    };
    players - count.min(players.saturating_sub(1))
}

pub(super) fn keys(override_count: usize, haunted: usize, places: usize) -> usize {
    match (override_count, haunted) {
        (0, 1) => 4,
        (0, 2..=4) => 3,
        (0, _) => 2,
        (count, _) => count.min(4),
    }
    .min(places / haunted.max(1))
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

// On a map with competing doorways the planner supplies floor-balanced
// orders whose longest playable prefix has been walked. A smaller deal
// can use any prefix because a route never needs an undrawn vault as floor.
pub(super) fn playable(order: Vec<usize>, layouts: Option<&str>, dealt: usize) -> Vec<usize> {
    let Some(layouts) = layouts else { return order };
    let choices: Vec<_> = layouts.split(';').collect();
    let index = order.first().copied().unwrap_or_default() % choices.len();
    let mut redraw = None;
    for (row, layout) in choices.iter().enumerate() {
        let mut selected = Vec::new();
        for field in layout.split(',') {
            let Ok(site) = field.parse::<usize>() else {
                return order;
            };
            if site >= order.len() || selected.contains(&site) {
                return order;
            }
            selected.push(site);
        }
        if order.iter().take(dealt).all(|site| selected.contains(site)) {
            return order;
        }
        if row == index && selected.len() >= dealt {
            redraw = Some(selected);
        }
    }
    redraw.unwrap_or(order)
}

#[test]
fn a_redraw_uses_a_checked_order_even_if_the_original_would_seal_both_doors() {
    for first in 0..4 {
        let mut order = vec![0, 1, 2, 3];
        order.rotate_left(first);
        let selected = playable(order, Some("0,2,3;1,3,2"), 3);
        assert!(!selected[..3].contains(&0) || !selected[..3].contains(&1));
    }
}

#[test]
fn each_pass_uses_only_distinct_floors_even_when_one_runs_out() {
    let floors = [3, 3, 3, 5, 5, 8];
    assert_eq!(
        draw(floors.into_iter(), |order| order.reverse()),
        [5, 4, 2, 3, 1, 0]
    );
}
