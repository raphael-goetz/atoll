use super::*;

#[derive(Default)]
struct Map(HashMap<Block, u16>);

impl Map {
    fn line(end: i32) -> Self {
        Self((0..=end).map(|x| ([x, -1, 0], 1)).collect())
    }

    fn set(&mut self, at: Block, spec: &str) {
        let state = atoll_pumpkin::game_block_state(&format!("minecraft:{spec}")).unwrap();
        self.0.insert(at, state);
    }

    fn read(&self, at: Block) -> Option<u16> {
        Some(self.0.get(&at).copied().unwrap_or(0))
    }

    fn route(&self, start: Block, end: Block) -> Result<VecDeque<Step>, NoPath> {
        plan(start, end, |p| self.read(p))
    }
}

#[test]
fn a_flight_has_two_half_steps_per_stair_in_both_directions() {
    let mut map = Map::line(0);
    map.set([1, 0, 0], "oak_stairs[facing=east,half=bottom]");
    map.set([2, 1, 0], "oak_stairs[facing=east,half=bottom]");
    map.set([3, 1, 0], "stone");
    let low = [0; 3];
    let high = [3, 2, 0];
    let up = map.route(low, high).unwrap();
    let down = map.route(high, low).unwrap();
    assert_eq!(up.len(), 3);
    assert_eq!(down.len(), 3);
    assert_eq!(up[0].end(), [1.5, 1.0, 0.5]);
    assert_eq!(up[1].end(), [2.5, 2.0, 0.5]);
    for (a, b) in up.iter().zip(down.iter().rev()) {
        assert_eq!(a.start(), b.end());
        assert_eq!(a.movement, b.movement);
    }
    assert_eq!(up[0].movement, Movement::Stairs);
    assert_eq!(up[1].movement, Movement::Stairs);
    assert_eq!(up[2].movement, Movement::Walk);
}

#[test]
fn slabs_keep_the_feet_at_half_height_and_steps_need_headroom() {
    let mut map = Map::line(4);
    map.set([1, 0, 0], "stone_slab[type=bottom]");
    map.set([2, 0, 0], "stone_slab[type=top]");
    map.set([3, 1, 0], "stone");
    let route = map.route([0; 3], [4, 0, 0]).unwrap();
    assert_eq!(route[0].end(), [1.5, 0.5, 0.5]);
    assert_eq!(route[1].end(), [2.5, 1.0, 0.5]);
    assert_eq!(route[2].movement, Movement::Jump);
    map.set([2, 3, 0], "stone");
    assert!(map.route([0; 3], [4, 0, 0]).is_err());
}

#[test]
fn doors_need_a_clear_opening_and_a_click_only_for_closed_wood() {
    let mut map = Map::line(2);
    let at = [1, 0, 0];
    let goal = [2, 0, 0];
    let door = |map: &mut Map, name: &str, facing: &str, open: bool| {
        for (y, half) in [(0, "lower"), (1, "upper")] {
            map.set(
                [1, y, 0],
                &format!("{name}_door[facing={facing},half={half},open={open}]"),
            );
        }
    };
    door(&mut map, "oak", "east", false);
    let route = map.route([0; 3], goal).unwrap();
    assert_eq!(route[0].door(), Some(at));
    door(&mut map, "oak", "east", true);
    assert_eq!(route[0].refresh(|p| map.read(p)).unwrap().door(), None);
    assert!(route[1].refresh(|p| map.read(p)).is_some());
    door(&mut map, "oak", "north", true);
    assert_eq!(map.route([0; 3], goal), Err(NoPath::Blocked));
    door(&mut map, "iron", "east", false);
    assert_eq!(map.route([0; 3], goal), Err(NoPath::Blocked));
    door(&mut map, "iron", "east", true);
    assert_eq!(map.route([0; 3], goal).unwrap()[0].door(), None);
    map.set([1, 1, 0], "air");
    map.set(at, "oak_fence_gate[open=false]");
    assert_eq!(map.route([0; 3], goal), Err(NoPath::Blocked));
    map.set(at, "oak_fence_gate[open=true]");
    assert_eq!(map.route([0; 3], goal).unwrap().len(), 2);
}

