use super::*;
use crate::{Storage, Store};

fn fixture() -> (tempfile::TempDir, Store, NetworkId, Timestamp) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    (
        dir,
        store,
        "net_01J00000000000000000000000".parse().unwrap(),
        "2026-04-04T15:00:00Z".parse().unwrap(),
    )
}

fn before(now: Timestamp, seconds: u64) -> Timestamp {
    now.checked_sub(Duration::from_secs(seconds)).unwrap()
}

#[test]
fn late_transfer_recomputes_peaks_without_identifying_players() {
    let (dir, store, network, now) = fixture();
    let lobby = Some(GroupId::generate());
    let arena = Some(GroupId::generate());
    let player = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    let other = "00000000-0000-4000-8000-000000000002".parse().unwrap();
    let facts = [
        (
            1,
            120,
            Fact::Leave {
                player,
                started_at: before(now, 3610),
                group: lobby,
            },
        ),
        (
            2,
            120,
            Fact::Enter {
                player,
                group: arena,
            },
        ),
        (
            3,
            10,
            Fact::Leave {
                player: other,
                started_at: before(now, 135),
                group: arena,
            },
        ),
        (
            3,
            135,
            Fact::Enter {
                player: other,
                group: arena,
            },
        ),
        (
            1,
            3610,
            Fact::Enter {
                player,
                group: lobby,
            },
        ),
    ];
    store
        .write(|tx| {
            for (epoch, ago, event) in facts.into_iter().chain(facts) {
                record(tx, network, epoch, before(now, ago), event)?;
            }
            Ok(())
        })
        .unwrap();
    drop(store);
    Store::open(dir.path())
        .unwrap()
        .read(|tx| {
            let read = |group| activity(tx, network, group, Range::Hours24, now);
            let all = read(None)?;
            assert_eq!((all.online, all.peak), (1, 2));
            assert_eq!(
                all.players
                    .iter()
                    .rev()
                    .take(3)
                    .map(|p| p.peak)
                    .collect::<Vec<_>>(),
                [1, 2, 1]
            );
            assert_eq!(all.unique[0].estimated, 2);
            assert_eq!((read(lobby)?.online, read(lobby)?.peak), (0, 1));
            assert_eq!((read(arena)?.online, read(arena)?.peak), (1, 2));
            let daily = activity(tx, network, None, Range::Days90, now)?;
            assert_eq!(daily.peak, 2);
            assert_eq!(daily.players.len(), 90);
            for id in [player, other] {
                assert!(!serde_json::to_string(&daily)?.contains(&id.to_string()));
                tx.visit(BUCKETS, |_, row| {
                    assert!(!serde_json::to_string(&row.value)?.contains(&id.to_string()));
                    Ok(())
                })?;
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn range_merges_histograms_before_taking_ranks_and_excludes_abandonment() {
    let (_dir, store, network, now) = fixture();
    store
        .write(|tx| {
            for i in (0..10).rev() {
                let at = before(now, 3600 * i);
                for _ in 0..2 {
                    record(
                        tx,
                        network,
                        i,
                        at,
                        Fact::Queue {
                            group: None,
                            seconds: i + 1,
                            abandoned: false,
                        },
                    )?;
                    record(tx, network, i, at, Fact::FirstReply(i + 1))?;
                    record(tx, network, i, at, Fact::Resolution(i + 10))?;
                }
            }
            record(
                tx,
                network,
                10,
                now,
                Fact::Queue {
                    group: None,
                    seconds: 900,
                    abandoned: true,
                },
            )?;
            record(tx, network, 11, before(now, 86_400), Fact::FirstReply(900))?;
            let view = activity(tx, network, None, Range::Hours24, now)?;
            let waits = Timing {
                samples: 10,
                median_seconds: Some(5),
                p90_seconds: Some(10),
            };
            assert_eq!(view.queue, waits);
            assert_eq!(view.abandoned, 1);
            assert_eq!(view.first_reply, waits);
            assert_eq!(
                view.resolution,
                Timing {
                    samples: 10,
                    median_seconds: Some(15),
                    p90_seconds: Some(20)
                }
            );
            assert_eq!(
                activity(tx, network, None, Range::Days7, now)?
                    .first_reply
                    .samples,
                11
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn concurrent_replay_and_aborted_writes_leave_one_observation() {
    let (_dir, store, network, now) = fixture();
    let aborted: Result<()> = store.write(|tx| {
        record(tx, network, 1, now, Fact::RepeatReport)?;
        Err(Error::Exhausted)
    });
    assert!(aborted.is_err());
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                store
                    .write(|tx| record(tx, network, 1, now, Fact::RepeatReport))
                    .unwrap()
            });
        }
    });
    store
        .read(|tx| {
            assert_eq!(
                oversight(tx, network, Range::Hours24, now)?.repeat_reports,
                1
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn expiry_fences_late_replay_but_keeps_live_state_and_open_cases() {
    let (_dir, store, network, now) = fixture();
    let old = before(now, 86_400 * 4);
    let id = CaseId::generate();
    let new = CaseId::generate();
    let player = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    store
        .write(|tx| {
            record(
                tx,
                network,
                1,
                old,
                Fact::Enter {
                    player,
                    group: None,
                },
            )?;
            record(tx, network, 2, old, Fact::Reversal)?;
            let closed = CaseId::generate();
            case(tx, network, closed, 2, old, false, old)?;
            case(tx, network, new, 1, now, true, now)?;
            case(tx, network, id, 3, old, true, now)?;
            case(tx, network, id, 2, old, false, old)?;
            assert_eq!(open_cases(tx, network)?, [id, new]);
            let eligible = expired(tx, now, 2)?;
            assert!(eligible > 0);
            assert_eq!(retain(tx, now, 2)?, eligible);
            assert_eq!(retain(tx, now, 90)?, 0);
            case(tx, network, closed, 1, old, true, old)?;
            record(tx, network, 2, old, Fact::Reversal)?;
            record(
                tx,
                network,
                1,
                now,
                Fact::Enter {
                    player,
                    group: None,
                },
            )?;
            let current = activity(tx, network, None, Range::Days30, now)?;
            assert_eq!(current.online, 1);
            assert_eq!(current.players.len(), 2);
            assert_eq!(current.unresolved, 2);
            assert_eq!(current.oldest_seconds, Some(4 * 86_400));
            assert_eq!(oversight(tx, network, Range::Days30, now)?.reversals, 0);
            case(tx, network, id, 4, old, false, now)?;
            assert_eq!(open_cases(tx, network)?, [new]);
            Ok(())
        })
        .unwrap();
}

#[test]
fn midnight_departure_counts_only_on_the_day_that_ended() {
    let (_dir, store, network, now) = fixture();
    let midnight = before(now, 15 * 3600);
    let player = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    store
        .write(|tx| {
            record(
                tx,
                network,
                1,
                before(midnight, 1),
                Fact::Enter {
                    player,
                    group: None,
                },
            )?;
            record(
                tx,
                network,
                1,
                midnight,
                Fact::Leave {
                    player,
                    started_at: before(midnight, 1),
                    group: None,
                },
            )?;
            let view = activity(tx, network, None, Range::Days7, now)?;
            assert_eq!(view.players[5].peak, 1);
            assert_eq!(view.players[6].peak, 0);
            assert_eq!(view.unique[5].estimated, 1);
            assert_eq!(view.unique[6].estimated, 0);
            Ok(())
        })
        .unwrap();
}

#[test]
fn late_closures_end_live_state_without_restoring_expired_buckets() {
    let (_dir, store, network, now) = fixture();
    let old = before(now, 5 * 86_400);
    let late = before(now, 4 * 86_400);
    let group = Some(GroupId::generate());
    let id = CaseId::generate();
    store
        .write(|tx| {
            case(tx, network, id, 1, old, true, old)?;
            for epoch in [1, 2] {
                let player = format!("00000000-0000-4000-8000-00000000000{epoch}")
                    .parse()
                    .unwrap();
                record(tx, network, epoch, old, Fact::Enter { player, group })?;
            }
            retain(tx, now, 2)?;
            for _ in 0..2 {
                // The assignment is already gone when these departures arrive.
                let leave = |player| Fact::Leave {
                    player,
                    started_at: old,
                    group: None,
                };
                record(
                    tx,
                    network,
                    1,
                    late,
                    leave("00000000-0000-4000-8000-000000000001".parse().unwrap()),
                )?;
                record(
                    tx,
                    network,
                    2,
                    now,
                    leave("00000000-0000-4000-8000-000000000002".parse().unwrap()),
                )?;
                case(tx, network, id, 2, old, false, late)?;
                case(tx, network, id, 1, old, true, old)?;
            }
            assert!(open_cases(tx, network)?.is_empty());
            for selection in [None, group] {
                let view = activity(tx, network, selection, Range::Days7, now)?;
                assert_eq!(view.unresolved, 0);
                assert_eq!((view.online, view.peak), (0, 1));
                assert_eq!(view.players.len(), 2);
            }
            tx.visit(BUCKETS, |key, _| {
                assert!(key.2 > late.into_jiff().as_second());
                Ok(())
            })?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn each_utc_day_counts_overnight_players_even_without_a_new_arrival() {
    let (_dir, store, network, now) = fixture();
    let player = "00000000-0000-4000-8000-000000000001".parse().unwrap();
    let started_at = before(now, 3 * 86_400);
    let arrive = Fact::Enter {
        player,
        group: None,
    };
    store
        .write(|tx| {
            record(tx, network, 1, started_at, arrive)?;
            let week = activity(tx, network, None, Range::Days7, now)?;
            assert_eq!(
                week.unique
                    .iter()
                    .map(|day| day.estimated)
                    .collect::<Vec<_>>(),
                [0, 0, 0, 1, 1, 1, 1]
            );
            retain(tx, now, 2)?;
            for _ in 0..2 {
                record(tx, network, 2, before(now, 59), arrive)?;
                record(
                    tx,
                    network,
                    1,
                    before(now, 60),
                    Fact::Leave {
                        player,
                        started_at,
                        group: None,
                    },
                )?;
            }
            let week = activity(tx, network, None, Range::Days7, now)?;
            assert_eq!(week.unique.len(), 2);
            assert!(week.unique.iter().all(|day| day.estimated == 1));
            let hours = activity(tx, network, None, Range::Hours24, now)?;
            assert_eq!(hours.unique[0].estimated, 1);
            assert_eq!((hours.online, hours.peak), (1, 1));
            Ok(())
        })
        .unwrap();
}

#[test]
fn insights_start_is_stable_and_ignores_preexisting_sessions() {
    let (dir, store, network, now) = fixture();
    let old = before(now, 60);
    store
        .write(|tx| {
            start(tx, network, now)?;
            record(tx, network, 1, old, Fact::Reversal)?;
            Ok(())
        })
        .unwrap();
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    store
        .write(|tx| {
            let later = now.checked_add(Duration::from_secs(60)).unwrap();
            start(tx, network, later)?;
            assert_eq!(counted_since(tx, network)?, Some(now));
            let player = "00000000-0000-4000-8000-000000000001".parse().unwrap();
            record(
                tx,
                network,
                2,
                later,
                Fact::Leave {
                    group: None,
                    player,
                    started_at: old,
                },
            )?;
            record(
                tx,
                network,
                3,
                later,
                Fact::Enter {
                    group: None,
                    player,
                },
            )?;
            assert_eq!(
                activity(tx, network, None, Range::Hours24, later)?.online,
                1
            );
            assert_eq!(oversight(tx, network, Range::Days7, later)?.reversals, 0);
            Ok(())
        })
        .unwrap();
}

#[test]
fn insights_cleanup_commits_one_bounded_part_and_resumes_after_restart() {
    let (dir, store, network, now) = fixture();
    let old = before(now, 10 * 86_400);
    let count = 2 * retention::BATCH + 17;
    store
        .write(|tx| {
            for id in 0..count {
                record(tx, network, id, old, Fact::Reversal)?;
            }
            assert_eq!(expired(tx, now, 7)?, count + 2);
            Ok(())
        })
        .unwrap();
    let first = store.write(|tx| retain(tx, now, 7)).unwrap();
    assert_eq!(first, retention::BATCH);
    drop(store);
    let store = Store::open(dir.path()).unwrap();
    assert!(store.read(cleanup_pending).unwrap());
    // Another writer can commit in the middle. Retries of expired events
    // must not repopulate the buckets that have just been removed.
    store
        .write(|tx| {
            record(tx, network, 0, old, Fact::Reversal)?;
            record(tx, network, count, now, Fact::Reversal)?;
            assert_eq!(oversight(tx, network, Range::Days90, now)?.reversals, 1);
            Ok(())
        })
        .unwrap();
    let mut remaining = count + 2 - first;
    while store.read(cleanup_pending).unwrap() {
        let removed = store.write(cleanup_batch).unwrap();
        assert!((1..=retention::BATCH).contains(&removed));
        remaining -= removed;
    }
    assert_eq!(remaining, 0);
    store
        .read(|tx| {
            assert_eq!(expired(tx, now, 7)?, 0);
            assert_eq!(tx.scan(SEEN)?.len(), 1);
            assert_eq!(tx.scan(BUCKETS)?.len(), 2);
            Ok(())
        })
        .unwrap();
}

#[test]
fn insights_report_collection_and_retention_limits_on_both_dashboards() {
    let (_dir, store, network, now) = fixture();
    let began = before(now, 10 * 86_400 + 47);
    store
        .write(|tx| {
            start(tx, network, began)?;
            record(tx, network, 1, began, Fact::Reversal)?;
            record(tx, network, 2, now, Fact::Reversal)?;
            Ok(())
        })
        .unwrap();
    let check = |from: Timestamp, length, reversals| {
        store
            .read(|tx| {
                let view = activity(tx, network, None, Range::Days90, now)?;
                let report = oversight_report(tx, network, Range::Days90, now)?;
                assert_eq!(view.coverage, report.coverage);
                assert_eq!(view.coverage.counted_since, began);
                assert_eq!(view.coverage.from, from);
                assert!(view.coverage.requested_from < began);
                assert_eq!(view.players.len(), length);
                assert_eq!(report.counts.reversals, reversals);
                Ok(())
            })
            .unwrap();
    };
    check(began, 11, 2);
    store.write(|tx| restrict_history(tx, now, 7)).unwrap();
    check("2026-03-29T00:00:00Z".parse().unwrap(), 7, 1);
}
