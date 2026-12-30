use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Weak, mpsc};
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::dispatcher::{self, Dispatch};
use tracing_subscriber::filter::{LevelFilter, filter_fn};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::{EnvFilter, fmt};

const QUEUE_CAPACITY: usize = 128;
const MAX_EVENT_BYTES: usize = 64 * 1024;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Presentation of both standard error and the optional log file.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// Human-readable multiline events.
    #[default]
    Pretty,
    /// One short line per event, without its place in the code.
    Plain,
    /// One structured JSON object per line, including the current span.
    Json,
}

/// Process-wide tracing settings. Keep secrets and personal data out of
/// messages, spans and fields. The subscriber suppresses common sensitive
/// field names as a safeguard, but cannot detect them in free text.
#[derive(Default, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ObserveConfig {
    /// Explicit tracing directives. Defaults to `RUST_LOG`, then `info`.
    pub filter: Option<String>,
    /// Defaults to human-readable output.
    pub format: LogFormat,
    /// Dedicated diagnostic file for a copy of the standard error log.
    /// Use an existing parent directory. The file resets on reaching 8 MiB.
    pub log_file: Option<PathBuf>,
}

impl ObserveConfig {
    /// For a person at a terminal. Only what went wrong, a line for each.
    pub fn calm() -> Self {
        Self {
            filter: Some("warn".into()),
            format: LogFormat::Plain,
            log_file: None,
        }
    }
}

/// A tracing setup failure. Filter values and file paths are omitted.
#[derive(Debug, Error)]
pub enum InitError {
    /// The environment or configured directives could not be parsed.
    #[error("invalid tracing filter")]
    InvalidFilter,
    /// The configured log file could not be opened.
    #[error("could not open diagnostic log")]
    OpenFile(#[source] io::Error),
    /// The bounded writer thread could not start.
    #[error("could not start diagnostic writer")]
    Spawn(#[source] io::Error),
    /// Another global tracing subscriber is already installed.
    #[error("global tracing subscriber already installed")]
    AlreadyInstalled,
}

/// Keeps logging active. Dropping this guard allows up to one second for the
/// asynchronous writer to drain. The global subscriber cannot be reinstalled.
#[must_use = "retain the guard for the lifetime of the process"]
pub struct Guard(Result<Worker, InitError>);

impl Guard {
    /// Report any setup error returned by [`init`].
    pub fn status(&self) -> Result<(), &InitError> {
        self.0.as_ref().map(|_| ())
    }

    /// Events lost to a full queue, the 64 KiB size cap, or an output error.
    pub fn dropped_events(&self) -> u64 {
        self.0
            .as_ref()
            .map_or(0, |worker| worker.dropped.load(Relaxed))
    }
}

/// Install process-wide tracing. Inspect [`Guard::status`] to diagnose a
/// disabled guard, or use [`try_init`] to propagate setup errors.
pub fn init(config: ObserveConfig) -> Guard {
    Guard(install(config))
}

/// Install process-wide tracing, returning errors directly to the entry point.
pub fn try_init(config: ObserveConfig) -> Result<Guard, InitError> {
    install(config).map(|worker| Guard(Ok(worker)))
}

fn install(config: ObserveConfig) -> Result<Worker, InitError> {
    let (dispatch, worker) = build(config)?;
    dispatcher::set_global_default(dispatch).map_err(|_| InitError::AlreadyInstalled)?;
    Ok(worker)
}

fn build(config: ObserveConfig) -> Result<(Dispatch, Worker), InitError> {
    let builder = EnvFilter::builder().with_default_directive(LevelFilter::INFO.into());
    let filter = match config.filter {
        Some(directives) => builder
            .parse(directives)
            .map_err(|_| InitError::InvalidFilter)?,
        None => builder.from_env().map_err(|_| InitError::InvalidFilter)?,
    };
    let file = config
        .log_file
        .map(|path| OpenOptions::new().append(true).create(true).open(path))
        .transpose()
        .map_err(InitError::OpenFile)?;
    let (writer, worker) = Worker::start(file)?;
    let subscriber = tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(|metadata| {
            // These libraries can dump frames, headers, peer addresses and
            // client-supplied metadata into free-form messages, even at info.
            // Keep our own transport events, including refusal categories.
            let target = metadata.target().split("::").next().unwrap_or_default();
            !matches!(
                target,
                "rmcp" | "hyper" | "hyper_util" | "h2" | "reqwest" | "tungstenite" | "tower_http"
            ) && metadata
                .fields()
                .iter()
                .all(|field| !sensitive(field.name()))
        }));
    let layer = fmt::layer()
        .with_ansi(false)
        .with_writer(move || writer.clone());
    let dispatch = match config.format {
        LogFormat::Pretty => Dispatch::new(subscriber.with(layer.pretty())),
        LogFormat::Plain => Dispatch::new(subscriber.with(layer.compact().with_target(false))),
        LogFormat::Json => Dispatch::new(subscriber.with(layer.json())),
    };
    Ok((dispatch, worker))
}

fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "account",
        "account_id",
        "actor",
        "actor_id",
        "address",
        "authorization",
        "body",
        "chat",
        "chat_message",
        "cookie",
        "credential",
        "email",
        "input",
        "ip",
        "ip_address",
        "password",
        "payload",
        "peer",
        "peer_addr",
        "player",
        "player_id",
        "player_name",
        "player_ref",
        "secret",
        "session",
        "session_id",
        "session_key",
        "socket_addr",
        "token",
        "user",
        "user_id",
        "username",
        "uuid",
    ]
    .iter()
    .any(|key| {
        lower
            .strip_suffix(key)
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with(['_', '.']))
    })
}

