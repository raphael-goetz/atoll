//! Results as comparable numbers: medians, measured spread, the committed
//! baseline and the check of a new run against it.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Version of the record and baseline layout. A check refuses any other.
pub(crate) const SCHEMA: u32 = 2;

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
    /// Allowed relative change. A check fails above `median * (1 + tolerance)`
    /// plus the metric's small absolute slack, and for work below it as well.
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
    /// What was measured. A check compares another build with it.
    pub(crate) software: Value,
    /// Rounds behind each number, over all runs.
    pub(crate) rounds: usize,
    pub(crate) metrics: Vec<Metric>,
}

const CPU: &str = "cpu_ms_per_player_second";
const PACKETS: &str = "packets_per_ps";
const BYTES: &str = "bytes_per_ps";

/// Metrics a baseline must be able to gate. Without them a check says nothing
/// about the cost or the output, but would pass.
const REQUIRED: [&str; 3] = [CPU, PACKETS, BYTES];

/// Fewer rounds say too little about how far a metric spreads.
const LEAST_ROUNDS: usize = 3;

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

/// A percentile in milliseconds. One above the last bound of its histogram has
/// no number and counts as infinite, so that it is worse than any other.
fn percentile(histogram: &Value, field: &str) -> Option<f64> {
    let above = histogram["above_ms"].is_number() && histogram[field].is_null();
    histogram[field].as_f64().or(above.then_some(f64::INFINITY))
}

/// Every comparable number of one record. Higher memory and timing is worse,
/// and any large change of work needs an explanation.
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
        if let Some(value) = value.filter(|value| !value.is_nan()) {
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
            CPU,
            Class::Timing,
            process["cpu_ms_per_player_second"].as_f64(),
        );
        for (metric, field) in [
            ("tick_p50_ms", "p50_ms"),
            ("tick_p95_ms", "p95_ms"),
            ("tick_p99_ms", "p99_ms"),
        ] {
            let value = percentile(&process["ticks"], field);
            add(name, metric, Class::Timing, value);
        }
        add(
            name,
            "missed_deadlines",
            Class::Timing,
            process["missed_deadlines"].as_f64(),
        );
        for (metric, field) in [
            ("content_p50_ms", "p50_ms"),
            ("content_p95_ms", "p95_ms"),
            ("content_p99_ms", "p99_ms"),
        ] {
            let value = percentile(&process["content"], field);
            add(name, metric, Class::Timing, value);
        }
        let figures = &process["figures"];
        for (metric, field) in [
            ("displays", "displays"),
            ("updates_per_display_second", "updates_per_display_second"),
        ] {
            add(name, metric, Class::Work, figures[field].as_f64());
        }
        for (metric, group, field) in [
            ("figure_packets_per_ps", "figures", "packets"),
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
    let host = &record["host"];
    for (metric, value) in [
        ("idle_rss_mib", &host["idle"]["total_mib"]),
        ("rss_mib", &host["total_rss_mib"]),
    ] {
        add("all processes", metric, Class::Memory, value.as_f64());
    }
    for (metric, field) in [
        (PACKETS, "packets"),
        (BYTES, "wire_bytes"),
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

/// Largest rate difference between the monotonic clock and the raw one. Time
/// synchronisation corrects by 0.05 % at most.
const CLOCK_RATE: f64 = 0.001;

/// Corrections per position report above which the bots walked somewhere else
/// than the server saw them.
const CORRECTIONS: f64 = 0.02;

/// Failed share of all switches of a session.
const SWITCH_FAILURES: f64 = 0.02;

/// Share of play packets that did not decode.
const UNDECODED: f64 = 0.001;

/// Packets that a bot answers or acts on. Without them it is not where it
/// should be or does not do its part. `player_position` has a rule of its own.
const NEEDED: [&str; 17] = [
    "block_changed_ack",
    "block_update",
    "chunk_batch_finished",
    "disconnect",
    "keep_alive",
    "login",
    "ping",
    "player_combat_kill",
    "resource_pack_pop",
    "resource_pack_push",
    "respawn",
    "section_blocks_update",
    "set_health",
    "start_configuration",
    "store_cookie",
    "transfer",
    // An ID outside the packet table can be anything.
    "unknown",
];

/// How much larger the undecoded share of a record without kinds may be than in
/// the later run that names them.
const EXPLAINED: f64 = 1.5;

/// Share of the received packets in the window that did not decode.
fn undecoded_share(record: &Value) -> f64 {
    let count = |name: &str| record["actions"][name].as_f64();
    match (count("undecoded"), count("packets")) {
        (Some(undecoded), Some(packets)) if packets > 0.0 => undecoded / packets,
        _ => f64::INFINITY,
    }
}

/// Older records count undecoded packets without their kinds. Accept those whose
/// servers sent only kinds that no bot acts on in a `later` run of the same
/// scenario and programs.
pub(crate) fn explain(records: &mut [Value], later: &[Value]) {
    for record in records {
        if record["session_undecoded_kinds"].is_object() {
            continue;
        }
        let same: Vec<&Value> = later
            .iter()
            .filter(|other| {
                other["session_undecoded_kinds"].is_object()
                    && other["scenario"] == record["scenario"]
                    && other["software"] == record["software"]
            })
            .collect();
        let share = same
            .iter()
            .map(|other| undecoded_share(other))
            .fold(0.0, f64::max);
        if same.iter().any(|other| !faults(other).is_empty())
            || undecoded_share(record) > share * EXPLAINED
        {
            continue;
        }
        let kinds: BTreeSet<&str> = same
            .iter()
            .filter_map(|other| other["session_undecoded_kinds"].as_object())
            .flat_map(|kinds| kinds.keys().map(String::as_str))
            .collect();
        let explained = json!({"kinds": kinds, "share": share});
        record["undecoded_explained"] = explained;
    }
}

/// `name count` for each kind, the most frequent first.
fn kinds<'a>(counts: impl IntoIterator<Item = (&'a str, f64)>) -> String {
    let mut counts: Vec<(&str, f64)> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.total_cmp(&a.1));
    let counts: Vec<String> = counts
        .into_iter()
        .map(|(kind, count)| format!("{kind} {count:.0}"))
        .collect();
    counts.join(", ")
}

/// Slowest tick rate of a server that keeps up. A slower one does less work.
pub(crate) const TICK_RATE: f64 = 19.5;

/// Share of the bots' own ticks that the driver was too late for.
const SKIPPED: f64 = 0.02;

/// Busy share of the driver's threads above which it slows the load.
const DRIVER_BUSY: f64 = 0.8;

