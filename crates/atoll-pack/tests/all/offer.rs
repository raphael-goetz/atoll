//! Connection-level pack readiness, without sockets, clocks or engine dependencies.
#![cfg(test)]
#![allow(clippy::unwrap_used)]

use std::time::Duration;

use atoll_pack::{
    host::DeliveryPack,
    offer::{Action::*, Gate, Offer, OfferError, PackSession, Phase, Response::*},
};
use atoll_store::BlobId;
use atoll_types::ReleaseId;
use sha1::{Digest, Sha1};
use uuid::Uuid;

const SESSION: Uuid = Uuid::from_u128(100);
const NOW: Duration = Duration::ZERO;
const END: Duration = Duration::from_secs(10);
const PHASES: [Phase; 2] = [Phase::Configuration, Phase::Play];

fn release(n: u8) -> ReleaseId {
    format!("rel_{n:026}").parse().unwrap()
}

fn id(n: u8) -> Uuid {
    Uuid::from_u128(n.into())
}

fn pack(n: u8, order: u32, required: bool) -> DeliveryPack {
    let digest = BlobId::digest(&[n]);
    DeliveryPack {
        uuid: id(n),
        name: format!("layer-{order}"),
        order,
        required,
        dependencies: Vec::new(),
        url: format!("https://example.invalid/packs/{digest}.zip"),
        sha1: hex::encode(Sha1::digest([n])),
        digest,
        size: 1,
    }
}

#[test]
fn a_fully_applied_stack_includes_optional_layers_even_after_activation() {
    let target = release(1);
    for phase in PHASES {
        let mut session = PackSession::new(SESSION);
        assert!(!session.fully_applied());
        let stack = [pack(1, 0, true), pack(2, 1, false)];
        session.register(target, &stack, phase, NOW, END).unwrap();
        assert!(!session.fully_applied());
        assert_eq!(
            session.respond(SESSION, target, id(1), Loaded, NOW),
            [Activate(target)]
        );
        assert_eq!(session.gate(), Gate::Ready);
        for progress in [Accepted, Downloaded] {
            assert!(
                session
                    .respond(SESSION, target, id(2), progress, NOW)
                    .is_empty()
            );
            assert!(!session.fully_applied());
        }
        assert_eq!(
            session.respond(SESSION, target, id(2), Loaded, NOW),
            [Refresh(id(2))]
        );
        assert!(session.fully_applied());
        assert!(session.expire(END).is_empty());
        assert!(session.fully_applied());
    }
}

#[test]
fn item_models_require_the_applied_base_of_the_active_release() {
    for required in [true, false] {
        let target = release(1);
        let mut session = PackSession::new(SESSION);
        let stack = [pack(1, 0, required), pack(2, 1, false)];
        session
            .register(target, &stack, Phase::Play, NOW, END)
            .unwrap();
        assert_eq!(session.active().is_some(), !required);
        for response in [Accepted, Downloaded] {
            assert!(
                session
                    .respond(SESSION, target, id(1), response, NOW)
                    .is_empty()
            );
            assert!(!session.item_models_usable(target));
        }
        assert_eq!(
            session.respond(SESSION, target, id(1), Loaded, NOW),
            [if required {
                Activate(target)
            } else {
                Refresh(id(1))
            }]
        );
        assert!(session.item_models_usable(target));
        assert!(!session.item_models_usable(release(2)));
        let replacement = [pack(3, 0, required)];
        session
            .register(release(2), &replacement, Phase::Play, NOW, END)
            .unwrap();
        assert!(
            !session
                .respond(SESSION, release(2), id(3), Declined, NOW)
                .is_empty()
        );
        assert!(!session.item_models_usable(target));
        assert!(!session.item_models_usable(release(2)));
        assert_eq!(session.active().is_some(), !required);
    }
}

