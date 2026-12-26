//! One measured window as a JSON record.
//!
//! [`build`] only computes, so tests can give it made-up snapshots.

use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime},
};

use atoll_wire::stats::WireStats;
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::{
    baseline,
    bots::{Counts, Expected, Kinds},
    procs::Usage,
};

/// Everything read at one instant of a run.
pub(crate) struct Snapshot {
    pub(crate) at: Instant,
    pub(crate) wall: SystemTime,
    /// The hardware clock without the kernel's rate correction, where there is one.
    pub(crate) raw: Option<Duration>,
    pub(crate) usage: Vec<Usage>,
    pub(crate) metrics: Vec<BTreeMap<String, f64>>,
    pub(crate) wire: WireStats,
    /// The driver itself, which runs all bots.
    pub(crate) driver: Usage,
    pub(crate) actions: Counts,
    /// Packets that did not decode since the session began.
    pub(crate) undecoded: Kinds,
}

/// How far the wall clock moved away from the monotonic clock. A machine whose
/// clocks disagree cannot time anything.
fn clock_step_ms(first: &Snapshot, last: &Snapshot) -> f64 {
    let wall = match last.wall.duration_since(first.wall) {
        Ok(forward) => forward.as_secs_f64(),
        Err(back) => -back.duration().as_secs_f64(),
    };
    (wall - last.at.duration_since(first.at).as_secs_f64()) * 1000.0
}

/// CLOCK_MONOTONIC_RAW. Linux corrects the rate of the wall clock and of the
/// monotonic clock together, so only this one shows a wrong correction.
#[cfg(target_os = "linux")]
pub(crate) fn raw_clock() -> Option<Duration> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::MonotonicRaw);
    let seconds = u64::try_from(now.tv_sec).ok()?;
    Some(Duration::new(seconds, u32::try_from(now.tv_nsec).ok()?))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn raw_clock() -> Option<Duration> {
    None
}

/// How much faster the monotonic clock ran than the raw one, as a share. All
/// ticks and windows follow the monotonic clock.
fn clock_rate_error(first: &Snapshot, last: &Snapshot) -> Option<f64> {
    let raw = last.raw?.checked_sub(first.raw?)?.as_secs_f64();
    let kept = last.at.duration_since(first.at).as_secs_f64();
    (raw > 0.0).then(|| kept / raw - 1.0)
}

fn delta(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>, key: &str) -> f64 {
    b.get(key).copied().unwrap_or(0.0) - a.get(key).copied().unwrap_or(0.0)
}

/// Time between two states of a stats file. A process replaces its file twice a
/// second, so this differs from the time between the snapshots.
fn stats_span(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>) -> Option<f64> {
    let key = "atoll_stats_written_seconds";
    let span = b.get(key)? - a.get(key)?;
    (span > 0.0).then_some(span)
}

/// Quantiles of a cumulative histogram's change between two scrapes. One that
/// falls above the last bound is null, and `above_ms` names that bound: how much
/// longer it took is not known.
pub(crate) fn quantiles(
    a: &BTreeMap<String, f64>,
    b: &BTreeMap<String, f64>,
    name: &str,
) -> Option<Value> {
    let prefix = format!("{name}_bucket{{le=\"");
    let mut buckets: Vec<(f64, f64)> = b
        .iter()
        .filter_map(|(key, value)| {
            let bound = key.strip_prefix(&prefix)?.strip_suffix("\"}")?;
            let bound = if bound == "+Inf" {
                f64::INFINITY
            } else {
                bound.parse().ok()?
            };
            Some((bound, value - a.get(key).copied().unwrap_or(0.0)))
        })
        .collect();
    buckets.sort_by(|x, y| x.0.total_cmp(&y.0));
    let total = buckets.last()?.1;
    if total <= 0.0 {
        return None;
    }
    let at = |q: f64| -> Option<f64> {
        let goal = q * total;
        let mut previous = (0.0, 0.0);
        for &(bound, count) in &buckets {
            if count >= goal {
                if !bound.is_finite() {
                    return None;
                }
                let span = (count - previous.1).max(1.0);
                let part = (goal - previous.1) / span;
                return Some((previous.0 + (bound - previous.0) * part) * 1000.0);
            }
            previous = (bound, count);
        }
        None
    };
    let highest = buckets
        .iter()
        .map(|(bound, _)| *bound)
        .filter(|bound| bound.is_finite())
        .fold(0.0, f64::max);
    let percentiles = [at(0.50), at(0.95), at(0.99)];
    let sum = delta(a, b, &format!("{name}_sum"));
    Some(json!({
        "ticks": total,
        "mean_ms": sum / total * 1000.0,
        "p50_ms": percentiles[0],
        "p95_ms": percentiles[1],
        "p99_ms": percentiles[2],
        "above_ms": percentiles.contains(&None).then_some(highest * 1000.0),
    }))
}