/// Share of the ticks whose content time was read.
const CONTENT_TICKS: f64 = 0.95;

/// Every reason why a record cannot be compared: a load that did not happen
/// looks cheap, and times from a machine whose clock jumps mean nothing. A
/// missing value is a reason too.
pub(crate) fn faults(record: &Value) -> Vec<String> {
    if let Some(reason) = record["failed"].as_str() {
        return vec![format!("the session failed: {reason}")];
    }
    let mut found = Vec::new();
    let high = |value: &Value| value.as_f64().unwrap_or(f64::INFINITY);
    let low = |value: &Value| value.as_f64().unwrap_or(f64::NEG_INFINITY);
    let step = high(&record["clock_step_ms"]);
    if step.abs() > CLOCK_STEP_MS {
        found.push(format!(
            "the system clock moved by {step:.0} ms during the window"
        ));
    }
    // Only Linux has the raw clock.
    let rate = &record["clock_rate_error"];
    let checked = !rate.is_null() || record["machine"]["os"] == "linux";
    if checked && high(rate).abs() > CLOCK_RATE {
        found.push(format!(
            "the system clock ran {:+.2} % off the hardware clock",
            high(rate) * 100.0
        ));
    }
    let software = record["software"].as_object();
    if software.is_none_or(|software| software.is_empty()) {
        found.push("the record does not say what was measured".into());
    }
    for (name, about) in software.into_iter().flatten() {
        if about["version"].as_str().is_none_or(str::is_empty) {
            found.push(format!("the version of {name} is unknown"));
        }
    }
    // A step that broke a target is the answer of the host scenario. Lost bots
    // and slow ticks are what it reports then. The bots that stayed still have
    // to do their part, or the step says nothing about that many players.
    let broke = record["host"]["broke"].is_string();
    let bots = record["bots"].as_u64().unwrap_or(0);
    let online = record["connected_min"].as_u64().unwrap_or(0);
    let failed = high(&record["failed_joins"]);
    let lost = high(&record["disconnects"]);
    if bots == 0 || !broke && (online < bots || failed > 0.0 || lost > 0.0) {
        found.push(format!(
            "at least {online} online, {failed} failed joins, {lost} lost connections"
        ));
    }
    let lost_positions = high(&record["undecoded_positions"]);
    if lost_positions > 0.0 {
        found.push(format!(
            "{lost_positions} positions from the server did not decode, so its bots were not where they walked"
        ));
    }
    let actions = &record["actions"];
    let stayed = if broke && bots > 0 {
        online as f64 / bots as f64
    } else {
        1.0
    };
    for name in ["moves", "attacks", "edits_done", "switches"] {
        let expected = &record["expected"][name];
        let (done, least) = (low(&actions[name]), high(&expected["least"]) * stayed);
        if done < least {
            found.push(format!(
                "{done:.0} {name}, the load should give {:.0} and at least {least:.0}",
                high(&expected["mean"]) * stayed
            ));
        }
    }
    // Standing bots repeat their position once a second.
    let reports = low(&actions["moves"]).max(low(&record["player_seconds"]));
    let corrections = high(&actions["corrections"]);
    if corrections > reports * CORRECTIONS {
        found.push(format!(
            "{corrections:.0} position corrections for {reports:.0} reported positions"
        ));
    }
    let failures = high(&record["session_switch_failures"]);
    let switches = low(&record["session_switches"]).max(0.0);
    if failures > (failures + switches) * SWITCH_FAILURES {
        found.push(format!(
            "{failures:.0} failed and {switches:.0} good switches"
        ));
    }
    let undecoded = high(&actions["undecoded"]);
    let packets = low(&actions["packets"]);
    let named = record["session_undecoded_kinds"].as_object();
    let unexplained = named.is_none() && record["undecoded_explained"].is_null();
    if packets <= 0.0 || unexplained && undecoded > packets * UNDECODED {
        found.push(format!(
            "{undecoded:.0} of {packets:.0} play packets did not decode"
        ));
    }
    let needed = kinds(
        named
            .into_iter()
            .flatten()
            .filter(|(kind, _)| NEEDED.contains(&kind.as_str()))
            .map(|(kind, count)| (kind.as_str(), high(count))),
    );
    if !needed.is_empty() {
        found.push(format!(
            "packets that the bots act on did not decode: {needed}"
        ));
    }
    if let Some(wanted) = record["expected_displays"].as_f64() {
        for process in record["processes"].as_array().into_iter().flatten() {
            // Records of older builds hold null for a server without figures.
            let none = if wanted == 0.0 {
                0.0
            } else {
                f64::NEG_INFINITY
            };
            let shown = process["figures"]["displays"].as_f64().unwrap_or(none);
            if shown != wanted {
                found.push(format!(
                    "the bots saw {shown:.0} displays of figures instead of {wanted:.0}"
                ));
            }
            let read = low(&process["content"]["ticks"]);
            let ticks = high(&process["ticks"]["ticks"]);
            if read < ticks * CONTENT_TICKS {
                found.push(format!(
                    "the content time of {read:.0} of {ticks:.0} ticks was read"
                ));
            }
        }
    }
    let mut servers = 0;
    for process in record["processes"].as_array().into_iter().flatten() {
        let name = process["name"].as_str().unwrap_or("?");
        if process.get("stats_span_s").is_some_and(Value::is_null) {
            found.push(format!("the counters of {name} have no time span"));
        }
        let Some(rate) = process.get("ticks_per_second") else {
            continue;
        };
        servers += 1;
        match rate.as_f64() {
            Some(rate) if rate >= TICK_RATE || broke => {}
            Some(rate) => found.push(format!("{name} ran {rate:.1} ticks per second")),
            None => found.push(format!("{name} reported no tick rate")),
        }
    }
    if servers == 0 {
        found.push("no server reported a tick rate".into());
    }
    let skipped = high(&actions["skipped_ticks"]);
    let ticks = low(&actions["ticks"]).max(0.0);
    if skipped > (ticks + skipped) * SKIPPED {
        found.push(format!(
            "the driver was too slow for {skipped:.0} of {:.0} bot ticks",
            ticks + skipped
        ));
    }
    let cores = high(&record["driver"]["cores"]);
    let threads = low(&record["driver"]["threads"]).min(low(&record["machine"]["threads"]));
    if cores > threads * DRIVER_BUSY {
        found.push(format!(
            "the driver used {cores:.1} cores, which nears its {threads:.0} threads"
        ));
    }
    found
}

