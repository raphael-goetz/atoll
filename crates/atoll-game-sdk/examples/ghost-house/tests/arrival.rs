//! A first visit with the default clocks and no gift selection.
use super::*;

// The mock hall has a level floor and no pathfinding. Follow the visible
// target at walking speed, then sneak away after the first scare.
fn approach(g: &mut Game, target: Vec3, speed: f64) {
    let pos = state(g).seats[0].pos;
    let (dx, dz) = (target.x - pos.x, target.z - pos.z);
    let step = speed / dx.hypot(dz).max(speed);
    move_to(
        g,
        0,
        Vec3 {
            x: pos.x + dx * step,
            z: pos.z + dz * step,
            ..pos
        },
    );
}

#[test]
fn the_first_visit_teaches_one_step_at_a_time_and_keeps_aim_clear() {
    let mut g = just_started(1, &[("turns", "0")]);
    let mut titles = Vec::new();
    let mut messages = Vec::new();
    let mut touch = None;
    let mut returned = false;
    // Two seconds in the queue, then 178 seconds on the match clock.
    for now in 1..=178 * 20 {
        if (461..=960).contains(&now) || touch.is_some() {
            let plate = state(&g).seats[0].lock_at;
            let stand = Vec3 {
                z: plate.z - 2.,
                ..plate
            };
            approach(&mut g, stand, if touch.is_none() { 0.21 } else { 0.065 });
        } else if now > 1160
            && let Some(at) = presence(&g)
        {
            approach(&mut g, at, 0.21);
        }
        g.tick(now);
        let calls = g.mock().take();
        for action in &calls {
            match action {
                Action::Title(_, Some(card)) => titles.push((now, card.text.clone())),
                Action::Message(_, line) => messages.push((now, line.clone())),
                _ => {}
            }
        }
        let line = |part: &str| {
            calls
                .iter()
                .any(|a| matches!(a, Action::ActionBar(Some(1), text) if text.contains(part)))
        };
        let heard = |cue: &str| {
            calls
                .iter()
                .any(|a| matches!(a, Action::Sound(_, sound) if sound.name == cue))
        };
        match now {
            60 => {
                let pos = state(&g).seats[0].pos;
                move_to(&mut g, 0, pos);
            }
            61 => assert!(
                messages
                    .iter()
                    .any(|(_, text)| text.contains("Turn three keys, then escape")
                        && text.contains("red lock"))
            ),
            80 => assert!(line("4 shows the way")),
            160 => assert!(heard(assets::BEHIND[3])),
            180 => assert!(line("/pictures off")),
            260 => assert!(line("You’ll get Trail")),
            340 => assert!(heard(assets::BEHIND[0])),
            360 => {
                assert_eq!(state(&g).seats[0].kind, Some(Kind::Locksmith));
                assert!(line("Right-click 1 for a trail"));
            }
            460 => assert!(line("Scout")),
            560 => assert!(line("copper")),
            660 => assert!(line("Scratching")),
            760 => assert!(line("sneak")),
            860 => assert!(line("glint")),
            960 => {
                assert!(heard(assets::SLAM));
                assert!(
                    messages
                        .iter()
                        .any(|(_, text)| text.contains("10s before the house wakes"))
                );
                use_item(&mut g, 0, Kind::Locksmith.item(), 0);
            }
            980 => {
                assert!(line("Lock in reach"));
                turn_key(&mut g, 0);
            }
            984 => assert!(line("Opening")),
            1010 => {
                assert_eq!(state(&g).locks(), (1, 3));
                assert!(
                    messages
                        .iter()
                        .any(|(_, text)| text.starts_with("Lock open. Find"))
                );
                assert!(calls.iter().any(|a| matches!(a,
                    Action::BossBar(None, _, Some(bar)) if bar.text.contains("Turns 1/3"))));
            }
            1160 => assert!(presence(&g).is_some()),
            _ => {}
        }
        if calls.iter().any(|a| matches!(a, Action::Push(1, _))) {
            assert_eq!(touch.replace(now), None);
            assert!(heard(assets::SCREAM));
            assert_eq!(state(&g).seats[0].hp.current, 13.);
            assert!(
                messages
                    .iter()
                    .any(|(t, text)| *t == now && text.contains("gone for 12s"))
            );
            // Break sight and stay quiet. No second hit can come through
            // the wall, even if the hunter returns to the same corner.
            g.mock().obstructed = true;
            g.mock().motion.insert(1, (true, false, 0));
        }
        if let Some(hit) = touch {
            if now < hit + 240 {
                assert!(presence(&g).is_none());
            } else {
                returned |= presence(&g).is_some();
            }
        }
    }
    assert!(touch.is_some() && returned);
    assert_eq!(state(&g).phase, Phase::Hunt);
    assert_eq!(state(&g).seats[0].hp.current, 13.);
    assert_eq!(titles, [(61, "You are alone".to_owned())]);
    assert_eq!(
        messages
            .iter()
            .filter(|(_, s)| s.contains("The hunt begins"))
            .count(),
        1
    );
}