/// Processes without players over the idle window.
pub(crate) struct Idle {
    pub(crate) seconds: f64,
    pub(crate) first: Snapshot,
    pub(crate) last: Snapshot,
}

/// One bot count of a session.
pub(crate) struct Step<'a> {
    pub(crate) scenario: &'a str,
    pub(crate) bots: usize,
    pub(crate) round: usize,
    pub(crate) join_seconds: f64,
}

/// Where the tick rate of a process comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ticks {
    /// A proxy has no ticks.
    None,
    /// Atoll counts its ticks in the stats file.
    Counted,
    /// Paper reports ticks per second on request. `None` without an answer.
    Reported(Option<f64>),
}

/// One measured process.
pub(crate) struct Process {
    pub(crate) name: String,
    pub(crate) ticks: Ticks,
    /// It was told to write its counters to a file.
    pub(crate) counters: bool,
}

/// The bots over a window, and what went wrong since the session began.
pub(crate) struct Players {
    /// Connected bots, summed over the seconds of the window.
    pub(crate) seconds: f64,
    pub(crate) fewest: usize,
    pub(crate) failed_joins: usize,
    pub(crate) disconnects: usize,
    pub(crate) undecoded_positions: u64,
    pub(crate) switches: u64,
    pub(crate) switch_failures: u64,
}

/// Everything known about one window.
pub(crate) struct Observation<'a> {
    pub(crate) run: &'a str,
    pub(crate) machine: Value,
    pub(crate) settings: Value,
    /// Name, then version and whatever else tells two builds apart.
    pub(crate) software: Value,
    pub(crate) step: &'a Step<'a>,
    /// In the order of the snapshots' usage and metrics.
    pub(crate) processes: Vec<Process>,
    pub(crate) first: &'a Snapshot,
    pub(crate) last: &'a Snapshot,
    pub(crate) idle: Option<&'a Idle>,
    /// Threads that ran the bots.
    pub(crate) driver_threads: usize,
    /// Displays that the bots should see together, where figures are the subject.
    pub(crate) displays: Option<usize>,
    pub(crate) players: Players,
    pub(crate) expected: Vec<(&'static str, Expected)>,
    pub(crate) reports: BTreeMap<String, String>,
    pub(crate) profiled: bool,
}

/// The record of a bot count that was never measured, so that the tables and
/// later checks know about it. An error text with a path is left out, because
/// records are published.
pub(crate) fn failure(
    run: &str,
    machine: Value,
    settings: Value,
    step: &Step<'_>,
    why: &str,
) -> Value {
    let reason = if why.contains(['/', '\\']) {
        "see the output of the run"
    } else {
        why
    };
    json!({
        "schema": baseline::SCHEMA,
        "run": run,
        "machine": machine,
        "settings": settings,
        "scenario": step.scenario,
        "bots": step.bots,
        "round": step.round,
        "failed": reason,
    })
}

