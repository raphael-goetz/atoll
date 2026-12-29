//! Drive the public game callbacks. No direct writes to the hunter or renderer.
use super::*;
use crate::manor::distance2;
use atoll_game_sdk::{PropTransform, RoundOutcome};

fn opening(released: bool) -> Game {
    let mut g = just_started(1, &[]);
    if released {
        for (i, key) in [assets::HEAD, assets::EYES].into_iter().enumerate() {
            g.mock().items.insert(key.into(), format!("cnt_{i:026}"));
        }
    }
    for tick in 1..=1159 {
        g.tick(tick);
        if tick == 60 {
            let at = state(&g).seats[0].pos;
            move_to(&mut g, 0, at);
        }
        if tick == 61 {
            use_item(&mut g, 0, Kind::Runner.item(), 0);
        }
        let actions = g.mock().take();
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::ShowProp(..) | Action::GlideProp(..))),
            "tick {tick}"
        );
    }
    assert!(presence(&g).is_none());
    g
}

fn removed(actions: &[Action]) -> Vec<u8> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::RemoveProp(slot) => Some(*slot),
            _ => None,
        })
        .collect()
}

#[test]
fn the_eyes_and_shroud_glide_together_and_turn_to_the_first_sound() {
    let mut g = opening(true);
    g.tick(1160);
    let at = presence(&g).unwrap();
    assert!(distance2(at, state(&g).seats[0].pos) >= 12. * 12.);
    let calls = g.mock().take();
    let shown: Vec<_> = calls
        .iter()
        .filter_map(|a| match a {
            Action::ShowProp(slot, None, prop) => Some((*slot, prop)),
            _ => None,
        })
        .collect();
    assert_eq!(shown.len(), 2);
    for (slot, prop) in shown {
        assert_eq!(prop.item, format!("cnt_{slot:026}"));
        assert_eq!(prop.full_bright, slot == 1);
        assert_eq!(prop.transform, PropTransform::Head);
        assert_eq!(
            prop.at,
            Vec3 {
                y: at.y + 1.62,
                ..at
            }
        );
        assert_eq!(prop.scale, 0.625);
    }
    // A watcher receives the same two public displays from the host, never
    // a second copy sent by the guest.
    g.player_joined(Player {
        id: 2,
        name: "Late".into(),
    });
    let calls = g.mock().take();
    assert!(calls.contains(&Action::Watch(2, true)));
    assert!(!calls.iter().any(|a| matches!(a, Action::ShowProp(..))));
    move_to(&mut g, 0, Vec3 { x: at.x + 8., ..at });
    for now in 1161..=1175 {
        g.tick(now);
        let here = presence(&g).unwrap();
        if now <= 1170 {
            assert_eq!(here, at);
        } else {
            assert!(here.x > at.x);
        }
        let mut slots = Vec::new();
        for a in g.mock().take() {
            if let Action::GlideProp(slot, to, yaw, pitch, duration) = a {
                assert_eq!(
                    to,
                    Vec3 {
                        y: here.y + 1.62,
                        ..here
                    }
                );
                assert_eq!((yaw, pitch, duration), (-90., 0., 3));
                slots.push(slot);
            }
        }
        if (now - 1160).is_multiple_of(3) {
            assert_eq!(slots, [0, 1]);
        } else {
            assert!(slots.is_empty());
        }
    }
}

#[test]
fn a_touch_removes_both_layers_and_a_safe_return_shows_them_once() {
    let mut g = opening(true);
    g.tick(1160);
    let at = presence(&g).unwrap();
    move_to(&mut g, 0, at);
    g.mock().take();
    for now in 1161..=1178 {
        g.tick(now);
    }
    assert!(presence(&g).is_none());
    assert_eq!(removed(&g.mock().take()), [1, 0]);
    let far = Vec3 {
        x: 48.,
        y: 64.,
        z: 10.,
    };
    move_to(&mut g, 0, far);
    g.tick(1417);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::ShowProp(..)))
    );
    g.tick(1418);
    assert!(distance2(far, presence(&g).unwrap()) >= 24. * 24.);
    assert_eq!(
        g.mock()
            .take()
            .iter()
            .filter(|a| matches!(a, Action::ShowProp(_, None, _)))
            .count(),
        2
    );
}

#[test]
fn the_last_escape_and_an_aborted_round_both_clear_the_figure() {
    for abort in [false, true] {
        let mut g = opening(true);
        g.tick(1160);
        g.mock().take();
        if abort {
            g.round_ended(1, RoundOutcome::Aborted);
        } else {
            aim(&mut g, 0);
            g.tick(1161);
            turn_key(&mut g, 0);
            g.tick(1221);
            assert_eq!(state(&g).phase, Phase::Escape);
            exit(&mut g, 0);
            g.tick(1222);
            assert_eq!(state(&g).phase, Phase::End);
        }
        assert_eq!(removed(&g.mock().take()), [1, 0]);
        g.tick(1223);
        assert!(!g.mock().take().iter().any(|a| matches!(
            a,
            Action::ShowProp(..) | Action::GlideProp(..) | Action::RemoveProp(..)
        )));
    }
}

#[test]
fn a_refused_prop_leaves_dust_and_never_reappears_beside_the_player() {
    let mut g = opening(false);
    // Cover all the ghost sites for one tick, then allow one safe appearance.
    move_to(
        &mut g,
        0,
        Vec3 {
            x: 4.,
            y: 64.,
            z: -10.,
        },
    );
    g.tick(1160);
    assert!(presence(&g).is_none());
    move_to(
        &mut g,
        0,
        Vec3 {
            x: 2.,
            y: 64.,
            z: 10.,
        },
    );
    g.mock().take();
    g.mock().refuse_next.set(Some(HostError::Denied));
    g.tick(1161);
    let at = presence(&g).unwrap();
    move_to(&mut g, 0, at);
    for tick in 1162..=1179 {
        g.tick(tick);
    }
    let actions = g.mock().take();
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, Action::Particles(Some(1), dust)
        if dust.color == 0xd4eff2 && dust.count == 4))
    );
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::ShowProp(..) | Action::GlideProp(..)))
    );
    assert_eq!(state(&g).seats[0].hp.current, 13.);
}

#[test]
fn an_unpublished_game_shows_one_skull_and_takes_it_down_on_a_refused_glide() {
    let mut g = opening(false);
    g.tick(1160);
    let calls = g.mock().take();
    assert!(
        calls
            .iter()
            .any(|a| matches!(a, Action::ShowProp(0, None, prop)
        if prop.item == assets::SKULL && !prop.full_bright))
    );
    assert!(!calls.iter().any(|a| matches!(a, Action::ShowProp(1, ..))));
    // A refused pose update must not leave the old target on screen.
    g.mock().refuse_next.set(Some(HostError::LimitExceeded));
    g.tick(1163);
    assert_eq!(removed(&g.mock().take()), [0]);
    g.tick(1166);
    assert!(
        !g.mock()
            .take()
            .iter()
            .any(|a| matches!(a, Action::ShowProp(..) | Action::GlideProp(..)))
    );
}