#[test]
fn both_phases_register_before_push_and_ignore_stale_or_reordered_progress() {
    let target = release(1);
    for phase in PHASES {
        let mut session = PackSession::new(SESSION);
        assert_eq!(session.gate(), Gate::Idle);
        assert!(
            session
                .respond(SESSION, target, id(1), Loaded, NOW)
                .is_empty()
        );
        let stack = [pack(1, 0, true), pack(2, 1, true)];
        assert_eq!(
            session.register(target, &stack, phase, NOW, END).unwrap(),
            [Push(id(1)), Push(id(2))]
        );
        assert_eq!(
            session.offer(),
            Some(Offer {
                session: SESSION,
                release: target,
                phase,
                deadline: END
            })
        );
        assert!(session.packs().iter().all(|state| state.pending()));
        assert!(
            session
                .respond(SESSION, target, id(2), Loaded, NOW)
                .is_empty()
        );
        for (connection, release, uuid) in [
            (id(101), target, id(1)),
            (SESSION, release(2), id(1)),
            (SESSION, target, id(3)),
        ] {
            assert!(
                session
                    .respond(connection, release, uuid, Loaded, NOW)
                    .is_empty()
            );
        }
        for report in [Accepted, Downloaded, Accepted, Downloaded, Timeout] {
            assert!(
                session
                    .respond(SESSION, target, id(1), report, NOW)
                    .is_empty()
            );
            assert_eq!(session.gate(), Gate::Waiting);
            assert!(session.packs().iter().all(|state| !state.usable));
        }
        assert_eq!(session.packs()[0].response, Some(Downloaded));
        assert_eq!(
            session.respond(SESSION, target, id(1), Loaded, NOW),
            [Activate(target)]
        );
        assert_eq!(session.active(), Some(target));
        assert!(
            session
                .packs()
                .iter()
                .all(|state| state.usable && !state.pending())
        );
        for report in [Loaded, Downloaded, Declined, FailedReload] {
            assert!(
                session
                    .respond(SESSION, target, id(1), report, NOW)
                    .is_empty()
            );
        }
        assert!(
            session
                .register(target, &stack, phase, NOW, END)
                .unwrap()
                .is_empty()
        );
        assert!(session.expire(END).is_empty());
        assert_eq!(session.active(), Some(target));
    }
}

#[test]
fn all_short_replays_activate_exactly_once_if_both_required_uuids_loaded() {
    let target = release(1);
    let stack = [pack(1, 0, true), pack(2, 1, true)];
    let events = [
        (SESSION, target, id(1), Loaded),
        (SESSION, target, id(2), Loaded),
        (SESSION, target, id(1), Accepted),
        (SESSION, target, id(1), Downloaded),
        (SESSION, target, id(2), Downloaded),
        (SESSION, target, id(2), Accepted),
        (SESSION, target, id(3), Loaded),
        (SESSION, release(2), id(1), Loaded),
        (id(101), target, id(2), Loaded),
    ];
    // Enumerate all 9^4 traces with replacement, checking every prefix.
    for mut trace in 0..events.len().pow(4) {
        let mut session = PackSession::new(SESSION);
        session
            .register(target, &stack, Phase::Play, NOW, END)
            .unwrap();
        let mut confirmed = [false; 2];
        let mut activations = 0;
        for _ in 0..4 {
            let event = trace % events.len();
            trace /= events.len();
            if let Some(flag) = confirmed.get_mut(event) {
                *flag = true;
            }
            let (connection, release, uuid, response) = events[event];
            for action in session.respond(connection, release, uuid, response, NOW) {
                assert_eq!(action, Activate(target));
                activations += 1;
            }
            let ready = confirmed == [true, true];
            assert_eq!(activations, usize::from(ready));
            assert_eq!(session.active(), ready.then_some(target));
        }
    }
}