/// The record of a window. [`baseline`] reads the same field names.
pub(crate) fn build(seen: &Observation<'_>) -> Value {
    let Observation {
        step,
        first,
        last,
        players,
        ..
    } = seen;
    let seconds = last.at.duration_since(first.at).as_secs_f64();
    let player_seconds = players.seconds;
    let mut processes = Vec::new();
    for (i, proc) in seen.processes.iter().enumerate() {
        let (a, b) = (&first.metrics[i], &last.metrics[i]);
        let user = last.usage[i].user - first.usage[i].user;
        let system = last.usage[i].system - first.usage[i].system;
        let mut entry = json!({
            "name": proc.name,
            "cpu_user_s": user,
            "cpu_system_s": system,
            "cpu_ms_per_player_second": (user + system) * 1000.0 / player_seconds.max(1.0),
            "cores": (user + system) / seconds,
            "rss_mib": last.usage[i].rss_kib as f64 / 1024.0,
            "peak_rss_mib": last.usage[i].peak_kib.map(|kib| kib as f64 / 1024.0),
        });
        if let Some(idle) = seen.idle {
            let (from, to) = (idle.first.usage[i], idle.last.usage[i]);
            entry["idle"] = json!({
                "rss_mib": to.rss_kib as f64 / 1024.0,
                "cores": (to.user + to.system - from.user - from.system).max(0.0) / idle.seconds,
            });
        }
        // Counters cover the span between the two files, not the window. Bring
        // them to the window, by which everything else is divided.
        let span = stats_span(a, b);
        let scale = span.map_or(1.0, |span| seconds / span);
        if proc.counters {
            entry["stats_span_s"] = json!(span);
        }
        // A server always has this field. Without an answer it stays null.
        match proc.ticks {
            Ticks::None => {}
            Ticks::Counted => entry["ticks_per_second"] = Value::Null,
            Ticks::Reported(rate) => entry["ticks_per_second"] = json!(rate),
        }
        if let Some(ticks) = quantiles(a, b, "atoll_tick_work_seconds") {
            if proc.ticks == Ticks::Counted {
                entry["ticks_per_second"] =
                    json!(ticks["ticks"].as_f64().zip(span).map(|(n, span)| n / span));
            }
            entry["ticks"] = ticks;
            entry["missed_deadlines"] =
                json!(delta(a, b, "atoll_tick_missed_deadlines_total") * scale);
        }
        if seen.displays.is_some() {
            // Without figures the server never sets its gauges, which then read NaN.
            let gauge = |file: &BTreeMap<String, f64>, key| {
                file.get(key).copied().filter(|value| value.is_finite())
            };
            let displays = |file| gauge(file, "atoll_actor_displays").unwrap_or(0.0);
            let shown = displays(a).min(displays(b));
            let updates = delta(a, b, "atoll_actor_display_updates_total") * scale;
            entry["content"] = json!(quantiles(a, b, "bench_tick_content_seconds"));
            entry["figures"] = json!({
                "count": gauge(b, "atoll_actors"),
                "bones": gauge(b, "atoll_actor_bones"),
                "displays": shown,
                "updates": updates,
                "updates_per_display_second":
                    (shown > 0.0).then(|| updates / shown / seconds),
                "packets": delta(a, b, "atoll_actor_packets_total") * scale,
            });
        }
        if a.contains_key("atoll_proxy_client_packets_out_total") {
            let d = |key: &str| delta(a, b, key) * scale;
            let delivered = d("atoll_proxy_client_packets_out_total")
                + d("atoll_proxy_backend_packets_out_total");
            entry["traffic"] = json!({
                "client_bytes_in": d("atoll_proxy_client_bytes_in_total"),
                "client_bytes_out": d("atoll_proxy_client_bytes_out_total"),
                "backend_bytes_in": d("atoll_proxy_backend_bytes_in_total"),
                "backend_bytes_out": d("atoll_proxy_backend_bytes_out_total"),
                "client_packets_out": d("atoll_proxy_client_packets_out_total"),
                "backend_packets_in": d("atoll_proxy_backend_packets_in_total"),
            });
            entry["work"] = json!({
                "packets_encoded": d("atoll_wire_frames_written_total"),
                "compressions": d("atoll_wire_compressions_total"),
                "bytes_compressed": d("atoll_wire_compress_in_bytes_total"),
                "decompressions": d("atoll_wire_decompressions_total"),
                "bytes_decompressed": d("atoll_wire_decompress_out_bytes_total"),
                "bytes_encrypted": d("atoll_wire_encrypted_bytes_total"),
                "socket_writes": d("atoll_wire_socket_writes_total"),
                "compressions_per_delivered_packet": d("atoll_wire_compressions_total") / delivered.max(1.0),
                "decompressions_per_delivered_packet": d("atoll_wire_decompressions_total") / delivered.max(1.0),
                "socket_writes_per_delivered_packet": d("atoll_wire_socket_writes_total") / delivered.max(1.0),
            });
            entry["switches"] = json!(d("atoll_proxy_switches_total"));
        }
        processes.push(entry);
    }
    // The bots are the far end of every direct connection: what they read
    // the server encoded, compressed and wrote.
    let bots_read = json!({
        "packets": last.wire.frames_read - first.wire.frames_read,
        "wire_bytes": last.wire.wire_bytes_read - first.wire.wire_bytes_read,
        "inflated_packets": last.wire.decompressions - first.wire.decompressions,
        "inflated_bytes": last.wire.decompress_out_bytes - first.wire.decompress_out_bytes,
    });
    let bots_written = json!({
        "packets": last.wire.frames_written - first.wire.frames_written,
        "wire_bytes": last.wire.wire_bytes_written - first.wire.wire_bytes_written,
    });
    let total_cpu: f64 = processes
        .iter()
        .filter_map(|p| p["cpu_ms_per_player_second"].as_f64())
        .sum();
    let undecoded: Kinds = last
        .undecoded
        .iter()
        .map(|(kind, after)| (*kind, after - first.undecoded.get(kind).unwrap_or(&0)))
        .filter(|(_, count)| *count > 0)
        .collect();
    let mut acted: BTreeMap<&str, u64> = last
        .actions
        .iter()
        .map(|(name, after)| {
            let before = first.actions.get(name).copied().unwrap_or(0);
            (*name, after.saturating_sub(before))
        })
        .collect();
    acted.insert("undecoded", undecoded.values().sum());
    let expected: BTreeMap<&str, Value> = seen
        .expected
        .iter()
        .map(|(name, expected)| {
            let bounds = json!({ "mean": expected.mean, "least": expected.least() });
            (*name, bounds)
        })
        .collect();
    let driver = last.driver.user + last.driver.system - first.driver.user - first.driver.system;
    json!({
        "schema": baseline::SCHEMA,
        "run": seen.run,
        "machine": seen.machine,
        "settings": seen.settings,
        "software": seen.software,
        "scenario": step.scenario,
        "bots": step.bots,
        "round": step.round,
        "join_seconds": step.join_seconds,
        "window_s": seconds,
        "clock_step_ms": clock_step_ms(first, last),
        "clock_rate_error": clock_rate_error(first, last),
        "player_seconds": player_seconds,
        "connected_min": players.fewest,
        // Over the whole session, because a bot that is gone stays gone.
        "failed_joins": players.failed_joins,
        "disconnects": players.disconnects,
        "undecoded_positions": players.undecoded_positions,
        "undecoded_kinds": undecoded,
        "session_undecoded_kinds": last.undecoded,
        "session_switches": players.switches,
        "session_switch_failures": players.switch_failures,
        "driver": { "cores": driver / seconds, "threads": seen.driver_threads },
        "expected_displays": seen.displays,
        "total_cpu_ms_per_player_second": total_cpu,
        "processes": processes,
        "bots_read": bots_read,
        "bots_written": bots_written,
        "actions": acted,
        "expected": expected,
        "reports": seen.reports,
        "profiled": seen.profiled,
    })
}

