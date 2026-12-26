//! Child processes under test, their OS counters and their stats files.

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use tokio::{
    process::{Child, Command},
    time::{Instant, sleep},
};

/// One measured process.
pub(crate) struct Proc {
    pub(crate) name: String,
    pub(crate) pid: u32,
    pub(crate) stats: Option<PathBuf>,
    pub(crate) rcon: Option<(SocketAddr, String)>,
    /// A game server with ticks, not a proxy.
    pub(crate) server: bool,
    child: Child,
}

/// OS view of a process at one instant.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Usage {
    pub(crate) user: f64,
    pub(crate) system: f64,
    pub(crate) rss_kib: u64,
    /// Highest resident size so far, where the OS reports it.
    pub(crate) peak_kib: Option<u64>,
}

impl Proc {
    pub(crate) fn spawn(
        name: &str,
        program: &Path,
        args: &[String],
        dir: &Path,
        stats: Option<PathBuf>,
    ) -> Result<Self> {
        let log = std::fs::File::create(dir.join(format!("{name}.log")))?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .env("RUST_LOG", "warn");
        if let Some(path) = &stats {
            command.env("ATOLL_STATS_FILE", path);
        }
        let child = crate::cpus::measured(|| command.spawn())?
            .with_context(|| format!("starting {}", program.display()))?;
        let pid = child.id().context("child exited at once")?;
        Ok(Self {
            name: name.into(),
            pid,
            stats,
            rcon: None,
            server: false,
            child,
        })
    }

    /// User and system CPU seconds and resident memory of the process.
    pub(crate) fn usage(&self) -> Result<Usage> {
        usage(self.pid).with_context(|| format!("{} is not running", self.name))
    }

    /// Parse the latest stats file, if this process writes one.
    pub(crate) fn metrics(&self) -> BTreeMap<String, f64> {
        self.stats
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| parse_prometheus(&text))
            .unwrap_or_default()
    }

    /// Ask for a clean stop, then kill after the grace period.
    pub(crate) async fn stop(mut self, grace: Duration) {
        if let Some((addr, password)) = &self.rcon {
            let _ = rcon(*addr, password, "stop");
        } else {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &self.pid.to_string()])
                .status();
        }
        if tokio::time::timeout(grace, self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }

    pub(crate) fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

/// Linux reports CPU time and memory in `/proc`. Its `ps` prints the start time
/// for `stime`, so the BSD columns below mean something else there.
pub(crate) fn usage(pid: u32) -> Result<Usage> {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
        return parse_proc(&stat, &status, clock_ticks());
    }
    let output = std::process::Command::new("ps")
        .args(["-o", "utime=,stime=,rss=", "-p", &pid.to_string()])
        .output()?;
    parse_ps(&String::from_utf8_lossy(&output.stdout))
}

/// This process, which runs the bots.
pub(crate) fn own_usage() -> Result<Usage> {
    usage(std::process::id()).context("reading the driver's own CPU time")
}

/// Kernel clock ticks per second, the unit of the CPU times in `/proc/<pid>/stat`.
fn clock_ticks() -> f64 {
    static TICKS: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *TICKS.get_or_init(|| {
        std::process::Command::new("getconf")
            .arg("CLK_TCK")
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok()?.trim().parse().ok())
            .filter(|ticks| *ticks > 0.0)
            // Every architecture Atoll ships for uses 100.
            .unwrap_or(100.0)
    })
}

/// Read the CPU fields of `/proc/<pid>/stat` and the memory lines of
/// `/proc/<pid>/status`.
fn parse_proc(stat: &str, status: &str, ticks: f64) -> Result<Usage> {
    // The command name is in parentheses and may itself contain spaces and ')'.
    let (_, fields) = stat
        .rsplit_once(')')
        .context("no command name in the stat line")?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    // Field 3 of proc(5), the state, comes first here: utime is 14, stime 15.
    let seconds = |index: usize| -> Result<f64> {
        let field = fields.get(index).context("short stat line")?;
        Ok(field.parse::<u64>()? as f64 / ticks)
    };
    let memory = |key: &str| {
        status.lines().find_map(|line| {
            line.strip_prefix(key)?
                .trim()
                .strip_suffix("kB")?
                .trim()
                .parse::<u64>()
                .ok()
        })
    };
    Ok(Usage {
        user: seconds(11)?,
        system: seconds(12)?,
        // A zombie has no memory lines: the process ended.
        rss_kib: memory("VmRSS:").context("no resident memory in the status file")?,
        peak_kib: memory("VmHWM:"),
    })
}

