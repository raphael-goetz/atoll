//! Results as comparable numbers: medians, measured spread, the committed
//! baseline and the check of a new run against it.

use std::{collections::BTreeMap, fmt::Write as _};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version of the record and baseline layout. A check refuses any other.
pub(crate) const SCHEMA: u32 = 1;

/// A metric whose runs spread wider than this does not reproduce. It is
/// reported and never gated.
const REPRODUCIBLE: f64 = 0.33;

/// The tolerance covers the measured spread with this reserve, because a new
/// run can fall a little outside the range that a few rounds showed.
const RESERVE: f64 = 1.5;

/// What a metric depends on, and therefore where it may be gated.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Class {
    /// Packets, bytes, compressions and socket writes per player-second.
    Work,
    /// Resident memory.
    Memory,
    /// CPU and tick time. Comparable on the same quiet hardware only.
    Timing,
}

impl Class {
    pub(crate) const ALL: [Class; 3] = [Class::Work, Class::Memory, Class::Timing];

    pub(crate) fn parse(name: &str) -> Result<Self> {
        Ok(match name.trim() {
            "work" => Self::Work,
            "memory" => Self::Memory,
            "timing" => Self::Timing,
            other => bail!("unknown metric class {other}, use work, memory or timing"),
        })
    }

    /// Smallest relative tolerance, for metrics that hardly moved in the baseline.
    fn floor(self) -> f64 {
        match self {
            Self::Work => 0.05,
            Self::Memory | Self::Timing => 0.10,
        }
    }
}

/// Names one number of the suite.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub(crate) struct Key {
    pub(crate) scenario: String,
    pub(crate) bots: u64,
    /// A measured process, or `bots` for what all bots received together.
    pub(crate) process: String,
    pub(crate) metric: String,
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} {} {}",
            self.scenario, self.bots, self.process, self.metric
        )
    }
}

/// One committed number with the spread it was measured with.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Metric {
    #[serde(flatten)]
    pub(crate) key: Key,
    pub(crate) class: Class,
    /// Median over all rounds of all runs.
    pub(crate) median: f64,
    /// Median of each full run, in order.
    pub(crate) run_medians: Vec<f64>,
    /// (max - min) / median over all rounds.
    pub(crate) spread: f64,
    /// Allowed relative increase. A check fails above `median * (1 + tolerance)`
    /// plus the metric's small absolute slack.
    pub(crate) tolerance: f64,
    /// False if the metric did not reproduce.
    pub(crate) gated: bool,
}

/// The file a check compares with.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Baseline {
    pub(crate) schema: u32,
    pub(crate) machine: Value,
    /// Warm-up, window and load settings. A run with others is not comparable.
    pub(crate) settings: Value,
    /// Rounds behind each number, over all runs.
    pub(crate) rounds: usize,
    pub(crate) metrics: Vec<Metric>,
}

/// Room for metrics near zero, in the metric's own unit.
fn slack(metric: &str) -> f64 {
    match metric {
        // One percent of the ticks in a 12 s window.
        "missed_deadlines" => 2.4,
        "idle_cores" => 0.01,
        name if name.ends_with("_ms") => 0.05,
        name if name.starts_with("compressions") || name.starts_with("decompressions") => 0.05,
        name if name.starts_with("inflated_packets") => 0.05,
        _ => 0.0,
    }
}