#[cfg(test)]
mod tests {
    use super::sample::window;
    use super::*;

    #[test]
    fn a_jump_of_the_wall_clock_is_measured() {
        let [first, mut last] = window(2.0, 30_000);
        assert!(clock_step_ms(&first, &last).abs() < 1e-6);
        last.wall += Duration::from_millis(2900);
        assert!((clock_step_ms(&first, &last) - 2900.0).abs() < 1e-6);
        // Back behind the start of the window.
        last.wall = first.wall - Duration::from_secs(1);
        assert!((clock_step_ms(&first, &last) + 16_000.0).abs() < 1e-6);
    }

    #[test]
    fn a_wrong_clock_rate_shows_only_against_the_raw_clock() {
        // A kernel tick of 9167 instead of 10000 slows both ordinary clocks:
        // 15 s on them took 16.363 s.
        let [first, mut last] = window(2.0, 30_000);
        assert_eq!(clock_rate_error(&first, &last), Some(0.0));
        last.raw = Some(Duration::from_secs_f64(100.0 + 15.0 / 0.9167));
        assert!(clock_step_ms(&first, &last).abs() < 1e-6);
        let error = clock_rate_error(&first, &last).unwrap_or(f64::NAN);
        assert!((error + 0.0833).abs() < 1e-6, "{error}");
        last.raw = None;
        assert_eq!(clock_rate_error(&first, &last), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_has_a_raw_clock() {
        let first = raw_clock();
        assert!(first.is_some() && raw_clock() >= first);
    }

    #[test]
    fn a_percentile_above_the_last_bound_has_no_number() {
        let file = |ticks: [u32; 3]| {
            [("0.05", ticks[0]), ("1.95", ticks[1]), ("+Inf", ticks[2])]
                .into_iter()
                .map(|(le, n)| (format!("t_bucket{{le=\"{le}\"}}"), f64::from(n)))
                .collect::<BTreeMap<_, _>>()
        };
        // 100 ticks, of which three took longer than 1.95 s.
        let stalled = quantiles(&file([0; 3]), &file([90, 97, 100]), "t").unwrap_or_default();
        assert!(stalled["p50_ms"].is_number() && stalled["p95_ms"].is_number());
        assert_eq!(stalled["p99_ms"], Value::Null);
        assert_eq!(stalled["above_ms"], 1950.0);
        let good = quantiles(&file([0; 3]), &file([90, 100, 100]), "t").unwrap_or_default();
        assert!(good["p99_ms"].as_f64().is_some_and(|ms| ms < 1950.0));
        assert_eq!(good["above_ms"], Value::Null);
    }

    #[test]
    fn counters_are_divided_by_the_time_between_their_files() {
        let file = |at: f64, ticks: f64| {
            BTreeMap::from([
                ("atoll_stats_written_seconds".to_owned(), at),
                ("ticks".to_owned(), ticks),
            ])
        };
        let (first, last) = (file(99.6, 1000.0), file(114.1, 1290.0));
        let span = stats_span(&first, &last).unwrap_or(f64::NAN);
        assert!((delta(&first, &last, "ticks") / span - 20.0).abs() < 1e-6);
        // The same file twice, or one without a time, says nothing.
        assert_eq!(stats_span(&first, &first), None);
        assert_eq!(stats_span(&BTreeMap::new(), &last), None);
    }
}

/// Made-up windows that go through the same [`build`] as measured ones.
#[cfg(test)]
pub(crate) mod sample {
    use super::*;
    use crate::procs::parse_prometheus;

    /// Two snapshots 15 s apart, with 20 bots and one server.
    pub(crate) fn window(cpu: f64, packets: u64) -> [Snapshot; 2] {
        let (at, wall) = (Instant::now(), SystemTime::now());
        let snapshot = |last: bool| {
            let elapsed = Duration::from_secs(if last { 15 } else { 0 });
            let scale = u64::from(last);
            // Half of the 300 ticks end within 1.5 ms, the others within `cpu` squared.
            let ticks = 300 * scale;
            Snapshot {
                at: at + elapsed,
                wall: wall + elapsed,
                raw: Some(Duration::from_secs(100) + elapsed),
                usage: vec![Usage {
                    user: 1.0 + scale as f64 * cpu * 0.3,
                    system: 1.0,
                    rss_kib: 100 * 1024,
                    peak_kib: None,
                }],
                metrics: vec![parse_prometheus(&format!(
                    "atoll_tick_work_seconds_bucket{{le=\"0.0015\"}} {}\n\
                     atoll_tick_work_seconds_bucket{{le=\"{}\"}} {ticks}\n\
                     atoll_tick_work_seconds_bucket{{le=\"+Inf\"}} {ticks}\n\
                     atoll_tick_work_seconds_sum {}\n\
                     atoll_tick_missed_deadlines_total 0\n\
                     atoll_stats_written_seconds {}\n",
                    ticks / 2,
                    cpu * cpu / 1000.0,
                    0.6 * scale as f64,
                    1000 + 15 * scale,
                ))],
                wire: WireStats {
                    frames_read: packets * scale,
                    wire_bytes_read: 9000 * scale,
                    ..WireStats::default()
                },
                driver: Usage {
                    user: scale as f64 * 7.5,
                    ..Usage::default()
                },
                actions: [
                    ("moves", 3000),
                    ("attacks", 500),
                    ("edits", 300),
                    ("edit_acks", 300),
                    ("edits_done", 300),
                    ("chats", 10),
                    ("switches", 60),
                    ("switch_failures", 0),
                    ("corrections", 0),
                    ("deaths", 0),
                    ("ticks", 6000),
                    ("skipped_ticks", 0),
                    ("packets", packets),
                ]
                .into_iter()
                .map(|(name, count)| (name, count * scale))
                .collect(),
                undecoded: Kinds::new(),
            }
        };
        [snapshot(false), snapshot(true)]
    }

    /// The record of a good window.
    pub(crate) fn record(run: &str, round: usize, cpu: f64, packets: u64) -> Value {
        let server = Process {
            name: "server".into(),
            ticks: Ticks::Counted,
            counters: true,
        };
        observe(
            run,
            round,
            window(cpu, packets),
            window(cpu, packets),
            vec![server],
            None,
        )
    }

    /// The same with a proxy in front, whose counters all rose by 15,000.
    pub(crate) fn proxied() -> Value {
        behind_proxy(true)
    }

    /// The same, where the proxy may have written no stats file.
    pub(crate) fn behind_proxy(counted: bool) -> Value {
        let with_proxy = || {
            let mut snapshots = window(2.0, 30_000);
            for (snapshot, count) in snapshots.iter_mut().zip([0, 15_000]) {
                let mut text = format!("atoll_stats_written_seconds {}\n", 1000 + count / 1000);
                for name in [
                    "atoll_proxy_client_packets_out_total",
                    "atoll_proxy_backend_packets_out_total",
                    "atoll_proxy_backend_bytes_in_total",
                    "atoll_wire_frames_written_total",
                    "atoll_wire_compressions_total",
                    "atoll_wire_compress_in_bytes_total",
                    "atoll_wire_decompressions_total",
                    "atoll_wire_socket_writes_total",
                ] {
                    text.push_str(&format!("{name} {count}\n"));
                }
                snapshot.usage.push(snapshot.usage[0]);
                let text = if counted { text } else { String::new() };
                snapshot.metrics.push(parse_prometheus(&text));
            }
            snapshots
        };
        let processes = vec![
            Process {
                name: "server".into(),
                ticks: Ticks::Counted,
                counters: true,
            },
            Process {
                name: "proxy".into(),
                ticks: Ticks::None,
                counters: true,
            },
        ];
        observe("a", 1, with_proxy(), with_proxy(), processes, None)
    }

    /// A window of 50 bots around 100 figures of 12 bones, or around none.
    pub(crate) fn figures(displays: Option<u64>, wanted: usize) -> Value {
        let mut snapshots = window(2.0, 30_000);
        for (index, snapshot) in snapshots.iter_mut().enumerate() {
            let last = index as u64;
            let shown = displays.map_or("NaN".into(), |displays| displays.to_string());
            let text = format!(
                "atoll_actors 100\natoll_actor_bones 1200\natoll_actor_displays {shown}\n\
                 atoll_actor_display_updates_total {}\natoll_actor_packets_total {}\n\
                 bench_tick_content_seconds_bucket{{le=\"0.004\"}} {}\n\
                 bench_tick_content_seconds_bucket{{le=\"+Inf\"}} {}\n\
                 bench_tick_content_seconds_sum {}\n",
                last * displays.unwrap_or(0) * 150,
                last * 900,
                last * 300,
                last * 300,
                last,
            );
            snapshot.metrics[0].extend(parse_prometheus(&text));
        }
        let server = Process {
            name: "server".into(),
            ticks: Ticks::Counted,
            counters: true,
        };
        let quiet = window(2.0, 30_000);
        let mut record = observe("a", 1, snapshots, quiet, vec![server], Some(wanted));
        record["scenario"] = json!("figures");
        record
    }

    fn observe(
        run: &str,
        round: usize,
        [first, last]: [Snapshot; 2],
        mut quiet: [Snapshot; 2],
        processes: Vec<Process>,
        displays: Option<usize>,
    ) -> Value {
        for snapshot in &mut quiet {
            snapshot.usage[0].rss_kib = 80 * 1024;
            snapshot.usage[0].user = 0.0;
        }
        let [from, to] = quiet;
        let idle = Idle {
            seconds: 15.0,
            first: from,
            last: to,
        };
        let step = Step {
            scenario: "lobby",
            bots: 20,
            round,
            join_seconds: 1.0,
        };
        build(&Observation {
            run,
            machine: json!({"cpu": "Example", "threads": 8, "os": "linux", "arch": "x86_64"}),
            settings: json!({"warmup_s": 10}),
            software: json!({"atoll": {"version": "0123456789ab", "binary": "00ff"}}),
            step: &step,
            processes,
            first: &first,
            last: &last,
            idle: Some(&idle),
            driver_threads: 4,
            displays,
            players: Players {
                seconds: 300.0,
                fewest: 20,
                failed_joins: 0,
                disconnects: 0,
                undecoded_positions: 0,
                switches: 60,
                switch_failures: 0,
            },
            expected: [
                ("moves", 3000.0),
                ("attacks", 500.0),
                ("edits_done", 300.0),
                ("switches", 60.0),
            ]
            .map(|(name, mean)| (name, Expected::independent(mean)))
            .to_vec(),
            reports: BTreeMap::new(),
            profiled: false,
        })
    }
}