fn parse_ps(text: &str) -> Result<Usage> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    let [user, system, rss] = fields[..] else {
        bail!("no such process");
    };
    Ok(Usage {
        user: clock(user)?,
        system: clock(system)?,
        rss_kib: rss.parse()?,
        peak_kib: None,
    })
}

/// `ps` prints `[[hh:]mm:]ss.cc`.
fn clock(text: &str) -> Result<f64> {
    let mut seconds = 0.0;
    for part in text.split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>()?;
    }
    Ok(seconds)
}

/// Sample values keyed by name and labels, for example `x_bucket{le="0.5"}`.
pub(crate) fn parse_prometheus(text: &str) -> BTreeMap<String, f64> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let (name, value) = line.rsplit_once(' ')?;
            Some((name.to_owned(), value.parse().ok()?))
        })
        .collect()
}

/// Wait until a TCP listener accepts.
pub(crate) async fn wait_port(port: u16, limit: Duration) -> Result<()> {
    let start = Instant::now();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    while start.elapsed() < limit {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(200)).await;
    }
    bail!("nothing listens on port {port} after {limit:?}")
}

/// Run one console command over Source RCON and return its text, without colour codes.
pub(crate) fn rcon(addr: SocketAddr, password: &str, command: &str) -> Result<String> {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let send = |stream: &mut TcpStream, id: i32, kind: i32, body: &str| -> Result<()> {
        let mut packet = Vec::with_capacity(body.len() + 14);
        packet.extend_from_slice(&(body.len() as i32 + 10).to_le_bytes());
        packet.extend_from_slice(&id.to_le_bytes());
        packet.extend_from_slice(&kind.to_le_bytes());
        packet.extend_from_slice(body.as_bytes());
        packet.extend_from_slice(&[0, 0]);
        stream.write_all(&packet)?;
        Ok(())
    };
    let receive = |stream: &mut TcpStream| -> Result<(i32, String)> {
        let mut word = [0; 4];
        stream.read_exact(&mut word)?;
        let length = i32::from_le_bytes(word);
        if !(10..=1 << 20).contains(&length) {
            bail!("invalid RCON length");
        }
        let mut body = vec![0; length as usize];
        stream.read_exact(&mut body)?;
        let id = i32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        let text = String::from_utf8_lossy(&body[8..body.len() - 2]).into_owned();
        Ok((id, text))
    };
    send(&mut stream, 1, 3, password)?;
    let (id, _) = receive(&mut stream)?;
    if id == -1 {
        bail!("RCON login refused");
    }
    send(&mut stream, 2, 2, command)?;
    let (_, text) = receive(&mut stream)?;
    let mut plain = String::with_capacity(text.len());
    let mut skip = false;
    for c in text.chars() {
        if skip {
            skip = false;
        } else if c == '§' {
            skip = true;
        } else {
            plain.push(c);
        }
    }
    Ok(plain)
}

/// The one-minute average in the answer to Paper's `tps`, for example
/// `TPS from last 1m, 5m, 15m: 20.0, *20.0, 19.8`.
pub(crate) fn tps(report: &str) -> Option<f64> {
    let (_, answer) = report.split_once("TPS from last")?;
    let (spans, values) = answer.split_once(':')?;
    let minute = spans.split(',').position(|span| span.trim() == "1m")?;
    let value = values.split(',').nth(minute)?;
    let value = value.trim().trim_start_matches('*');
    value.parse().ok().filter(|rate: &f64| rate.is_finite())
}

/// Start a sampling profile of `pid` into `file`: macOS `sample`, or `perf` on
/// Linux if it is installed and allowed without root. `Err` says why there is none.
pub(crate) fn profile(pid: u32, seconds: u64, file: &Path) -> Result<std::process::Child> {
    let (pid, seconds) = (pid.to_string(), seconds.to_string());
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("sample");
        command.args([&pid, &seconds, "-mayDie", "-file"]).arg(file);
        command
    } else {
        let mut command = std::process::Command::new("perf");
        command
            .args(["record", "--quiet", "--call-graph", "fp", "-F", "199"])
            .args(["-p", &pid, "-o"])
            .arg(file)
            .args(["--", "sleep", &seconds]);
        command
    };
    command
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("starting {}", command.get_program().to_string_lossy()))
}