/// Every comparable number of one record. Higher is worse for all of them.
pub(crate) fn metrics(record: &Value) -> Result<Vec<(Key, Class, f64)>> {
    ensure!(
        record["schema"].as_u64() == Some(u64::from(SCHEMA)),
        "result record has another schema than {SCHEMA}"
    );
    let scenario = record["scenario"].as_str().context("scenario")?;
    let bots = record["bots"].as_u64().context("bots")?;
    let player_seconds = record["player_seconds"]
        .as_f64()
        .filter(|seconds| *seconds > 0.0)
        .context("no player-seconds")?;
    let mut found = Vec::new();
    let mut add = |process: &str, metric: &str, class, value: Option<f64>| {
        if let Some(value) = value.filter(|value| value.is_finite()) {
            let key = Key {
                scenario: scenario.into(),
                bots,
                process: process.into(),
                metric: metric.into(),
            };
            found.push((key, class, value));
        }
    };
    for process in record["processes"].as_array().context("processes")? {
        let name = process["name"].as_str().context("process name")?;
        let idle = &process["idle"];
        add(
            name,
            "idle_rss_mib",
            Class::Memory,
            idle["rss_mib"].as_f64(),
        );
        add(name, "rss_mib", Class::Memory, process["rss_mib"].as_f64());
        add(name, "idle_cores", Class::Timing, idle["cores"].as_f64());
        add(
            name,
            "cpu_ms_per_player_second",
            Class::Timing,
            process["cpu_ms_per_player_second"].as_f64(),
        );
        for (metric, field) in [
            ("tick_p50_ms", "p50_ms"),
            ("tick_p95_ms", "p95_ms"),
            ("tick_p99_ms", "p99_ms"),
        ] {
            add(
                name,
                metric,
                Class::Timing,
                process["ticks"][field].as_f64(),
            );
        }
        add(
            name,
            "missed_deadlines",
            Class::Timing,
            process["missed_deadlines"].as_f64(),
        );
        for (metric, group, field) in [
            ("packets_encoded_per_ps", "work", "packets_encoded"),
            ("compressions_per_ps", "work", "compressions"),
            ("bytes_compressed_per_ps", "work", "bytes_compressed"),
            ("decompressions_per_ps", "work", "decompressions"),
            ("socket_writes_per_ps", "work", "socket_writes"),
            ("backend_bytes_in_per_ps", "traffic", "backend_bytes_in"),
        ] {
            let total = process[group][field].as_f64();
            add(name, metric, Class::Work, total.map(|n| n / player_seconds));
        }
    }
    for (metric, field) in [
        ("packets_per_ps", "packets"),
        ("bytes_per_ps", "wire_bytes"),
        ("inflated_packets_per_ps", "inflated_packets"),
        ("inflated_bytes_per_ps", "inflated_bytes"),
    ] {
        let total = record["bots_read"][field].as_f64();
        add(
            "bots",
            metric,
            Class::Work,
            total.map(|n| n / player_seconds),
        );
    }
    Ok(found)
}

/// Largest difference between the wall clock and the monotonic clock over a
/// window. Ordinary time synchronisation stays far below it.
const CLOCK_STEP_MS: f64 = 100.0;

/// Why a record cannot be compared: a load that fell apart looks cheap, and
/// times from a machine whose clock jumps mean nothing.
pub(crate) fn incomplete(record: &Value) -> Option<String> {
    let bots = record["bots"].as_u64().unwrap_or(0);
    let step = record["clock_step_ms"].as_f64().unwrap_or(f64::INFINITY);
    if step.abs() > CLOCK_STEP_MS {
        return Some(format!(
            "{} with {bots} bots, round {}: the system clock moved by {step:.0} ms during the window",
            record["scenario"].as_str().unwrap_or("?"),
            record["round"],
        ));
    }
    let count = |value: &Value| value.as_u64().unwrap_or(u64::MAX);
    let online = record["connected_min"].as_u64().unwrap_or(0);
    let failed = count(&record["failed_joins"]);
    let lost = count(&record["actions"]["disconnects"]);
    (bots == 0 || online < bots || failed > 0 || lost > 0).then(|| {
        format!(
            "{} with {bots} bots, round {}: at least {online} online, {failed} failed joins, {lost} lost connections",
            record["scenario"].as_str().unwrap_or("?"),
            record["round"],
        )
    })
}

pub(crate) fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => f64::NAN,
        n if n.is_multiple_of(2) => (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0,
        n => sorted[n / 2],
    }
}

fn spread(values: &[f64]) -> f64 {
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let middle = median(values);
    if high <= low {
        0.0
    } else if middle > 0.0 {
        (high - low) / middle
    } else {
        // Mostly zero with outliers: no relative statement is possible.
        // JSON has no infinity, so use a number no metric passes.
        1e9
    }
}

/// Spread over rounds, and between runs, of each place a metric occurs.
type Spreads = (Vec<f64>, Vec<f64>);

/// Values by metric, then by run.
type Samples = BTreeMap<Key, (Class, BTreeMap<String, Vec<f64>>)>;

fn samples(records: &[Value]) -> Result<Samples> {
    let mut all = Samples::new();
    for record in records {
        let run = record["run"].as_str().unwrap_or("1");
        for (key, class, value) in metrics(record)? {
            all.entry(key)
                .or_insert_with(|| (class, BTreeMap::new()))
                .1
                .entry(run.to_owned())
                .or_default()
                .push(value);
        }
    }
    Ok(all)
}

/// The one value all records agree on.
fn shared<'a>(records: &'a [Value], field: &str) -> Result<&'a Value> {
    let first = &records.first().context("no results")?[field];
    ensure!(
        records.iter().all(|record| record[field] == *first),
        "the results mix different {field}"
    );
    Ok(first)
}

