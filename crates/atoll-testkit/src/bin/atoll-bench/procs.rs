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
    child: Child,
}

/// OS view of a process at one instant.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Usage {
    pub(crate) user: f64,
    pub(crate) system: f64,
    pub(crate) rss_kib: u64,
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
        let child = command
            .spawn()
            .with_context(|| format!("starting {}", program.display()))?;
        let pid = child.id().context("child exited at once")?;
        Ok(Self {
            name: name.into(),
            pid,
            stats,
            rcon: None,
            child,
        })
    }

    /// User and system CPU seconds and resident memory, read with `ps`.
    pub(crate) fn usage(&self) -> Result<Usage> {
        let output = std::process::Command::new("ps")
            .args(["-o", "utime=,stime=,rss=", "-p", &self.pid.to_string()])
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [user, system, rss] = fields[..] else {
            bail!("{} is not running", self.name);
        };
        Ok(Usage {
            user: clock(user)?,
            system: clock(system)?,
            rss_kib: rss.parse()?,
        })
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

/// Record a sampling profile of `pid` with macOS `sample` into `file`.
pub(crate) fn profile(pid: u32, seconds: u64, file: &Path) -> Option<std::process::Child> {
    std::process::Command::new("sample")
        .args([&pid.to_string(), &seconds.to_string(), "-mayDie", "-file"])
        .arg(file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}