#[test]
fn a_return_near_zero_does_not_repeat_the_opening_over_the_hunt() {
    let mut g = with_options(2, &[]);
    let s = &state(&g).seats[1];
    let (id, name) = (s.id, s.name.clone());
    g.tick(895);
    g.player_left(id);
    g.tick(899);
    g.mock().take();
    g.player_joined(Player { id: 8, name });
    g.tick(900);
    let calls = g.mock().take();
    assert!(calls.iter().any(|a| matches!(a, Action::Equip(8, ..))));
    assert!(!calls.iter().any(|a| matches!(a, Action::Title(..))));
}

#[test]
fn a_missed_or_interrupted_turn_explains_how_to_recover() {
    let mut g = with_options(2, &[]);
    begin_hunt(&mut g);
    let s = &state(&g).seats[1];
    let (player, key) = (s.id, assets::KEY[s.colour]);
    use_item(&mut g, 1, key, KEY_SLOT);
    for now in [901, 921] {
        g.tick(now);
        assert!(state(&g).seats[1].opening.is_none());
        assert!(g.mock().take().iter().any(|a| matches!(a,
            Action::ActionBar(Some(id), text) if *id == player && text.contains("within 3 blocks"))));
        aim(&mut g, 1);
        g.mock().look.insert(player, SOUTH);
        turn_key(&mut g, 1);
        if now == 901 {
            g.mock().look.insert(player, Vec3 { z: -1., ..SOUTH });
        }
    }
    g.tick(981);
    assert_eq!(state(&g).phase, Phase::Escape);
}

#[test]
fn the_solo_goal_uses_the_authors_quota() {
    let mut g = just_started(1, &[("turns", "3"), ("quota", "50")]);
    g.tick(60);
    g.tick(61);
    assert_eq!(state(&g).locks(), (0, 2));
    assert!(g.mock().take().iter().any(|a| matches!(a,
        Action::Message(Some(1), line) if line.contains("Turn two keys"))));
}

#[test]
fn the_solo_trail_points_back_to_a_plate_out_of_view_only_while_active() {
    let mut g = house_hunt(Kind::Locksmith);
    use_item(&mut g, 0, Kind::Locksmith.item(), 0);
    let lock = state(&g).seats[0].lock_at;
    // Looking south, east is left. Keep the plate outside turning range.
    for (tick, x, z, direction) in [
        (1020, 0., 7., "Turn around"),
        (1040, -7., 0., "Turn left"),
        (1060, 7., 0., "Turn right"),
        (1080, 0., -7., "Straight ahead"),
        (1120, 0., -7., "key in slot 9"),
    ] {
        move_to(
            &mut g,
            0,
            Vec3 {
                x: lock.x + x,
                y: lock.y - 1.5,
                z: lock.z + z,
            },
        );
        g.tick(tick);
        assert!(g.mock().take().iter().any(|a| matches!(a,
            Action::ActionBar(Some(1), line) if line.contains(direction))));
    }
}