type Sender = mpsc::SyncSender<Vec<u8>>;

#[derive(Clone)]
struct Writer {
    sender: Weak<Sender>,
    dropped: Arc<AtomicU64>,
}

impl Write for Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // tracing-subscriber submits one complete formatted event per write.
        if bytes.len() > MAX_EVENT_BYTES
            || self
                .sender
                .upgrade()
                .is_none_or(|tx| tx.try_send(bytes.to_vec()).is_err())
        {
            self.dropped.fetch_add(1, Relaxed);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Worker {
    // The global subscriber only holds a weak reference. Dropping the last
    // strong reference closes the queue after any in-flight sends complete.
    sender: Option<Arc<Sender>>,
    done: mpsc::Receiver<()>,
    dropped: Arc<AtomicU64>,
}

impl Worker {
    fn start(mut file: Option<File>) -> Result<(Writer, Self), InitError> {
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(QUEUE_CAPACITY);
        let sender = Arc::new(tx);
        let (finished, done) = mpsc::channel();
        let dropped = Arc::new(AtomicU64::default());
        let lost = Arc::clone(&dropped);
        std::thread::Builder::new()
            .name("atoll-observe".into())
            .spawn(move || {
                for event in rx {
                    let stderr = io::stderr().write_all(&event);
                    let log = file
                        .as_mut()
                        .map(|file| append(file, &event, MAX_FILE_BYTES))
                        .transpose();
                    if stderr.is_err() || log.is_err() {
                        lost.fetch_add(1, Relaxed);
                    }
                }
                // The receiver may have given up waiting on shutdown.
                let _ = finished.send(());
            })
            .map_err(InitError::Spawn)?;
        let writer = Writer {
            sender: Arc::downgrade(&sender),
            dropped: Arc::clone(&dropped),
        };
        Ok((
            writer,
            Self {
                sender: Some(sender),
                done,
                dropped,
            },
        ))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.sender.take());
        // A stalled output must not prevent process shutdown.
        let _ = self.done.recv_timeout(Duration::from_secs(1));
    }
}