/// Why a record cannot be compared, in one line.
pub(crate) fn incomplete(record: &Value) -> Option<String> {
    let faults = faults(record);
    (!faults.is_empty()).then(|| {
        format!(
            "{} with {} bots, round {}: {}",
            record["scenario"].as_str().unwrap_or("?"),
            record["bots"],
            record["round"],
            faults.join("; ")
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
    } else if middle > 0.0 && high.is_finite() {
        (high - low) / middle
    } else {
        // Mostly zero with outliers, or above a histogram: no relative
        // statement is possible.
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

/// Records whose numbers count.
fn usable(records: &[Value]) -> Vec<Value> {
    records
        .iter()
        .filter(|record| faults(record).is_empty())
        .cloned()
        .collect()
}

/// Rounds behind each scenario and bot count.
fn rounds(records: &[Value]) -> BTreeMap<(String, u64), usize> {
    let mut rounds = BTreeMap::new();
    for record in records {
        let scenario = record["scenario"].as_str().unwrap_or("?").to_owned();
        let bots = record["bots"].as_u64().unwrap_or(0);
        *rounds.entry((scenario, bots)).or_default() += 1;
    }
    rounds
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

/// The one machine all records come from.
pub(crate) fn machine(records: &[Value]) -> Result<&Value> {
    shared(records, "machine")
}

/// The CPU sets of the measured processes and of the bots.
const CPU_SETS: [&str; 2] = ["server_cpus", "bot_cpus"];

fn cpus(settings: &Value) -> [&Value; 2] {
    CPU_SETS.map(|field| &settings[field])
}

/// The settings without the CPUs: what the bots did and for how long.
fn load(settings: &Value) -> Value {
    let mut load = settings.clone();
    if let Some(fields) = load.as_object_mut() {
        fields.retain(|field, _| !CPU_SETS.contains(&field.as_str()));
    }
    load
}

/// `name value` for each field of an object.
fn fields(about: &Value) -> String {
    let fields: Vec<String> = about
        .as_object()
        .into_iter()
        .flatten()
        .map(|(field, value)| {
            let value = value.as_str().map_or(value.to_string(), String::from);
            format!("{field} {value}")
        })
        .collect();
    fields.join(", ")
}

/// Every program in the records, by name. Two builds of one program must not end
/// up in one median. Not every scenario runs every program.
fn software(records: &[Value]) -> Result<BTreeMap<&str, &Value>> {
    let mut found = BTreeMap::new();
    for record in records {
        for (name, about) in record["software"].as_object().into_iter().flatten() {
            let first = *found.entry(name.as_str()).or_insert(about);
            ensure!(
                first == about,
                "the results mix different builds of {name}: {first} and {about}"
            );
        }
    }
    Ok(found)
}

impl Baseline {
    pub(crate) fn from_records(records: &[Value]) -> Result<Self> {
        if let Some(reason) = records.iter().find_map(incomplete) {
            bail!("a baseline needs complete runs: {reason}");
        }
        let counted = rounds(records);
        let rounds = counted.values().copied().max().context("no results")?;
        for ((scenario, bots), count) in counted {
            ensure!(
                count == rounds && count >= LEAST_ROUNDS,
                "a baseline needs the same number of rounds everywhere, and at least {LEAST_ROUNDS}: \
                 {scenario} with {bots} bots has {count}, others have {rounds}"
            );
        }
        let mut metrics = Vec::new();
        for (key, (class, runs)) in samples(records)? {
            let all: Vec<f64> = runs.values().flatten().copied().collect();
            let spread = spread(&all);
            ensure!(
                median(&all).is_finite(),
                "{key} is above the last bound of its histogram and gives no baseline"
            );
            ensure!(
                spread <= REPRODUCIBLE || !REQUIRED.contains(&key.metric.as_str()),
                "{key} spread by {:.0} % and could not be gated: measure again on a quiet machine",
                spread * 100.0
            );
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
            software: serde_json::to_value(software(records)?)?,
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

    /// Classes a run can be held to: timing only from equal hardware and the
    /// same CPUs of it.
    pub(crate) fn classes(&self, records: &[Value]) -> Result<Vec<Class>> {
        let (machine, settings) = (machine(records)?, shared(records, "settings")?);
        let same = ["cpu", "threads", "os", "arch"]
            .iter()
            .all(|field| self.machine[*field] == machine[*field])
            && cpus(settings) == cpus(&self.settings);
        Ok(Class::ALL
            .into_iter()
            .filter(|class| same || *class != Class::Timing)
            .collect())
    }
}

/// Outcome of a check. Empty `failures` means the run passed.
#[derive(Debug, Default)]
pub(crate) struct Check {
    pub(crate) compared: usize,
    pub(crate) ungated: usize,
    /// Largest tolerance of a compared metric: what the check cannot see.
    pub(crate) widest: Option<(f64, Key)>,
    pub(crate) failures: Vec<String>,
    /// Memory and timing that fell by more than the tolerance: worth a new
    /// baseline. Work that fell is a failure, because less work is no gain.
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
        software(records)?;
        machine(records)?;
        let settings = shared(records, "settings")?;
        ensure!(
            load(settings) == load(&baseline.settings),
            "the run used other settings than the baseline:\n  run      {settings}\n  baseline {}",
            baseline.settings
        );
        ensure!(
            !classes.contains(&Class::Timing) || cpus(settings) == cpus(&baseline.settings),
            "timing needs the CPU sets of the baseline: run {:?}, baseline {:?}",
            cpus(settings),
            cpus(&baseline.settings)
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
    // Refused records are failures above. Their numbers prove nothing.
    let samples = samples(&usable(records))?;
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
        if outcome
            .widest
            .as_ref()
            .is_none_or(|(widest, _)| metric.tolerance > *widest)
        {
            outcome.widest = Some((metric.tolerance, key.clone()));
        }
        let all: Vec<f64> = runs.values().flatten().copied().collect();
        let value = median(&all);
        let room = metric.median * metric.tolerance + slack(&key.metric);
        let line = || {
            format!(
                "{key}: {}, baseline {:.3} ({:+.1} %, tolerance {:.1} %)",
                number(value, 3),
                metric.median,
                (value / metric.median - 1.0) * 100.0,
                metric.tolerance * 100.0
            )
        };
        if value > metric.median + room {
            outcome.failures.push(line());
        } else if value < metric.median - room {
            if metric.class == Class::Work {
                outcome.failures.push(format!(
                    "{}: the load or the output changed, record a new baseline if intended",
                    line()
                ));
            } else {
                outcome.improved.push(line());
            }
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
        let _ = write!(text, "{verdict}: {} problems", self.failures.len());
        if let Some((tolerance, key)) = &self.widest {
            let _ = write!(
                text,
                ", widest tolerance {:.1} % ({key})",
                tolerance * 100.0
            );
        }
        text.push('\n');
        text
    }
}

/// A value for people. An infinite one is above its histogram.
fn number(value: f64, digits: usize) -> String {
    if value.is_finite() {
        format!("{value:.digits$}")
    } else {
        "above".into()
    }
}

/// Median and range of one metric, for tables.
fn cell(samples: &Samples, key: &Key, digits: usize) -> Option<String> {
    let all: Vec<f64> = samples.get(key)?.1.values().flatten().copied().collect();
    let low = all.iter().copied().fold(f64::INFINITY, f64::min);
    let high = all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let middle = median(&all);
    Some(if all.len() == 1 {
        number(middle, digits)
    } else {
        let [middle, low, high] = [middle, low, high].map(|value| number(value, digits));
        format!("{middle} ({low}–{high})")
    })
}

/// What the bots did, over all rounds: sums of the actions, and the worst value
/// of everything that must stay small.
fn load_table(records: &[Value]) -> String {
    let mut rows: BTreeMap<(&str, u64), Vec<&Value>> = BTreeMap::new();
    for record in records {
        let scenario = record["scenario"].as_str().unwrap_or("?");
        let bots = record["bots"].as_u64().unwrap_or(0);
        rows.entry((scenario, bots)).or_default().push(record);
    }
    let mut text = String::from(
        "What the bots did, summed over all rounds including refused ones, and what the load should give:\n\n\
         | Scenario | Bots | Moves | Attacks | Edits done (sent) | Switches (failed) | Deaths | Corrections | Undecoded positions | Undecoded packets | Lowest ticks/s | Skipped bot ticks | Driver cores, most |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    for ((scenario, bots), records) in rows {
        let sum = |value: &dyn Fn(&Value) -> Option<f64>| -> f64 {
            records.iter().filter_map(|record| value(record)).sum()
        };
        let action = |name: &str| sum(&|record| record["actions"][name].as_f64());
        let expected = |name: &str| sum(&|record| record["expected"][name]["mean"].as_f64());
        let top = |field: &str| sum(&|record| record[field].as_f64());
        let share = |part: f64, whole: f64| part / whole.max(1.0) * 100.0;
        let slowest = records
            .iter()
            .flat_map(|record| record["processes"].as_array().into_iter().flatten())
            .filter_map(|process| process.get("ticks_per_second"))
            .map(|rate| rate.as_f64().unwrap_or(0.0))
            .fold(f64::INFINITY, f64::min);
        let busiest = records
            .iter()
            .filter_map(|record| record["driver"]["cores"].as_f64())
            .fold(0.0, f64::max);
        let mut unread: BTreeMap<&str, f64> = BTreeMap::new();
        for record in &records {
            for (kind, count) in record["undecoded_kinds"].as_object().into_iter().flatten() {
                *unread.entry(kind).or_default() += count.as_f64().unwrap_or(0.0);
            }
        }
        let unread = if unread.is_empty() {
            String::new()
        } else {
            format!(" ({})", kinds(unread))
        };
        let _ = writeln!(
            text,
            "| {scenario} | {bots} | {:.0} of {:.0} | {:.0} of {:.0} | {:.0} of {:.0} ({:.0}) | {:.0} of {:.0} ({:.0}) | {:.0} | {:.0} | {:.0} | {:.3} %{unread} | {slowest:.1} | {:.2} % | {busiest:.2} |",
            action("moves"),
            expected("moves"),
            action("attacks"),
            expected("attacks"),
            action("edits_done"),
            expected("edits_done"),
            action("edits"),
            action("switches"),
            expected("switches"),
            action("switch_failures"),
            action("deaths"),
            action("corrections"),
            top("undecoded_positions"),
            share(action("undecoded"), action("packets")),
            share(
                action("skipped_ticks"),
                action("ticks") + action("skipped_ticks")
            ),
        );
    }
    text.push('\n');
    text
}

/// Markdown tables of a run: processes, then traffic, then how far each
/// metric spread.
/// What a whole network needed, and which target broke first.
fn host_tables(records: &[Value]) -> String {
    let hosts: Vec<&Value> = records
        .iter()
        .filter(|record| record["host"].is_object())
        .collect();
    if hosts.is_empty() {
        return String::new();
    }
    let mut text = String::from(
        "| Round | Bots in arenas, queue, lobby, survival | All processes MiB | Cores | Lowest ticks/s | Most late ticks | First broken target |\n\
         |---|---|---|---|---|---|---|\n",
    );
    let mut idle = BTreeMap::new();
    for record in hosts {
        let host = &record["host"];
        let places =
            ["arenas", "queue", "lobby", "survival"].map(|place| host["bots"][place].to_string());
        let servers = || {
            record["processes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|process| process["reported_ticks"].is_object())
        };
        let worst = |field: &str| {
            servers()
                .filter_map(|server| server["reported_ticks"][field].as_f64())
                .fold(f64::NAN, f64::max)
        };
        let slowest = servers()
            .filter_map(|server| server["ticks_per_second"].as_f64())
            .fold(f64::NAN, f64::min);
        let value = |field: &str| host[field].as_f64().unwrap_or(f64::NAN);
        let _ = writeln!(
            text,
            "| {} | {} | {:.0} | {:.2} | {slowest:.1} | {:.2} % | {} |",
            record["round"],
            places.join(", "),
            value("total_rss_mib"),
            value("total_cores"),
            worst("missed_share") * 100.0,
            host["broke"].as_str().unwrap_or("none"),
        );
        let processes: Vec<String> = host["idle"]["processes"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(name, mib)| format!("{name} {:.0}", mib.as_f64().unwrap_or(f64::NAN)))
            .collect();
        idle.insert(
            record["round"].as_u64(),
            format!(
                "{:.0} MiB after {} s ({}), target below 256 MiB",
                host["idle"]["total_mib"].as_f64().unwrap_or(f64::NAN),
                host["idle"]["seconds"],
                processes.join(", ")
            ),
        );
    }
    text.push('\n');
    for (round, line) in idle {
        let round = round.unwrap_or(0);
        let _ = writeln!(text, "- Without game servers, round {round}: {line}.");
    }
    text.push('\n');
    text
}

pub(crate) fn summary(all: &[Value]) -> Result<String> {
    let records = &usable(all)[..];
    let samples = samples(records)?;
    let rounds = rounds(records);
    let measured = software(records)?;
    let mut rows: Vec<(String, u64, String)> = Vec::new();
    for key in samples.keys() {
        let row = (key.scenario.clone(), key.bots, key.process.clone());
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    let table = |text: &mut String, bots_row: bool, columns: &[(&str, &str, usize)]| {
        let _ = write!(text, "| Scenario | Bots | Process | Rounds |");
        for (title, _, _) in columns {
            let _ = write!(text, " {title} |");
        }
        let _ = writeln!(text, "\n|---|---|---|---|{}", "---|".repeat(columns.len()));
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
            let count = rounds.get(&(scenario.clone(), *bots)).unwrap_or(&0);
            let _ = write!(text, "| {scenario} | {bots} | {process} | {count} |");
            for cell in cells {
                let _ = write!(text, " {} |", cell.as_deref().unwrap_or("—"));
            }
            let _ = writeln!(text);
        }
        let _ = writeln!(text);
    };
    let mut text = String::new();
    let refused: Vec<String> = all.iter().filter_map(incomplete).collect();
    if !refused.is_empty() {
        let _ = writeln!(
            text,
            "**{} of {} records are refused** and not in the medians below:\n",
            refused.len(),
            all.len()
        );
        for reason in refused {
            let _ = writeln!(text, "- {reason}");
        }
        text.push('\n');
    }
    for record in records {
        let explained = &record["undecoded_explained"];
        let Some(kinds) = explained["kinds"].as_array() else {
            continue;
        };
        if undecoded_share(record) <= UNDECODED {
            continue;
        }
        let kinds: Vec<&str> = kinds.iter().filter_map(Value::as_str).collect();
        let _ = writeln!(
            text,
            "- {} with {} bots, round {}, did not name its undecoded packets ({:.1} %). It counts \
             because a later run of the same programs found only kinds that no bot acts on \
             ({:.1} %): {}.",
            record["scenario"].as_str().unwrap_or("?"),
            record["bots"],
            record["round"],
            undecoded_share(record) * 100.0,
            explained["share"].as_f64().unwrap_or(f64::NAN) * 100.0,
            kinds.join(", ")
        );
    }
    if !all.is_empty() {
        let _ = writeln!(text, "- Machine: {}", fields(machine(all)?));
    }
    for (name, about) in measured {
        let _ = writeln!(text, "- {name}: {}", fields(about));
    }
    if records
        .iter()
        .any(|record| !record["software"]["paper"].is_null())
    {
        let _ = writeln!(
            text,
            "\nPaper's and Velocity's memory is mostly the heap chosen for them, which they touch at the start."
        );
    }
    if !records.is_empty() {
        let settings = shared(records, "settings")?;
        if let [Some(server), Some(bots)] = cpus(settings).map(Value::as_str) {
            let _ = writeln!(
                text,
                "- The measured processes ran on CPUs {server}, the bots on CPUs {bots}."
            );
        }
        if let Some(distance) = settings["view_distance"].as_u64() {
            let _ = writeln!(
                text,
                "\nView and simulation distance {distance} in atoll, atoll-proxy, paper and velocity. The distros use their own."
            );
        }
        text.push('\n');
    }
    text.push_str("Median (min–max) over the rounds in the table.\n\n");
    let above = records
        .iter()
        .flat_map(|record| record["processes"].as_array().into_iter().flatten())
        .flat_map(|process| [&process["ticks"], &process["content"]])
        .filter_map(|histogram| histogram["above_ms"].as_f64())
        .fold(0.0, f64::max);
    if above > 0.0 {
        let _ = writeln!(
            text,
            "`above` stands for longer than {above:.0} ms, the last bound of the histogram.\n"
        );
    }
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
    if samples.keys().any(|key| key.metric == "displays") {
        text.push_str(
            "Content is the work of figures, scenes and content commands inside a tick. \
             The budget is a p95 below 5 ms.\n\n",
        );
        table(
            &mut text,
            false,
            &[
                ("Content p50 ms", "content_p50_ms", 2),
                ("Content p95 ms", "content_p95_ms", 2),
                ("Content p99 ms", "content_p99_ms", 2),
                ("Active displays", "displays", 0),
                (
                    "Updates per display and second",
                    "updates_per_display_second",
                    1,
                ),
                (
                    "Figure packets per player-second",
                    "figure_packets_per_ps",
                    1,
                ),
            ],
        );
    }
    text.push_str(&host_tables(records));
    text.push_str(&load_table(all));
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
    use super::*;
    use crate::record::sample::record;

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
        assert_eq!(cpu.class, Class::Timing);
        assert!((cpu.median - 2.1).abs() < 1e-9);
        assert!(cpu.run_medians.iter().all(|m| (m - 2.1).abs() < 1e-9));
        assert!((cpu.tolerance - 0.2 / 2.1 * RESERVE).abs() < 1e-9);
        // A steady counter keeps the floor of its class.
        let packets = find(&mut baseline, "packets_per_ps")?;
        assert_eq!((packets.median, packets.tolerance), (100.0, 0.05));
        // About 4.0 to 4.8 is within a third, so even p99 is gated here.
        assert!(find(&mut baseline, "tick_p99_ms")?.gated);
        Ok(())
    }

    #[test]
    fn metrics_that_do_not_reproduce_are_reported_but_not_gated() -> Result<()> {
        let mut records = runs();
        records.push(record("b", 2, 2.5, 30_000));
        let mut baseline = Baseline::from_records(&records)?;
        assert!(!find(&mut baseline, "tick_p99_ms")?.gated);
        let mut worse = [record("c", 1, 2.2, 30_000)];
        worse[0]["processes"][0]["ticks"]["p99_ms"] = json!(40.0);
        let outcome = check(&baseline, &worse, &Class::ALL, &expected())?;
        assert!(outcome.failures.is_empty() && outcome.ungated >= 2);
        Ok(())
    }

    #[test]
    fn a_tick_above_the_histogram_is_never_a_number() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let stalled = |record: &mut Value| {
            record["processes"][0]["ticks"]["p99_ms"] = Value::Null;
            record["processes"][0]["ticks"]["above_ms"] = json!(1950.0);
        };
        let mut one = runs();
        stalled(&mut one[0]);
        let text = summary(&one)?;
        assert!(text.contains("–above)"), "{text}");
        assert!(text.contains("longer than 1950 ms"), "{text}");
        let mut most = runs();
        most.iter_mut().take(2).for_each(stalled);
        assert!(Baseline::from_records(&most).is_err());
        let outcome = check(&baseline, &most, &Class::ALL, &expected())?;
        assert!(
            outcome.failures[0].contains("tick_p99_ms: above"),
            "{:?}",
            outcome.failures
        );
        Ok(())
    }

    #[test]
    fn an_unchanged_run_passes_and_a_stricter_number_fails() -> Result<()> {
        let mut baseline = Baseline::from_records(&runs())?;
        let outcome = check(&baseline, &runs(), &Class::ALL, &expected())?;
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        let report = outcome.report(&Class::ALL);
        assert!(
            report.contains("PASSED: 0 problems, widest tolerance"),
            "{report}"
        );
        assert!(
            report.contains("% (lobby 20 server tick_p99_ms)"),
            "{report}"
        );
        find(&mut baseline, "packets_per_ps")?.median = 50.0;
        let outcome = check(&baseline, &runs(), &Class::ALL, &expected())?;
        assert_eq!(outcome.failures.len(), 1);
        assert!(outcome.failures[0].starts_with("lobby 20 bots packets_per_ps"));
        assert!(outcome.report(&Class::ALL).contains("FAILED: 1 problems"));
        Ok(())
    }

    #[test]
    fn lower_timing_is_reported_and_less_work_fails() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let faster = [record("c", 1, 1.0, 30_000)];
        let outcome = check(&baseline, &faster, &Class::ALL, &expected())?;
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        assert!(!outcome.improved.is_empty());
        // Half of the packets are missing: the bots were sent less.
        let less = [record("c", 1, 1.0, 15_000)];
        let outcome = check(&baseline, &less, &Class::ALL, &expected())?;
        assert_eq!(outcome.failures.len(), 1, "{:?}", outcome.failures);
        assert!(outcome.failures[0].starts_with("lobby 20 bots packets_per_ps"));
        assert!(outcome.failures[0].contains("the load or the output changed"));
        Ok(())
    }

    #[test]
    fn lost_bots_missing_results_and_other_settings_never_pass() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let mut kicked = record("c", 1, 2.0, 30_000);
        kicked["connected_min"] = json!(19);
        let outcome = check(&baseline, &[kicked.clone()], &Class::ALL, &expected())?;
        assert!(outcome.failures[0].contains("at least 19 online"));
        let mut with_one_kicked = runs();
        with_one_kicked[1] = kicked;
        assert!(Baseline::from_records(&with_one_kicked).is_err());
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

    /// A quarter of the packets were movements that the bots cannot read.
    fn half_read() -> Value {
        let mut record = record("a", 1, 2.0, 30_000);
        record["actions"]["undecoded"] = json!(7500);
        record["undecoded_kinds"] = json!({"move_entity_pos": 7000, "entity_position_sync": 500});
        record["session_undecoded_kinds"] = record["undecoded_kinds"].clone();
        record
    }

    /// The same as an older driver wrote it.
    fn unnamed() -> Value {
        let mut record = half_read();
        if let Some(fields) = record.as_object_mut() {
            fields.retain(|field, _| !field.ends_with("undecoded_kinds"));
        }
        record
    }

    #[test]
    fn unread_movement_of_others_is_reported_and_not_refused() -> Result<()> {
        let record = half_read();
        assert_eq!(faults(&record), [""; 0]);
        let text = summary(&[record])?;
        assert!(text.contains("25.000 % (move_entity_pos 7000, entity_position_sync 500)"));
        Ok(())
    }

    #[test]
    fn only_a_later_run_of_the_same_programs_explains_a_record_without_kinds() -> Result<()> {
        let judge = |later: Value| {
            let mut records = [unnamed()];
            explain(&mut records, &[later]);
            records
        };
        let refused = ["7500 of 30000 play packets did not decode"];
        assert_eq!(faults(&unnamed()), refused);
        let accepted = judge(half_read());
        assert_eq!(faults(&accepted[0]), [""; 0]);
        let text = summary(&accepted)?;
        assert!(text.contains("no bot acts on (25.0 %): entity_position_sync, move_entity_pos."));
        // Another scenario or program, a needed packet, or far fewer of them.
        let cases = [
            ("/scenario", json!("paper")),
            ("/software/atoll/version", json!("another")),
            ("/session_undecoded_kinds/ping", json!(1)),
            ("/actions/undecoded", json!(300)),
        ];
        for (field, value) in cases {
            let mut later = half_read();
            if let Some(place) = later.pointer_mut(field) {
                *place = value;
            } else {
                later["session_undecoded_kinds"]["ping"] = value;
            }
            assert_eq!(faults(&judge(later)[0]), refused, "{field}");
        }
        Ok(())
    }

    #[test]
    fn a_proxy_without_its_stats_file_is_refused() {
        assert_eq!(faults(&crate::record::sample::proxied()), [""; 0]);
        assert_eq!(
            faults(&crate::record::sample::behind_proxy(false)),
            ["the counters of proxy have no time span"]
        );
    }

    /// Every rule on its own: the record is good except for one value.
    #[test]
    fn each_broken_rule_refuses_the_record() {
        let good = || record("a", 1, 2.0, 30_000);
        assert_eq!(faults(&good()), Vec::<String>::new());
        type Broken = (&'static str, Value, &'static str);
        let cases: Vec<Broken> = vec![
            ("/clock_step_ms", json!(-101.0), "clock moved by -101 ms"),
            ("/clock_rate_error", json!(-0.0833), "clock ran -8.33 % off"),
            ("/clock_rate_error", Value::Null, "off the hardware clock"),
            (
                "/software/atoll/version",
                Value::Null,
                "version of atoll is unknown",
            ),
            ("/software", json!({}), "does not say what was measured"),
            ("/connected_min", json!(19), "at least 19 online"),
            ("/failed_joins", json!(1), "1 failed joins"),
            ("/disconnects", json!(1), "1 lost connections"),
            (
                "/undecoded_positions",
                json!(1),
                "1 positions from the server did not decode",
            ),
            ("/actions/moves", json!(1500), "1500 moves"),
            ("/actions/attacks", json!(100), "100 attacks"),
            ("/actions/edits_done", json!(0), "0 edits_done"),
            ("/actions/switches", json!(5), "5 switches"),
            (
                "/actions/corrections",
                json!(200),
                "200 position corrections",
            ),
            ("/session_switch_failures", json!(4), "4 failed and"),
            (
                "/session_undecoded_kinds",
                json!({"keep_alive": 1, "rotate_head": 9}),
                "act on did not decode: keep_alive 1",
            ),
            (
                "/processes/0/ticks_per_second",
                json!(19.4),
                "server ran 19.4 ticks",
            ),
            (
                "/processes/0/ticks_per_second",
                Value::Null,
                "server reported no tick rate",
            ),
            (
                "/processes/0/stats_span_s",
                Value::Null,
                "counters of server have no time span",
            ),
            ("/actions/skipped_ticks", json!(200), "too slow for 200"),
            ("/driver/cores", json!(3.3), "the driver used 3.3 cores"),
        ];
        for (field, value, reason) in cases {
            let mut bad = good();
            let Some(place) = bad.pointer_mut(field) else {
                panic!("a record has no {field}");
            };
            *place = value;
            let faults = faults(&bad);
            assert_eq!(faults.len(), 1, "{field}: {faults:?}");
            assert!(faults[0].contains(reason), "{field}: {faults:?}");
        }
    }

    #[test]
    fn refused_and_failed_rounds_are_listed_and_not_counted() -> Result<()> {
        let mut records = runs();
        let mut cheap = record("b", 2, 0.5, 30_000);
        cheap["connected_min"] = json!(10);
        records.push(cheap);
        let step = crate::record::Step {
            scenario: "lobby",
            bots: 20,
            round: 3,
            join_seconds: 0.0,
        };
        let failed = |why: &str| {
            let (machine, settings) = (records[0]["machine"].clone(), json!({"warmup_s": 10}));
            crate::record::failure("b", machine, settings, &step, why)
        };
        let private = failed("starting /home/somebody/paper");
        assert!(!private.to_string().contains("somebody"));
        let lost = failed("nothing listens on port 21801 after 60s");
        records.push(lost);
        let text = summary(&records)?;
        assert!(text.starts_with("**2 of 5 records are refused**"), "{text}");
        assert!(text.contains("- lobby with 20 bots, round 2: at least 10 online"));
        assert!(text.contains("round 3: the session failed: nothing listens on port 21801"));
        assert!(text.contains("| 3 | 80 (80–80) | 100 (100–100) | 2.10 (2.00–2.20)"));
        assert!(Baseline::from_records(&records).is_err());
        Ok(())
    }

    #[test]
    fn a_baseline_without_a_cpu_gate_is_refused() {
        let mut records = runs();
        records.push(record("b", 2, 4.0, 30_000));
        let error = Baseline::from_records(&records).map(|_| ()).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("cpu_ms_per_player_second spread by"),
            "{text}"
        );
    }

    #[test]
    fn a_baseline_without_a_gate_for_the_output_is_refused() {
        for (field, metric) in [("packets", PACKETS), ("wire_bytes", BYTES)] {
            let mut records = runs();
            // Fewer by more than a third of the median.
            records[1]["bots_read"][field] = json!(5_000);
            let error = Baseline::from_records(&records).map(|_| ()).unwrap_err();
            let text = error.to_string();
            assert!(text.contains(&format!("{metric} spread by")), "{text}");
        }
    }

    #[test]
    fn two_builds_are_never_combined() -> Result<()> {
        let mut records = runs();
        records[1]["software"]["atoll"]["binary"] = json!("ee11");
        assert!(summary(&records).is_err());
        assert!(Baseline::from_records(&records).is_err());
        // A check holds a new build against the old one, that is its purpose.
        let mut new = record("c", 1, 2.0, 30_000);
        new["software"]["atoll"]["version"] = json!("ba9876543210");
        let baseline = Baseline::from_records(&runs())?;
        let outcome = check(&baseline, &[new], &Class::ALL, &expected())?;
        assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
        // Scenarios with other programs share a table.
        let mut paper = record("a", 1, 2.0, 30_000);
        paper["scenario"] = json!("paper");
        paper["software"] = json!({"paper": {"version": "26.4.1-80", "heap": "2G"}});
        let mut both = runs();
        both.push(paper.clone());
        assert!(summary(&both)?.contains("heap 2G"));
        paper["software"]["paper"]["heap"] = json!("1G");
        both.push(paper);
        assert!(summary(&both).is_err());
        Ok(())
    }

    #[test]
    fn a_baseline_needs_enough_and_equal_rounds() -> Result<()> {
        assert!(Baseline::from_records(&runs()[..2]).is_err());
        let mut records = runs();
        let mut other = record("a", 1, 2.0, 30_000);
        other["scenario"] = json!("arena");
        records.extend([other.clone(), other.clone()]);
        assert!(Baseline::from_records(&records).is_err());
        records.push(other);
        assert_eq!(Baseline::from_records(&records)?.rounds, 3);
        Ok(())
    }

    #[test]
    fn timing_is_only_gated_on_the_same_hardware() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        assert_eq!(baseline.classes(&runs())?, Class::ALL);
        let other = json!({"cpu": "Other", "threads": 4, "os": "linux", "arch": "x86_64"});
        // The records say where they were measured, not the reader.
        let mut elsewhere = runs();
        for record in &mut elsewhere {
            record["machine"] = other.clone();
        }
        let classes = baseline.classes(&elsewhere)?;
        assert_eq!(classes, [Class::Work, Class::Memory]);
        assert!(summary(&elsewhere)?.contains("cpu Other"));
        // Two machines never share a table, a check or a baseline.
        elsewhere[0]["machine"] = baseline.machine.clone();
        assert!(machine(&elsewhere).is_err() && summary(&elsewhere).is_err());
        assert!(check(&baseline, &elsewhere, &classes, &expected()).is_err());
        assert!(Baseline::from_records(&elsewhere).is_err());
        Ok(())
    }

    #[test]
    fn timing_is_only_gated_on_the_same_cpus() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let mut pinned = runs();
        for record in &mut pinned {
            record["settings"]["server_cpus"] = json!("0-3");
            record["settings"]["bot_cpus"] = json!("8-15");
        }
        let classes = baseline.classes(&pinned)?;
        assert_eq!(classes, [Class::Work, Class::Memory]);
        check(&baseline, &pinned, &classes, &expected())?;
        assert!(check(&baseline, &pinned, &Class::ALL, &expected()).is_err());
        assert!(summary(&pinned)?.contains("ran on CPUs 0-3, the bots on CPUs 8-15"));
        Ok(())
    }

    #[test]
    fn the_baseline_file_round_trips_and_rejects_other_schemas() -> Result<()> {
        let baseline = Baseline::from_records(&runs())?;
        let text = serde_json::to_string_pretty(&baseline)?;
        assert_eq!(Baseline::parse(&text)?, baseline);
        let newer = text.replacen("\"schema\": 2", "\"schema\": 3", 1);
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
            // Unlike `eprintln`, this is shown for a passing test too.
            std::io::Write::write_all(
                &mut std::io::stderr(),
                b"SKIPPED: there is no committed baseline yet, so nothing was checked\n",
            )?;
            return Ok(());
        }
        let baseline = Baseline::parse(&std::fs::read_to_string(path)?)?;
        assert_eq!(uncovered(&baseline), Vec::<String>::new());
        Ok(())
    }

    /// Scenarios and classes of the suite that a baseline does not gate.
    fn uncovered(baseline: &Baseline) -> Vec<String> {
        let mut missing = Vec::new();
        for scenario in crate::suite::DISTROS {
            for class in Class::ALL {
                let gated = baseline.metrics.iter().any(|m| {
                    m.key.scenario == scenario && m.key.bots == 20 && m.class == class && m.gated
                });
                if !gated {
                    missing.push(format!("{scenario} {class:?}"));
                }
            }
        }
        missing
    }

    #[test]
    fn a_baseline_that_misses_a_scenario_is_noticed() -> Result<()> {
        let suite = |scenarios: &[&str]| {
            let records: Vec<Value> = scenarios
                .iter()
                .flat_map(|scenario| {
                    runs().into_iter().map(move |mut record| {
                        record["scenario"] = json!(scenario);
                        record
                    })
                })
                .collect();
            Baseline::from_records(&records)
        };
        assert!(uncovered(&suite(&crate::suite::DISTROS)?).is_empty());
        let short = suite(&crate::suite::DISTROS[1..])?;
        assert_eq!(
            uncovered(&short),
            ["lobby Work", "lobby Memory", "lobby Timing"]
        );
        Ok(())
    }

    /// The record comes from the function that writes the real ones, so a field
    /// that is renamed on one side only is missing here.
    #[test]
    fn every_metric_is_found_in_a_written_record() -> Result<()> {
        let record = crate::record::sample::proxied();
        assert_eq!(faults(&record), Vec::<String>::new());
        let found: Vec<(String, f64)> = metrics(&record)?
            .into_iter()
            .map(|(key, _, value)| (format!("{} {}", key.process, key.metric), value))
            .collect();
        for name in [
            "server idle_rss_mib",
            "server rss_mib",
            "server idle_cores",
            "server cpu_ms_per_player_second",
            "server tick_p50_ms",
            "server tick_p95_ms",
            "server tick_p99_ms",
            "server missed_deadlines",
            "proxy cpu_ms_per_player_second",
            "proxy packets_encoded_per_ps",
            "proxy compressions_per_ps",
            "proxy bytes_compressed_per_ps",
            "proxy decompressions_per_ps",
            "proxy socket_writes_per_ps",
            "proxy backend_bytes_in_per_ps",
            "bots packets_per_ps",
            "bots bytes_per_ps",
            "bots inflated_packets_per_ps",
            "bots inflated_bytes_per_ps",
        ] {
            let value = found.iter().find(|(key, _)| key == name);
            assert!(value.is_some(), "{name} is not in the record");
            // 15,000 events over 300 player-seconds.
            if name.starts_with("proxy") && name.ends_with("_per_ps") {
                assert!(
                    value.is_some_and(|(_, n)| (n - 50.0).abs() < 1e-9),
                    "{value:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn figures_that_nobody_saw_refuse_the_record() -> Result<()> {
        let mut record = crate::record::sample::figures(Some(60_000), 60_000);
        assert_eq!(faults(&record), Vec::<String>::new());
        let text = summary(std::slice::from_ref(&record))?;
        // 150 updates of every display in 15 seconds.
        assert!(text.contains("| 60000 | 10.0 | 3.0 |"), "{text}");
        let missing = crate::record::sample::figures(Some(48_000), 60_000);
        let reason = faults(&missing).join("; ");
        assert_eq!(
            reason,
            "the bots saw 48000 displays of figures instead of 60000"
        );
        // Without figures the server reports no number.
        let mut none = crate::record::sample::figures(None, 0);
        assert_eq!(none["processes"][0]["figures"]["displays"], 0.0);
        assert_eq!(faults(&none), Vec::<String>::new());
        none["processes"][0]["figures"]["displays"] = Value::Null;
        assert_eq!(faults(&none), Vec::<String>::new());
        none["expected_displays"] = json!(60_000);
        assert_eq!(faults(&none).len(), 1);
        record["processes"][0]["content"]["ticks"] = json!(200);
        assert!(faults(&record)[0].starts_with("the content time of 200 of 300 ticks"));
        Ok(())
    }

    #[test]
    fn a_broken_target_is_an_answer_and_no_fault() -> Result<()> {
        let mut record = crate::record::sample::record("a", 1, 2.0, 30_000);
        record["scenario"] = json!("host");
        record["processes"][0]["ticks_per_second"] = json!(12.0);
        record["processes"][0]["reported_ticks"] = json!({"missed_share": 0.4});
        record["disconnects"] = json!(1);
        record["host"] = json!({
            "bots": {"arenas": 32, "queue": 2, "lobby": 11, "survival": 5},
            "idle": {"seconds": 300, "total_mib": 201.0, "processes": {"control": 151.0, "node": 50.0}},
            "total_rss_mib": 900.0, "total_cores": 3.5, "broke": null, "limits": [],
        });
        assert_eq!(faults(&record).len(), 2);
        record["host"]["broke"] = json!("ticks per second of bench-lobby");
        assert_eq!(faults(&record), Vec::<String>::new());
        // A step without its fights is no answer, whatever broke.
        let mut idle = record.clone();
        idle["expected"]["attacks"] = json!({"mean": 1000.0, "least": 700.0});
        idle["actions"]["attacks"] = json!(0);
        assert!(faults(&idle)[0].starts_with("0 attacks"));
        // Half of the bots can only do half of the work.
        idle["connected_min"] = json!(10);
        idle["actions"]["attacks"] = json!(360);
        assert_eq!(faults(&idle), Vec::<String>::new());
        let text = summary(std::slice::from_ref(&record))?;
        for part in [
            "| 32, 2, 11, 5 | 900 | 3.50 | 12.0 | 40.00 % | ticks per second of bench-lobby |",
            "round 1: 201 MiB after 300 s (control 151, node 50)",
            "| host | 20 | all processes | 1 | 201 | 900 |",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        Ok(())
    }

    #[test]
    fn a_summary_lists_processes_traffic_and_spread() -> Result<()> {
        let text = summary(&runs())?;
        assert!(
            text.contains(
                "| lobby | 20 | server | 3 | 80 (80–80) | 100 (100–100) | 2.10 (2.00–2.20)"
            )
        );
        assert!(text.contains("| lobby | 20 | bots | 3 | 100 (100–101) |"));
        assert!(text.contains("| cpu_ms_per_player_second | timing |"));
        assert!(
            text.contains("| lobby | 20 | 9000 of 9000 | 1500 of 1500 | 900 of 900 (900) |"),
            "{text}"
        );
        Ok(())
    }
}