#[test]
fn every_failure_is_terminal_for_required_and_optional_layers_in_both_phases() {
    let target = release(1);
    for phase in PHASES {
        for required in [true, false] {
            for failure in [
                Declined,
                InvalidUrl,
                FailedDownload,
                FailedReload,
                Discarded,
                Unknown(-1),
                Timeout,
            ] {
                let mut session = PackSession::new(SESSION);
                let stack = [pack(1, 0, required), pack(2, 1, false)];
                let actions = session.register(target, &stack, phase, NOW, END).unwrap();
                if required {
                    assert_eq!(actions, [Push(id(1)), Push(id(2))]);
                } else {
                    assert_eq!(actions, [Push(id(1)), Push(id(2)), Activate(target)]);
                }
                assert!(session.packs().iter().all(|state| !state.usable));
                let actions = if failure == Timeout {
                    session.expire(END)
                } else {
                    session.respond(SESSION, target, id(1), failure, NOW)
                };
                assert_eq!(session.packs()[0].response, Some(failure));
                assert!(!session.packs()[0].pending());
                assert!(
                    session
                        .respond(SESSION, target, id(1), Loaded, NOW)
                        .is_empty()
                );
                if required {
                    assert_eq!(actions, [Hold, Pop(id(2)), Pop(id(1))]);
                    assert_eq!(session.gate(), Gate::Held { uuid: id(1) });
                    assert_eq!(session.active(), None);
                    assert!(
                        session
                            .packs()
                            .iter()
                            .all(|state| !state.pending() && state.removed)
                    );
                    assert!(
                        session
                            .respond(SESSION, target, id(2), Loaded, NOW)
                            .is_empty()
                    );
                } else {
                    assert_eq!(session.active(), Some(target));
                    if failure == Timeout {
                        assert_eq!(
                            actions,
                            [Pop(id(2)), Fallback(id(2)), Pop(id(1)), Fallback(id(1))]
                        );
                    } else {
                        assert_eq!(actions, [Pop(id(1)), Fallback(id(1))]);
                        assert_eq!(
                            session.respond(SESSION, target, id(2), Loaded, NOW),
                            [Refresh(id(2))]
                        );
                    }
                }
                assert!(!session.packs()[0].usable);
                assert!(session.expire(END).is_empty());
                assert!(!session.fully_applied());
            }
        }
    }
}

#[test]
fn early_optional_failure_cannot_refresh_content_before_the_required_gate() {
    let target = release(1);
    let mut session = PackSession::new(SESSION);
    let stack = [pack(1, 0, true), pack(2, 1, false)];
    session
        .register(target, &stack, Phase::Configuration, NOW, END)
        .unwrap();
    assert_eq!(
        session.respond(SESSION, target, id(2), Declined, NOW),
        [Pop(id(2))]
    );
    assert_eq!(session.gate(), Gate::Waiting);
    assert_eq!(
        session.respond(SESSION, target, id(1), Loaded, NOW),
        [Activate(target)]
    );
    assert!(session.packs()[0].usable);
    assert!(!session.packs()[1].usable);
}

#[test]
fn duplicate_registration_and_late_success_cannot_extend_a_deadline() {
    let mut session = PackSession::new(SESSION);
    let target = release(1);
    let stack = [pack(1, 0, true)];
    session
        .register(target, &stack, Phase::Configuration, NOW, END)
        .unwrap();
    assert!(session.expire(END - Duration::from_nanos(1)).is_empty());
    assert!(
        session
            .register(target, &stack, Phase::Play, NOW, END * 2)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        session.respond(SESSION, target, id(1), Loaded, END),
        [Hold, Pop(id(1))]
    );
    assert_eq!(session.packs()[0].response, Some(Timeout));
    assert!(session.expire(END * 2).is_empty());
    assert_eq!(
        session.register(target, &stack, Phase::Play, END, END * 2),
        Err(OfferError::InvalidUuid)
    );
    let retry = [DeliveryPack {
        uuid: id(2),
        ..stack[0].clone()
    }];
    assert_eq!(
        session
            .register(target, &retry, Phase::Play, END, END * 2)
            .unwrap(),
        [Push(id(2))]
    );
    assert!(
        session
            .respond(SESSION, target, id(1), Loaded, END)
            .is_empty()
    );
    assert_eq!(
        session.respond(SESSION, target, id(2), Loaded, END),
        [Activate(target)]
    );
}