impl Baseline {
    pub(crate) fn from_records(records: &[Value]) -> Result<Self> {
        if let Some(reason) = records.iter().find_map(incomplete) {
            bail!("a baseline needs complete runs: {reason}");
        }
        let mut metrics = Vec::new();
        let mut rounds = usize::MAX;
        for (key, (class, runs)) in samples(records)? {
            let all: Vec<f64> = runs.values().flatten().copied().collect();
            rounds = rounds.min(all.len());
            let spread = spread(&all);
            metrics.push(Metric {
                key,
                class,
                median: median(&all),
                run_medians: runs.values().map(|run| median(run)).collect(),
                spread,
                tolerance: (spread * RESERVE).max(class.floor()),
                gated: spread <= REPRODUCIBLE,
            });
        }
        Ok(Self {
            schema: SCHEMA,
            machine: shared(records, "machine")?.clone(),
            settings: shared(records, "settings")?.clone(),
            rounds,
            metrics,
        })
    }

    pub(crate) fn parse(text: &str) -> Result<Self> {
        let baseline: Self = serde_json::from_str(text).context("reading the baseline")?;
        ensure!(
            baseline.schema == SCHEMA,
            "the baseline has schema {}, this build writes {SCHEMA}",
            baseline.schema
        );
        ensure!(!baseline.metrics.is_empty(), "the baseline is empty");
        Ok(baseline)
    }

    /// Classes a run on `machine` can be held to: timing on equal hardware only.
    pub(crate) fn classes(&self, machine: &Value) -> Vec<Class> {
        let same = ["cpu", "threads", "os", "arch"]
            .iter()
            .all(|field| self.machine[*field] == machine[*field]);
        Class::ALL
            .into_iter()
            .filter(|class| same || *class != Class::Timing)
            .collect()
    }
}

/// Outcome of a check. Empty `failures` means the run passed.
#[derive(Debug, Default)]
pub(crate) struct Check {
    pub(crate) compared: usize,
    pub(crate) ungated: usize,
    pub(crate) failures: Vec<String>,
    /// Metrics that fell by more than the tolerance: worth a new baseline.
    pub(crate) improved: Vec<String>,
}

/// Compare the medians of a run with the baseline. Only scenarios and bot
/// counts in `expected` are held against it, so a short run can cover a part,
/// but a scenario that was asked for and gave no result is a failure.
pub(crate) fn check(
    baseline: &Baseline,
    records: &[Value],
    classes: &[Class],
    expected: &[(String, u64)],
) -> Result<Check> {
    let mut outcome = Check::default();
    if !records.is_empty() {
        let settings = shared(records, "settings")?;
        ensure!(
            *settings == baseline.settings,
            "the run used other settings than the baseline:\n  run      {settings}\n  baseline {}",
            baseline.settings
        );
    }
    outcome
        .failures
        .extend(records.iter().filter_map(incomplete));
    for (scenario, bots) in expected {
        let covered = baseline
            .metrics
            .iter()
            .any(|m| m.key.scenario == *scenario && m.key.bots == *bots);
        if !covered {
            outcome.failures.push(format!(
                "{scenario} with {bots} bots is not in the baseline"
            ));
        }
    }
    let samples = samples(records)?;
    for metric in &baseline.metrics {
        let key = &metric.key;
        let wanted = expected
            .iter()
            .any(|(scenario, bots)| key.scenario == *scenario && key.bots == *bots);
        if !wanted || !classes.contains(&metric.class) {
            continue;
        }
        if !metric.gated {
            outcome.ungated += 1;
            continue;
        }
        let Some((_, runs)) = samples.get(key) else {
            outcome.failures.push(format!("{key}: no result"));
            continue;
        };
        outcome.compared += 1;
        let all: Vec<f64> = runs.values().flatten().copied().collect();
        let value = median(&all);
        let room = metric.median * metric.tolerance + slack(&key.metric);
        let line = || {
            format!(
                "{key}: {value:.3}, baseline {:.3} ({:+.1} %, tolerance {:.1} %)",
                metric.median,
                (value / metric.median - 1.0) * 100.0,
                metric.tolerance * 100.0
            )
        };
        if value > metric.median + room {
            outcome.failures.push(line());
        } else if value < metric.median - room {
            outcome.improved.push(line());
        }
    }
    ensure!(
        outcome.compared > 0 || !outcome.failures.is_empty(),
        "nothing to compare: the baseline gates no metric of this run"
    );
    Ok(outcome)
}