#[test]
fn a_changed_block_forces_a_detour_and_a_wall_can_cut_it_off() {
    let mut map = Map::line(4);
    let goal = [4, 0, 0];
    let direct = map.route([0; 3], goal).unwrap();
    for x in 0..=4 {
        map.set([x, -1, 1], "stone");
    }
    for y in 0..=1 {
        map.set([2, y, 0], "stone");
    }
    assert!(direct[1].refresh(|p| map.read(p)).is_none());
    let detour = map.route([0; 3], goal).unwrap();
    assert_eq!(detour.len(), 6);
    assert!(detour.iter().any(|s| s.end() == [2.5, 0.0, 1.5]));
    map.set([2, 0, 1], "oak_fence");
    assert_eq!(map.route([0; 3], goal), Err(NoPath::Blocked));
    let beside = map.route([0; 3], [2, 0, 0]).unwrap();
    assert_eq!(beside.back().unwrap().end(), [1.5, 0.0, 0.5]);
}

#[test]
fn drops_stop_at_three_and_check_the_whole_column() {
    let mut map = Map::line(0);
    map.set([1, -4, 0], "stone");
    let down = map.route([0; 3], [1, -3, 0]).unwrap();
    assert_eq!(down[0].movement, Movement::Drop);
    assert_eq!(map.route([1, -3, 0], [0; 3]), Err(NoPath::Blocked));
    map.set([1, 1, 0], "stone");
    assert_eq!(map.route([0; 3], [1, -3, 0]), Err(NoPath::Blocked));
    map.set([1, 1, 0], "air");
    map.set([1, -4, 0], "air");
    map.set([1, -5, 0], "stone");
    assert_eq!(map.route([0; 3], [1, -4, 0]), Err(NoPath::Blocked));
}

#[test]
fn a_straight_ladder_reaches_the_landing() {
    let mut map = Map::line(0);
    for y in 0..=3 {
        map.set([1, y, 0], "ladder");
    }
    map.set([2, 3, 0], "stone");
    for (from, to) in [([0; 3], [2, 4, 0]), ([2, 4, 0], [0; 3])] {
        let route = map.route(from, to).unwrap();
        assert!(route.iter().any(|s| s.movement == Movement::Climb));
        assert_eq!(route.back().unwrap().to.at, to);
    }
}

#[test]
fn fire_lava_deep_water_and_unknown_terrain_do_not_make_shortcuts() {
    let mut map = Map::line(2);
    let end = [2, 0, 0];
    for hazard in ["fire", "soul_fire", "lava", "campfire", "magma_block"] {
        map.set([1, 0, 0], hazard);
        assert_eq!(map.route([0; 3], end), Err(NoPath::Blocked), "{hazard}");
    }
    map.set([1, 0, 0], "water");
    assert!(map.route([0; 3], end).is_ok());
    map.set([1, -1, 0], "water");
    map.set([1, -2, 0], "stone");
    assert_eq!(map.route([0; 3], end), Err(NoPath::Blocked));
    assert_eq!(plan([0; 3], end, |_| None), Err(NoPath::Unknown));
}

#[test]
fn exploration_uses_reachable_preferences_and_long_searches_yield_then_stop() {
    let map = Map::line(5);
    let mut search = Search::new([0; 3], None);
    let route = loop {
        if let Some(route) = search
            .advance(|p| map.read(p), |p| u64::from(p[0] == 3))
            .unwrap()
        {
            break route;
        }
    };
    assert_eq!(route.back().unwrap().to.at, [3, 0, 0]);
    let plane = |[_, y, _]: Block| Some(u16::from(y == -1));
    let mut search = Search::new([0; 3], Some([5000, 0, 0]));
    assert_eq!(search.advance(plane, |_| 0), Ok(None));
    assert_eq!(plan([0; 3], [5000, 0, 0], plane), Err(NoPath::Limit));
}