fn append(file: &mut File, event: &[u8], limit: u64) -> io::Result<()> {
    if file.metadata()?.len().saturating_add(event.len() as u64) > limit {
        file.set_len(0)?;
    }
    file.write_all(event)
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;

    use super::*;

    #[test]
    fn pretty_file_respects_filter_and_suppresses_sensitive_fields() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("diagnostics.log");
        let (dispatch, worker) = build(ObserveConfig {
            filter: Some("warn".into()),
            log_file: Some(path.clone()),
            ..Default::default()
        })?;
        dispatcher::with_default(&dispatch, || {
            tracing::info!("filtered");
            tracing::warn!(password = "marker", "suppressed");
            tracing::warn!(target: "rmcp::service", "untrusted marker");
            tracing::warn!(target: "hyper::client", "untrusted marker");
            tracing::warn!(chat_message = "marker", "suppressed");
            tracing::warn!(target_player_ref = "marker", "suppressed");
            tracing::warn!(request_body = "marker", "suppressed");
            tracing::warn!(account_id = "marker", "suppressed");
            let _span = tracing::warn_span!("suppressed", player_id = "marker").entered();
            tracing::warn!(count = 3, "retrying");
        });
        drop(worker);
        let text = fs::read_to_string(path)?;
        assert!(text.contains("retrying"));
        assert!(!text.contains("filtered"));
        assert!(!text.contains("suppressed"));
        assert!(!text.contains("marker"));
        assert!(!text.contains('\x1b'));
        Ok(())
    }

    #[test]
    fn calm_logs_give_each_problem_one_line_without_its_source() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("diagnostics.log");
        let (dispatch, worker) = build(ObserveConfig {
            log_file: Some(path.clone()),
            ..ObserveConfig::calm()
        })?;
        dispatcher::with_default(&dispatch, || {
            tracing::info!("filtered");
            tracing::warn!(count = 3, "retrying");
            tracing::error!("stopped");
        });
        drop(worker);
        let text = fs::read_to_string(path)?;
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[0].ends_with("WARN retrying count=3"), "{text}");
        assert!(lines[1].ends_with("ERROR stopped"), "{text}");
        Ok(())
    }

    #[test]
    fn invalid_config_reports_failures_without_installing() -> Result<(), Box<dyn Error>> {
        let guard = init(ObserveConfig {
            filter: Some("atoll=invalid_level".into()),
            ..Default::default()
        });
        assert!(matches!(guard.status(), Err(InitError::InvalidFilter)));

        let directory = tempfile::tempdir()?;
        let result = try_init(ObserveConfig {
            filter: Some("info".into()),
            log_file: Some(directory.path().to_owned()),
            ..Default::default()
        });
        assert!(matches!(result, Err(InitError::OpenFile(_))));
        Ok(())
    }

    #[test]
    fn file_resets_on_event_boundaries() -> io::Result<()> {
        let destination = tempfile::NamedTempFile::new()?;
        let mut file = OpenOptions::new().append(true).open(destination.path())?;
        append(&mut file, b"first\n", 10)?;
        append(&mut file, b"old\n", 10)?;
        assert_eq!(fs::read(destination.path())?, b"first\nold\n");
        append(&mut file, b"new\n", 10)?;
        assert_eq!(fs::read(destination.path())?, b"new\n");
        Ok(())
    }

    #[test]
    fn stalled_writer_drops_whole_events_and_counts_losses() -> io::Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        let sender = Arc::new(tx);
        let mut writer = Writer {
            sender: Arc::downgrade(&sender),
            dropped: Arc::default(),
        };
        writer.write_all(b"first")?;
        writer.write_all(b"queue full")?;
        assert_eq!(rx.try_recv().ok().as_deref(), Some(&b"first"[..]));
        writer.write_all(&vec![0; MAX_EVENT_BYTES + 1])?;
        assert!(rx.try_recv().is_err());
        assert_eq!(writer.dropped.load(Relaxed), 2);
        Ok(())
    }
}
