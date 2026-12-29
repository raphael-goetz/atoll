use atoll_testkit::{BotEvent, navigation::plan};

use super::*;

const START: Point = [0.5, 64.0, 0.5];

fn place(view: &mut View, position: Point) {
    view.observe(BotEvent::PositionSync {
        position,
        yaw: 0.0,
        pitch: 0.0,
    });
}

fn corridor() -> View {
    let mut view = View::default();
    place(&mut view, START);
    let states = (0..=10)
        .flat_map(|x| (63..=67).map(move |y| ([x, y, 0], u16::from(y == 63))))
        .collect();
    view.observe(BotEvent::BlocksChanged {
        states,
        section: true,
    });
    view
}

fn step(trip: &mut Journey, view: &View, position: Point, pace: Pace) -> Result<Tick> {
    // Slow machines can yield in the middle of even a short search.
    let replans = trip.replans;
    let tick = loop {
        let tick = trip.next(view, position, Duration::ZERO, pace, |_| 0)?;
        if tick != Tick::Wait || trip.search.is_none() || trip.replans != replans {
            break tick;
        }
    };
    if let Tick::Move(to, _) = tick {
        trip.expected = to;
    }
    Ok(tick)
}

#[test]
fn twenty_steps_cover_one_second_at_the_requested_pace() -> Result<()> {
    let view = corridor();
    for (pace, speed) in [(Pace::Sneak, 1.3), (Pace::Walk, 4.316), (Pace::Run, 5.6)] {
        let mut trip = Journey::new(Some([10, 64, 0]), START, view.syncs);
        let mut position = START;
        let mut moved = 0;
        while moved < 20 {
            match step(&mut trip, &view, position, pace)? {
                Tick::Move(to, true) => {
                    assert!(to[0] - position[0] <= pace.speed() + 1e-8);
                    position = to;
                    moved += 1;
                }
                Tick::Wait => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!((position[0] - START[0] - speed).abs() < 1e-8);
    }
    Ok(())
}

#[test]
fn a_group_shares_one_click_until_the_block_update_can_arrive() {
    let mut clicks = DoorClicks::default();
    let at = [1, 64, 0];
    let now = Instant::now();
    let here = Some("minecraft:overworld".to_owned());
    let granted = (0..20)
        .filter(|_| clicks.claim(here.clone(), at, now))
        .count();
    assert_eq!(granted, 1);
    assert!(clicks.claim(here.clone(), [2, 64, 0], now));
    assert!(clicks.claim(Some("minecraft:the_end".to_owned()), at, now));
    assert!(clicks.claim(here, at, now + Duration::from_millis(500)));
}

#[test]
fn a_door_needs_one_click_and_both_open_halves_before_moving() -> Result<()> {
    let mut view = corridor();
    let door = |view: &mut View, y, half, open| {
        let spec = format!("minecraft:oak_door[facing=east,half={half},open={open}]");
        let state = atoll_pumpkin::game_block_state(&spec).unwrap();
        view.observe(BotEvent::BlocksChanged {
            section: false,
            states: vec![([1, y, 0], state)],
        });
    };
    door(&mut view, 64, "lower", false);
    door(&mut view, 65, "upper", false);
    let mut trip = Journey::new(Some([2, 64, 0]), START, view.syncs);
    let mut next = |view: &View| step(&mut trip, view, START, Pace::Walk);
    assert_eq!(next(&view)?, Tick::Open([1, 64, 0]));
    assert_eq!(next(&view)?, Tick::Wait);
    // Waiting for a companion's click is bounded too.
    let mut refused = Journey::new(Some([2, 64, 0]), START, view.syncs);
    refused.door_since = Some(Instant::now() - Duration::from_secs(3));
    let error = step(&mut refused, &view, START, Pace::Walk).unwrap_err();
    assert!(error.to_string().contains("door did not open"));
    door(&mut view, 64, "lower", true);
    assert_eq!(next(&view)?, Tick::Wait);
    door(&mut view, 65, "upper", true);
    assert!(matches!(next(&view)?, Tick::Move(_, true)));
    Ok(())
}

#[test]
fn a_teleport_reverses_the_route_and_an_edit_stops_the_next_step() -> Result<()> {
    let mut view = corridor();
    let mut trip = Journey::new(Some([4, 64, 0]), START, view.syncs);
    assert!(
        matches!(step(&mut trip, &view, START, Pace::Walk)?, Tick::Move(p, _) if p[0] > START[0])
    );
    let beyond = [8.5, 64.0, 0.5];
    place(&mut view, beyond);
    assert_eq!(step(&mut trip, &view, beyond, Pace::Walk)?, Tick::Wait);
    let Tick::Move(at, true) = step(&mut trip, &view, beyond, Pace::Walk)? else {
        panic!("no step from the new position");
    };
    assert!(at[0] < beyond[0]);
    view.observe(BotEvent::BlocksChanged {
        section: true,
        states: vec![([7, 64, 0], 1), ([7, 65, 0], 1)],
    });
    assert_eq!(step(&mut trip, &view, at, Pace::Walk)?, Tick::Wait);
    let error = step(&mut trip, &view, at, Pace::Walk).unwrap_err();
    assert_eq!(error.downcast_ref::<NoPath>(), Some(&NoPath::Blocked));
    Ok(())
}

#[test]
fn jumps_clear_the_riser_and_falls_start_beyond_the_edge() {
    let map = |at: [i32; 3]| Some(u16::from(matches!(at, [0, -1, 0] | [1, 0, 0] | [2, -3, 0])));
    let path = plan([0; 3], [2, -2, 0], map).unwrap();
    let mut seen_air = [false; 2];
    for (i, step) in path.into_iter().enumerate() {
        let mut stride = Stride::default();
        let mut at = step.start();
        while at != step.end() {
            let (to, ground) = stride.advance(step, at, Pace::Run.speed());
            if !ground {
                seen_air[i] = true;
            }
            if to[0] > 0.7 && to[0] < 2.3 {
                assert!(to[1] >= 1.0, "{to:?} intersects the step");
            }
            assert_ne!(at, to);
            at = to;
        }
    }
    assert_eq!(seen_air, [true; 2]);
}
