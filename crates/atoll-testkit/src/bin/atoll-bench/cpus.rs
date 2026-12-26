//! Keeps the measured processes and the bots on different CPUs.
//!
//! A thread and a process inherit the CPUs of the thread that starts them. So
//! the driver moves itself to the bots' CPUs before it starts its threads, and
//! starts every measured process from the server's CPUs.

use std::{collections::BTreeSet, fmt::Write as _, sync::OnceLock};

use anyhow::{Context, Result, bail, ensure};

/// Largest number of CPUs in a Linux CPU set.
const MOST: usize = 1024;

/// Where the measured processes and where the bots run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Cpus {
    pub(crate) server: BTreeSet<usize>,
    pub(crate) bots: BTreeSet<usize>,
}

static PLACED: OnceLock<Cpus> = OnceLock::new();

/// Read a list as `taskset` takes it, for example `0-3,8`.
pub(crate) fn parse(text: &str) -> Result<BTreeSet<usize>> {
    let mut cpus = BTreeSet::new();
    for part in text.split(',') {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let number = |text: &str| {
            text.trim()
                .parse::<usize>()
                .ok()
                .filter(|cpu| *cpu < MOST)
                .with_context(|| format!("{part} is no CPU list, use for example 0-3,8"))
        };
        let (first, last) = (number(first)?, number(last)?);
        ensure!(first <= last, "{part} counts down, use for example 0-3");
        cpus.extend(first..=last);
    }
    Ok(cpus)
}

/// The shortest text for a set, so that equal sets look equal in a record.
pub(crate) fn text(cpus: &BTreeSet<usize>) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &cpu in cpus {
        match ranges.last_mut() {
            Some((_, last)) if *last + 1 == cpu => *last = cpu,
            _ => ranges.push((cpu, cpu)),
        }
    }
    let mut text = String::new();
    for (first, last) in ranges {
        let comma = if text.is_empty() { "" } else { "," };
        let _ = if first == last {
            write!(text, "{comma}{first}")
        } else {
            write!(text, "{comma}{first}-{last}")
        };
    }
    text
}

impl Cpus {
    /// Both sets or none: one alone would still let the other side in.
    pub(crate) fn new(server: Option<&str>, bots: Option<&str>) -> Result<Option<Self>> {
        let (server, bots) = match (server, bots) {
            (None, None) => return Ok(None),
            (Some(server), Some(bots)) => (parse(server)?, parse(bots)?),
            _ => bail!("give both --server-cpus and --bot-cpus"),
        };
        let both: BTreeSet<usize> = server.intersection(&bots).copied().collect();
        ensure!(
            both.is_empty(),
            "CPUs {} are in both sets, so the bots would take time from what is measured",
            text(&both)
        );
        Ok(Some(Self { server, bots }))
    }
}

/// Move this thread, and every thread and process it starts, to the bots' CPUs.
/// Call it before anything else runs.
pub(crate) fn place(cpus: &Cpus) -> Result<()> {
    let allowed = allowed()?;
    let missing: BTreeSet<usize> = cpus
        .server
        .union(&cpus.bots)
        .filter(|cpu| !allowed.contains(cpu))
        .copied()
        .collect();
    ensure!(
        missing.is_empty(),
        "this program may not use CPUs {}, only {}",
        text(&missing),
        text(&allowed)
    );
    bind(&cpus.bots)?;
    PLACED.get_or_init(|| cpus.clone());
    Ok(())
}

/// Start a measured process with `start` on the server's CPUs, if they were set.
pub(crate) fn measured<T>(start: impl FnOnce() -> T) -> Result<T> {
    match PLACED.get() {
        Some(cpus) => from(cpus, start),
        None => Ok(start()),
    }
}

fn from<T>(cpus: &Cpus, start: impl FnOnce() -> T) -> Result<T> {
    bind(&cpus.server)?;
    let started = start();
    bind(&cpus.bots)?;
    Ok(started)
}

/// CPUs this thread may use.
#[cfg(target_os = "linux")]
fn allowed() -> Result<BTreeSet<usize>> {
    let set = rustix::thread::sched_getaffinity(None).context("reading the allowed CPUs")?;
    Ok((0..MOST).filter(|cpu| set.is_set(*cpu)).collect())
}

/// Keep this thread and what it starts from now on on `cpus`.
#[cfg(target_os = "linux")]
fn bind(cpus: &BTreeSet<usize>) -> Result<()> {
    let mut set = rustix::thread::CpuSet::new();
    for cpu in cpus {
        set.set(*cpu);
    }
    rustix::thread::sched_setaffinity(None, &set)
        .with_context(|| format!("moving to CPUs {}", text(cpus)))
}

#[cfg(not(target_os = "linux"))]
fn allowed() -> Result<BTreeSet<usize>> {
    bail!("--server-cpus and --bot-cpus need Linux")
}

#[cfg(not(target_os = "linux"))]
fn bind(_: &BTreeSet<usize>) -> Result<()> {
    bail!("--server-cpus and --bot-cpus need Linux")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_like_the_one_of_taskset() -> Result<()> {
        assert_eq!(parse("0-3")?, BTreeSet::from([0, 1, 2, 3]));
        assert_eq!(text(&parse("8,3, 1-2 ,9")?), "1-3,8-9");
        for wrong in ["", "3-1", "a", "1-", "0-1024", "-1"] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
        Ok(())
    }

    #[test]
    fn two_separate_sets_or_none() -> Result<()> {
        assert_eq!(Cpus::new(None, None)?, None);
        assert!(Cpus::new(Some("0-3"), None).is_err());
        assert!(Cpus::new(None, Some("8")).is_err());
        let shared = Cpus::new(Some("0-8"), Some("7-15")).err();
        let reason = shared.context("accepted")?.to_string();
        assert!(reason.starts_with("CPUs 7-8 are in both sets"), "{reason}");
        assert!(Cpus::new(Some("0-3"), Some("8-15"))?.is_some());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_child_starts_on_the_servers_cpus_and_the_driver_stays_on_its_own() -> Result<()> {
        // A thread of its own, because the CPUs of a test thread are shared state.
        let thread = std::thread::spawn(|| -> Result<()> {
            let all = allowed()?;
            let (Some(&first), Some(&last)) = (all.first(), all.last()) else {
                bail!("no CPU");
            };
            if first == last {
                return Ok(());
            }
            let cpus = Cpus {
                server: BTreeSet::from([first]),
                bots: BTreeSet::from([last]),
            };
            let status = || {
                std::process::Command::new("cat")
                    .arg("/proc/self/status")
                    .output()
            };
            let list = |output: std::process::Output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
                    .map(|list| list.trim().to_owned())
                    .unwrap_or_default()
            };
            assert_eq!(list(from(&cpus, status)??), first.to_string());
            assert_eq!(allowed()?, cpus.bots);
            assert_eq!(list(status()?), last.to_string());
            Ok(())
        });
        thread.join().map_err(|_| anyhow::anyhow!("panicked"))?
    }
}