/// The hardware a result belongs to. Holds no host, user or path names. Read
/// once, because a process that keeps to some CPUs no longer sees the others.
pub(crate) fn machine() -> serde_json::Value {
    static MACHINE: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    MACHINE.get_or_init(hardware).clone()
}

fn hardware() -> serde_json::Value {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let (cpu, memory_kib) = if cfg!(target_os = "linux") {
        describe(&read("/proc/cpuinfo"), &read("/proc/meminfo"))
    } else {
        let sysctl = |key: &str| {
            std::process::Command::new("sysctl")
                .args(["-n", key])
                .output()
                .ok()
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|text| text.trim().to_owned())
        };
        (
            sysctl("machdep.cpu.brand_string"),
            sysctl("hw.memsize").and_then(|bytes| Some(bytes.parse::<u64>().ok()? / 1024)),
        )
    };
    serde_json::json!({
        "cpu": cpu.unwrap_or_else(|| "unknown".into()),
        "threads": std::thread::available_parallelism().map_or(0, usize::from),
        "memory_gib": memory_kib.map(|kib| (kib as f64 / 1024.0 / 1024.0 * 10.0).round() / 10.0),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    })
}

fn describe(cpuinfo: &str, meminfo: &str) -> (Option<String>, Option<u64>) {
    let cpu = cpuinfo.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name").then(|| value.trim().to_owned())
    });
    let memory = meminfo.lines().find_map(|line| {
        line.strip_prefix("MemTotal:")?
            .trim()
            .strip_suffix("kB")?
            .trim()
            .parse()
            .ok()
    });
    (cpu, memory)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "Name:\tatoll-server\nVmPeak:\t 900000 kB\nVmHWM:\t  131072 kB\nVmRSS:\t   65536 kB\nThreads:\t9\n";

    #[test]
    fn proc_files_give_cpu_seconds_and_memory() -> Result<()> {
        let stat = "4242 (atoll) server (x)) S 1 4242 4242 0 -1 4194304 900 0 3 0 1234 567 0 0 20 0 9 0 88000 921600000 16384 18446744073709551615";
        let usage = parse_proc(stat, STATUS, 100.0)?;
        assert_eq!((usage.user, usage.system), (12.34, 5.67));
        assert_eq!((usage.rss_kib, usage.peak_kib), (65536, Some(131_072)));
        Ok(())
    }

    #[test]
    fn ended_or_truncated_processes_are_errors() {
        let stat = "7 (x) Z 1 7 7 0 -1 0 0 0 0 0 10 20 0 0";
        assert!(parse_proc(stat, "Name:\tx\nState:\tZ (zombie)\n", 100.0).is_err());
        assert!(parse_proc("7 (x) S 1 7", STATUS, 100.0).is_err());
        assert!(parse_proc("", STATUS, 100.0).is_err());
        assert!(parse_ps("").is_err());
    }

    #[test]
    fn paper_reports_its_tick_rate() {
        assert_eq!(
            tps("TPS from last 1m, 5m, 15m: *20.0, 19.9, 18.0\n"),
            Some(20.0)
        );
        assert_eq!(
            tps("TPS from last 5s, 1m, 5m, 15m: 8.3, 19.0, 9, 9"),
            Some(19.0)
        );
        for missing in [
            "",
            "error: RCON login refused",
            "TPS from last 1m: ?",
            "TPS from last 5s: 20.0",
        ] {
            assert_eq!(tps(missing), None, "{missing}");
        }
    }

    #[test]
    fn bsd_ps_columns_still_parse() -> Result<()> {
        let usage = parse_ps("  1:02.50   0:03.25  20480\n")?;
        assert_eq!((usage.user, usage.system), (62.5, 3.25));
        assert_eq!((usage.rss_kib, usage.peak_kib), (20480, None));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_has_readable_usage() -> Result<()> {
        let usage = usage(std::process::id())?;
        assert!(usage.rss_kib > 0 && usage.peak_kib.is_some());
        assert!(clock_ticks() >= 1.0);
        Ok(())
    }

    #[test]
    fn hardware_is_described_without_names() {
        let (cpu, memory) = describe(
            "processor\t: 0\nmodel name\t: Example CPU 12-Core\n",
            "MemTotal:       16384000 kB\nMemFree: 1 kB\n",
        );
        assert_eq!(cpu.as_deref(), Some("Example CPU 12-Core"));
        assert_eq!(memory, Some(16_384_000));
        assert_eq!(describe("", ""), (None, None));
    }
}