impl Check {
    pub(crate) fn report(&self, classes: &[Class]) -> String {
        let mut text = String::new();
        let names: Vec<String> = classes
            .iter()
            .map(|class| format!("{class:?}").to_lowercase())
            .collect();
        let _ = writeln!(
            text,
            "Check of {}: {} metrics compared, {} not gated because they do not reproduce",
            names.join(", "),
            self.compared,
            self.ungated
        );
        for line in &self.improved {
            let _ = writeln!(text, "  lower    {line}");
        }
        for line in &self.failures {
            let _ = writeln!(text, "  FAILED   {line}");
        }
        let verdict = if self.failures.is_empty() {
            "PASSED"
        } else {
            "FAILED"
        };
        let _ = writeln!(text, "{verdict}: {} problems", self.failures.len());
        text
    }
}

/// Median and range of one metric, for tables.
fn cell(samples: &Samples, key: &Key, digits: usize) -> Option<String> {
    let all: Vec<f64> = samples.get(key)?.1.values().flatten().copied().collect();
    let low = all.iter().copied().fold(f64::INFINITY, f64::min);
    let high = all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let middle = median(&all);
    Some(if all.len() == 1 {
        format!("{middle:.digits$}")
    } else {
        format!("{middle:.digits$} ({low:.digits$}–{high:.digits$})")
    })
}