#[test]
fn optional_layers_wait_for_their_dependencies_and_cascade_failure() {
    let target = release(1);
    let mut stack = [
        pack(1, 0, true),
        pack(2, 1, false),
        pack(3, 2, false),
        pack(4, 3, false),
    ];
    for index in 1..stack.len() {
        stack[index].dependencies = vec![stack[index - 1].name.clone()];
    }
    for result in [Loaded, Discarded] {
        let mut session = PackSession::new(SESSION);
        session
            .register(target, &stack, Phase::Play, NOW, END)
            .unwrap();
        assert!(
            session
                .respond(SESSION, target, id(4), Loaded, NOW)
                .is_empty()
        );
        assert!(
            session
                .respond(SESSION, target, id(3), Loaded, NOW)
                .is_empty()
        );
        assert_eq!(
            session.respond(SESSION, target, id(1), Loaded, NOW),
            [Activate(target)]
        );
        assert!(session.packs()[1..].iter().all(|state| !state.usable));
        let actions = session.respond(SESSION, target, id(2), result, NOW);
        if result == Loaded {
            assert_eq!(actions, [Refresh(id(2)), Refresh(id(3)), Refresh(id(4))]);
            assert!(session.packs().iter().all(|state| state.usable));
        } else {
            assert_eq!(
                actions,
                [
                    Pop(id(4)),
                    Fallback(id(4)),
                    Pop(id(3)),
                    Fallback(id(3)),
                    Pop(id(2)),
                    Fallback(id(2))
                ]
            );
            assert!(
                session.packs()[1..]
                    .iter()
                    .all(|state| state.removed && !state.usable)
            );
        }
        assert_eq!(session.active(), Some(target));
    }
}

#[test]
fn replacement_reuses_only_an_applied_prefix_and_removes_deleted_layers() {
    let mut session = PackSession::new(SESSION);
    let first = [pack(1, 0, true), pack(2, 1, true), pack(3, 2, false)];
    session
        .register(release(1), &first, Phase::Configuration, NOW, END)
        .unwrap();
    let actions: Vec<_> = first
        .iter()
        .flat_map(|layer| session.respond(SESSION, release(1), layer.uuid, Loaded, NOW))
        .collect();
    assert_eq!(actions, [Activate(release(1)), Refresh(id(3))]);
    let replacement = [
        DeliveryPack {
            uuid: id(4),
            ..first[0].clone()
        },
        pack(5, 1, true),
    ];
    assert_eq!(
        session
            .register(release(2), &replacement, Phase::Play, NOW, END)
            .unwrap(),
        [Hold, Pop(id(3)), Pop(id(2)), Push(id(5))]
    );
    assert_eq!(session.packs()[0].pack.uuid, id(1));
    assert!(session.packs().iter().all(|state| !state.usable));
    assert!(
        session
            .respond(SESSION, release(2), id(2), Loaded, NOW)
            .is_empty()
    );
    assert_eq!(session.active(), None);
    assert_eq!(
        session.respond(SESSION, release(2), id(5), Loaded, NOW),
        [Activate(release(2))]
    );
    assert_eq!(
        session
            .register(release(3), &replacement, Phase::Play, NOW, END)
            .unwrap(),
        [Activate(release(3))]
    );
    assert_eq!(
        session
            .register(release(4), &[], Phase::Play, NOW, END)
            .unwrap(),
        [Hold, Pop(id(5)), Pop(id(1)), Activate(release(4))]
    );
}

#[test]
fn an_optional_replacement_during_play_keeps_the_old_layers_until_it_is_applied() {
    let start = |old_required, new_required, phase| {
        let mut session = PackSession::new(SESSION);
        let first = [pack(1, 0, old_required)];
        session
            .register(release(1), &first, Phase::Configuration, NOW, END)
            .unwrap();
        assert_eq!(
            session.respond(SESSION, release(1), id(1), Loaded, NOW),
            [if old_required {
                Activate(release(1))
            } else {
                Refresh(id(1))
            }]
        );
        let next = [pack(2, 0, new_required)];
        let actions = session
            .register(release(2), &next, phase, NOW, END)
            .unwrap();
        (session, actions)
    };
    let offered = [Hold, Push(id(2)), Activate(release(2))];
    for old_required in [true, false] {
        for refusal in [Declined, FailedDownload, Timeout] {
            let (mut session, actions) = start(old_required, false, Phase::Play);
            assert_eq!(actions, offered);
            let actions = if refusal == Timeout {
                session.expire(END)
            } else {
                session.respond(SESSION, release(2), id(2), refusal, NOW)
            };
            // Only the refused layer leaves the client.
            assert_eq!(actions, [Pop(id(2)), Fallback(id(2))]);
            assert!(!session.base_usable(release(2)));
            // Whatever comes next clears the old layer.
            assert_eq!(
                session
                    .register(release(3), &[pack(3, 0, true)], Phase::Play, NOW, END)
                    .unwrap(),
                [Hold, Pop(id(1)), Push(id(3))]
            );
        }
        let (mut session, _) = start(old_required, false, Phase::Play);
        assert_eq!(
            session.respond(SESSION, release(2), id(2), Loaded, NOW),
            [Refresh(id(2)), Pop(id(1))]
        );
        assert!(session.base_usable(release(2)));
    }
    // A required replacement, and any before play, still pops first.
    let (_, actions) = start(false, true, Phase::Play);
    assert_eq!(actions, [Hold, Pop(id(1)), Push(id(2))]);
    let (_, actions) = start(false, false, Phase::Configuration);
    assert_eq!(
        actions,
        [Hold, Pop(id(1)), Push(id(2)), Activate(release(2))]
    );
}

#[test]
fn retry_after_a_failed_suffix_must_replace_the_withdrawn_prefix_too() {
    let mut session = PackSession::new(SESSION);
    let base = pack(1, 0, true);
    session
        .register(
            release(1),
            std::slice::from_ref(&base),
            Phase::Play,
            NOW,
            END,
        )
        .unwrap();
    assert_eq!(
        session.respond(SESSION, release(1), base.uuid, Loaded, NOW),
        [Activate(release(1))]
    );
    let mut next = [
        DeliveryPack {
            uuid: id(2),
            ..base
        },
        pack(3, 1, true),
    ];
    next[1].dependencies = vec![next[0].name.clone()];
    let target = release(2);
    assert_eq!(
        session
            .register(target, &next, Phase::Play, NOW, END)
            .unwrap(),
        [Hold, Push(id(3))]
    );
    assert_eq!(
        session.respond(SESSION, target, id(3), Discarded, NOW),
        [Hold, Pop(id(3)), Pop(id(1))]
    );
    next[1].uuid = id(4);
    assert_eq!(
        session
            .register(target, &next, Phase::Play, NOW, END)
            .unwrap(),
        [Push(id(2)), Push(id(4))]
    );
    assert!(
        session
            .register(target, &next, Phase::Play, NOW, END)
            .unwrap()
            .is_empty()
    );
    for uuid in [id(1), id(3), id(4)] {
        assert!(
            session
                .respond(SESSION, target, uuid, Loaded, NOW)
                .is_empty()
        );
    }
    assert_eq!(
        session.respond(SESSION, target, id(2), Loaded, NOW),
        [Activate(target)]
    );
}

#[test]
fn failed_or_interrupted_replacement_never_advances_another_viewer_or_a_rollback() {
    let mut viewers = [PackSession::new(SESSION), PackSession::new(id(101))];
    let first = [pack(1, 0, true)];
    for (viewer, connection) in viewers.iter_mut().zip([SESSION, id(101)]) {
        viewer
            .register(release(1), &first, Phase::Configuration, NOW, END)
            .unwrap();
        assert_eq!(
            viewer.respond(connection, release(1), id(1), Loaded, NOW),
            [Activate(release(1))]
        );
        assert_eq!(
            viewer
                .register(release(2), &[pack(2, 0, true)], Phase::Play, NOW, END)
                .unwrap(),
            [Hold, Pop(id(1)), Push(id(2))]
        );
    }
    let [a, b] = &mut viewers;
    assert_eq!(
        a.respond(SESSION, release(2), id(2), FailedReload, NOW),
        [Hold, Pop(id(2))]
    );
    assert_eq!(a.gate(), Gate::Held { uuid: id(2) });
    assert_eq!(b.gate(), Gate::Waiting);
    assert_eq!(
        a.register(release(1), &first, Phase::Play, NOW, END),
        Err(OfferError::InvalidUuid)
    );
    let rollback = [DeliveryPack {
        uuid: id(3),
        ..first[0].clone()
    }];
    assert_eq!(
        a.register(release(1), &rollback, Phase::Play, NOW, END)
            .unwrap(),
        [Push(id(3))]
    );
    assert_eq!(
        b.register(release(1), &rollback, Phase::Play, NOW, END)
            .unwrap(),
        [Pop(id(2)), Push(id(3))]
    );
    assert!(
        a.respond(SESSION, release(1), id(1), Loaded, NOW)
            .is_empty()
    );
    assert!(
        b.respond(id(101), release(1), id(2), Loaded, NOW)
            .is_empty()
    );
    assert_eq!(
        a.respond(SESSION, release(1), id(3), Loaded, NOW),
        [Activate(release(1))]
    );
    assert_eq!(b.active(), None);
    assert_eq!(
        b.respond(id(101), release(1), id(3), Loaded, NOW),
        [Activate(release(1))]
    );
}