/// Markdown tables of a run: processes, then traffic, then how far each
/// metric spread.
pub(crate) fn summary(records: &[Value]) -> Result<String> {
    let samples = samples(records)?;
    let mut rows: Vec<(String, u64, String)> = Vec::new();
    for key in samples.keys() {
        let row = (key.scenario.clone(), key.bots, key.process.clone());
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    let table = |text: &mut String, bots_row: bool, columns: &[(&str, &str, usize)]| {
        let _ = write!(text, "| Scenario | Bots | Process |");
        for (title, _, _) in columns {
            let _ = write!(text, " {title} |");
        }
        let _ = writeln!(text, "\n|---|---|---|{}", "---|".repeat(columns.len()));
        for (scenario, bots, process) in &rows {
            let cells: Vec<Option<String>> = columns
                .iter()
                .map(|(_, metric, digits)| {
                    let key = Key {
                        scenario: scenario.clone(),
                        bots: *bots,
                        process: process.clone(),
                        metric: (*metric).into(),
                    };
                    cell(&samples, &key, *digits)
                })
                .collect();
            if (process == "bots") != bots_row || cells.iter().all(Option::is_none) {
                continue;
            }
            let _ = write!(text, "| {scenario} | {bots} | {process} |");
            for cell in cells {
                let _ = write!(text, " {} |", cell.as_deref().unwrap_or("—"));
            }
            let _ = writeln!(text);
        }
        let _ = writeln!(text);
    };
    let mut text = String::from("Median (min–max) over all rounds.\n\n");
    table(
        &mut text,
        false,
        &[
            ("Idle MiB", "idle_rss_mib", 0),
            ("Loaded MiB", "rss_mib", 0),
            ("CPU ms per player-second", "cpu_ms_per_player_second", 2),
            ("Tick p50 ms", "tick_p50_ms", 2),
            ("Tick p95 ms", "tick_p95_ms", 2),
            ("Tick p99 ms", "tick_p99_ms", 2),
            ("Missed deadlines", "missed_deadlines", 0),
        ],
    );
    table(
        &mut text,
        true,
        &[
            ("Packets per player-second", "packets_per_ps", 0),
            ("Bytes per player-second", "bytes_per_ps", 0),
            ("Compressed packets", "inflated_packets_per_ps", 2),
            ("Inflated bytes", "inflated_bytes_per_ps", 0),
        ],
    );
    table(
        &mut text,
        false,
        &[
            (
                "Packets encoded per player-second",
                "packets_encoded_per_ps",
                0,
            ),
            ("Socket writes", "socket_writes_per_ps", 1),
            ("Compressions", "compressions_per_ps", 2),
            ("Bytes compressed", "bytes_compressed_per_ps", 0),
            ("Backend bytes in", "backend_bytes_in_per_ps", 0),
        ],
    );
    let mut metrics: BTreeMap<(Class, &str), Spreads> = BTreeMap::new();
    for (key, (class, runs)) in &samples {
        let all: Vec<f64> = runs.values().flatten().copied().collect();
        let entry = metrics.entry((*class, key.metric.as_str())).or_default();
        entry.0.push(spread(&all));
        let medians: Vec<f64> = runs.values().map(|run| median(run)).collect();
        if medians.len() > 1 {
            entry.1.push(spread(&medians));
        }
    }
    let _ = writeln!(
        text,
        "| Metric | Class | Spread over rounds, median (worst) | Between runs, median (worst) | Reproduces in |\n|---|---|---|---|---|"
    );
    let percent = |values: &[f64]| {
        if values.is_empty() {
            return "—".into();
        }
        let worst = values.iter().copied().fold(0.0, f64::max);
        let show = |value: f64| {
            if value >= 1e6 {
                "∞".to_owned()
            } else {
                format!("{:.1} %", value * 100.0)
            }
        };
        format!("{} ({})", show(median(values)), show(worst))
    };
    for ((class, metric), (rounds, between)) in metrics {
        let good = rounds.iter().filter(|s| **s <= REPRODUCIBLE).count();
        let _ = writeln!(
            text,
            "| {metric} | {} | {} | {} | {good} of {} |",
            format!("{class:?}").to_lowercase(),
            percent(&rounds),
            percent(&between),
            rounds.len(),
        );
    }
    // Paper has no tick histogram. Its own reports are the only tick times.
    for record in records {
        for (name, report) in record["reports"].as_object().into_iter().flatten() {
            let _ = writeln!(
                text,
                "\n{} with {} bots, round {}, {name}: {}",
                record["scenario"].as_str().unwrap_or("?"),
                record["bots"],
                record["round"],
                report.as_str().unwrap_or("?").trim()
            );
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn record(run: &str, round: u32, cpu: f64, packets: u64) -> Value {
        json!({
            "schema": SCHEMA, "run": run, "round": round,
            "scenario": "lobby", "bots": 20, "player_seconds": 300.0,
            "connected_min": 20, "failed_joins": 0, "clock_step_ms": 0.4,
            "machine": {"cpu": "Example", "threads": 8, "os": "linux", "arch": "x86_64"},
            "settings": {"warmup_s": 10},
            "actions": {"disconnects": 0},
            "processes": [{
                "name": "server", "rss_mib": 100.0,
                "idle": {"rss_mib": 80.0, "cores": 0.02},
                "cpu_ms_per_player_second": cpu,
                "ticks": {"p50_ms": 1.0, "p95_ms": 2.0, "p99_ms": cpu * cpu},
                "missed_deadlines": 0.0,
            }],
            "bots_read": {"packets": packets, "wire_bytes": 9000, "inflated_packets": 0, "inflated_bytes": 0},
        })
    }

    fn runs() -> Vec<Value> {
        vec![
            record("a", 1, 2.0, 30_000),
            record("a", 2, 2.2, 30_300),
            record("b", 1, 2.1, 30_000),
        ]
    }

    fn expected() -> Vec<(String, u64)> {
        vec![("lobby".into(), 20)]
    }

    fn find<'a>(baseline: &'a mut Baseline, name: &str) -> Result<&'a mut Metric> {
        baseline
            .metrics
            .iter_mut()
            .find(|m| m.key.metric == name)
            .context("metric")
    }

    #[test]
    fn tolerance_follows_the_measured_spread() -> Result<()> {
        let mut baseline = Baseline::from_records(&runs())?;
        assert_eq!(baseline.rounds, 3);
        let cpu = find(&mut baseline, "cpu_ms_per_player_second")?;
        assert_eq!((cpu.median, cpu.class), (2.1, Class::Timing));
        assert_eq!(cpu.run_medians, [2.1, 2.1]);
        assert!((cpu.tolerance - 0.2 / 2.1 * RESERVE).abs() < 1e-9);
        // A steady counter keeps the floor of its class.
        let packets = find(&mut baseline, "packets_per_ps")?;
        assert_eq!((packets.median, packets.tolerance), (100.0, 0.05));
        // 4.0 to 4.84 is within a third, so even p99 is gated here.
        assert!(find(&mut baseline, "tick_p99_ms")?.gated);
        Ok(())
    }

    #[test]
    fn metrics_that_do_not_reproduce_are_reported_but_not_gated() -> Result<()> {
        let mut records = runs();
        records.push(record("b", 2, 4.0, 30_000));
        let mut baseline = Baseline::from_records(&records)?;
        assert!(!find(&mut baseline, "tick_p99_ms")?.gated);
        let worse = [record("c", 1, 90.0, 30_000)];
        let outcome = check(&baseline, &worse, &Class::ALL, &expected())?;
        assert!(outcome.failures.is_empty() && outcome.ungated >= 2);
        Ok(())
    }

    #[test]
    fn an_unchanged_run_passes_and_a_stricter_number_fails() -> Result<()> {
        let mut baseline = Baseline::from_records(&runs())?;
        let outcome = check(&baseline, &runs(), &Class::ALL, &expected())?;
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(outcome.report(&Class::ALL).contains("PASSED"));
        find(&mut baseline, "packets_per_ps")?.median = 50.0;
        let outcome = check(&baseline, &runs(), &Class::ALL, &expected())?;
        assert_eq!(outcome.failures.len(), 1);
        assert!(outcome.failures[0].starts_with("lobby 20 bots packets_per_ps"));
        assert!(outcome.report(&Class::ALL).contains("FAILED: 1 problems"));
        Ok(())
    }

    #[test]
    fn a_large_drop_is_reported_without_failing() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let outcome = check(
            &baseline,
            &[record("c", 1, 1.0, 20_000)],
            &Class::ALL,
            &expected(),
        )?;
        assert!(outcome.failures.is_empty() && outcome.improved.len() >= 2);
        Ok(())
    }

    #[test]
    fn lost_bots_missing_results_and_other_settings_never_pass() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let mut kicked = record("c", 1, 2.0, 30_000);
        kicked["connected_min"] = json!(19);
        let outcome = check(&baseline, &[kicked.clone()], &Class::ALL, &expected())?;
        assert_eq!(outcome.failures.len(), 1);
        assert!(Baseline::from_records(&[kicked]).is_err());
        let mut jumped = record("c", 1, 2.0, 30_000);
        jumped["clock_step_ms"] = json!(2900.0);
        let outcome = check(&baseline, &[jumped], &Class::ALL, &expected())?;
        assert!(outcome.failures[0].contains("clock moved by 2900 ms"));
        let outcome = check(&baseline, &[], &Class::ALL, &expected())?;
        assert!(outcome.failures.iter().all(|f| f.ends_with("no result")));
        assert!(!outcome.failures.is_empty());
        let unknown = [("other".to_owned(), 20)];
        let outcome = check(&baseline, &runs(), &Class::ALL, &unknown)?;
        assert_eq!(outcome.failures.len(), 1);
        let mut short = record("c", 1, 2.0, 30_000);
        short["settings"]["warmup_s"] = json!(1);
        assert!(check(&baseline, &[short], &Class::ALL, &expected()).is_err());
        Ok(())
    }

    #[test]
    fn timing_is_only_gated_on_the_same_hardware() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        assert_eq!(baseline.classes(&baseline.machine), Class::ALL);
        let other = json!({"cpu": "Other", "threads": 4, "os": "linux", "arch": "x86_64"});
        assert_eq!(baseline.classes(&other), [Class::Work, Class::Memory]);
        Ok(())
    }

    #[test]
    fn the_baseline_file_round_trips_and_rejects_other_schemas() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let text = serde_json::to_string_pretty(&baseline)?;
        assert_eq!(Baseline::parse(&text)?, baseline);
        let newer = text.replacen("\"schema\": 1", "\"schema\": 2", 1);
        assert!(Baseline::parse(&newer).is_err());
        let mut old = record("a", 1, 2.0, 30_000);
        old["schema"] = Value::Null;
        assert!(metrics(&old).is_err());
        Ok(())
    }

    #[test]
    fn the_committed_baseline_covers_the_suite() -> Result<()> {
        // The file is recorded on a quiet machine and may not exist yet.
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/architecture/benchmarks/distros-baseline.json");
        if !path.exists() {
            return Ok(());
        }
        let baseline = Baseline::parse(&std::fs::read_to_string(path)?)?;
        for scenario in crate::suite::DISTROS {
            for class in Class::ALL {
                assert!(
                    baseline.metrics.iter().any(|m| m.key.scenario == scenario
                        && m.key.bots == 20
                        && m.class == class
                        && m.gated),
                    "{scenario} has no gated {class:?} metric"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_summary_lists_processes_traffic_and_spread() -> Result<()> {
        let text = summary(&runs())?;
        assert!(
            text.contains("| lobby | 20 | server | 80 (80–80) | 100 (100–100) | 2.10 (2.00–2.20)")
        );
        assert!(text.contains("| lobby | 20 | bots | 100 (100–101) |"));
        assert!(text.contains("| cpu_ms_per_player_second | timing |"));
        Ok(())
    }
}