#[test]
fn invalid_stacks_cannot_displace_a_ready_release() {
    let mut session = PackSession::new(SESSION);
    let target = release(1);
    session
        .register(target, &[pack(1, 0, true)], Phase::Play, NOW, END)
        .unwrap();
    assert_eq!(
        session.respond(SESSION, target, id(1), Loaded, NOW),
        [Activate(target)]
    );
    let layer = pack(2, 0, false);
    let duplicate = pack(2, 1, true);
    let mut missing = pack(3, 1, false);
    missing.dependencies.push("missing".to_owned());
    let mut invalid_required = pack(3, 1, true);
    invalid_required.dependencies.push(layer.name.clone());
    for (stack, expected) in [
        (vec![layer.clone(), duplicate], OfferError::InvalidUuid),
        (vec![layer.clone(), missing], OfferError::InvalidStack),
        (
            vec![layer.clone(), invalid_required],
            OfferError::InvalidStack,
        ),
        (vec![pack(4, 1, true)], OfferError::InvalidStack),
    ] {
        assert_eq!(
            session.register(release(2), &stack, Phase::Play, NOW, END),
            Err(expected)
        );
    }
    assert_eq!(
        session.register(target, &[layer], Phase::Play, NOW, END),
        Err(OfferError::ConflictingRelease)
    );
    assert_eq!(
        session.register(release(2), &[], Phase::Play, END, END),
        Err(OfferError::Expired)
    );
    assert_eq!(session.active(), Some(target));
    assert!(session.packs()[0].usable);
}

#[test]
fn a_repeated_layer_gets_the_same_ids_on_every_connection() {
    let mut round = Vec::new();
    for _ in 0..2 {
        let mut session = PackSession::new(Uuid::new_v4());
        let mut ids = Vec::new();
        for target in [1, 2, 3] {
            let mut packs = [pack(1, 0, true)];
            session.renew(&mut packs);
            session
                .register(release(target), &packs, Phase::Play, NOW, END)
                .unwrap();
            ids.push(packs[0].uuid);
            // A different layer in between withdraws the first one.
            let mut other = [pack(2, 0, true)];
            session.renew(&mut other);
            session
                .register(release(target + 3), &other, Phase::Play, NOW, END)
                .unwrap();
        }
        assert_eq!(ids[0], id(1));
        assert!(ids[1] != ids[0] && ids[2] != ids[1] && ids[2] != ids[0]);
        round.push(ids);
    }
    assert_eq!(round[0], round[1]);
}

#[test]
fn an_unchanged_applied_layer_is_not_pushed_again() {
    let mut session = PackSession::new(SESSION);
    let mut packs = [pack(1, 0, true)];
    session
        .register(release(1), &packs, Phase::Play, NOW, END)
        .unwrap();
    let actions = session.respond(SESSION, release(1), id(1), Loaded, NOW);
    assert_eq!(actions, [Activate(release(1))]);
    session.renew(&mut packs);
    let actions = session
        .register(release(2), &packs, Phase::Play, NOW, END)
        .unwrap();
    assert_eq!(actions, [Activate(release(2))]);
    assert_eq!(session.packs()[0].pack.uuid, id(1));
}
