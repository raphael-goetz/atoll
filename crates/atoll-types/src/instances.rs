//! Bounded inspection of one supervised instance: its log files, console and
//! workspace. The control host relays each request to the owning node, which
//! reads only inside that instance's directories. Every text field that leaves
//! the node is redacted by the control host before it reaches a client.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{GroupId, InstanceId, NetworkId, Timestamp};

/// Most lines in one log page.
pub const MAX_LOG_LINES: u32 = 1000;
/// Default lines in one log page.
pub const DEFAULT_LOG_LINES: u32 = 200;
/// Longest text filter, in bytes.
pub const MAX_LOG_FILTER: usize = 128;
/// Longest log line returned. Longer lines are cut at a character boundary.
pub const MAX_LOG_LINE: usize = 2048;
/// Longest console command, in bytes.
pub const MAX_COMMAND: usize = 256;
/// Largest file content returned by one read.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// Most entries in one directory listing.
pub const MAX_LISTING: usize = 1000;
/// Longest workspace path, in bytes.
pub const MAX_PATH: usize = 512;
/// Deepest workspace path, in components.
pub const MAX_DEPTH: usize = 32;

/// Output stream of a supervised process.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogStream {
    /// Standard output, where servers write their console log.
    Stdout,
    /// Standard error, mostly panics and early failures.
    Stderr,
}

/// Severity parsed from the start of a log line.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Most detailed diagnostics.
    Trace,
    /// Developer diagnostics.
    Debug,
    /// Routine events. Lines without a recognizable level count as info.
    Info,
    /// Degraded but working.
    Warn,
    /// Failures.
    Error,
}

impl LogLevel {
    /// Recognize a level token near the start of a line, as written by
    /// `tracing`, Pumpkin and most Java-style loggers.
    pub fn parse_line(line: &str) -> Option<Self> {
        let head = line.get(..line.len().min(96)).unwrap_or(line);
        head.split(|c: char| !c.is_ascii_alphabetic())
            .filter(|word| !word.is_empty())
            .take(8)
            .find_map(|word| match word {
                "TRACE" => Some(Self::Trace),
                "DEBUG" => Some(Self::Debug),
                "INFO" => Some(Self::Info),
                "WARN" | "WARNING" => Some(Self::Warn),
                "ERROR" | "SEVERE" | "FATAL" => Some(Self::Error),
                _ => None,
            })
    }

    /// Lowercase label for filters and badges.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Absolute byte positions after the last line delivered, per stream. They
/// survive log rotation, so a paused reader resumes at the same place.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogCursor {
    /// Next unread byte of standard output.
    pub stdout: u64,
    /// Next unread byte of standard error.
    pub stderr: u64,
}

/// What a node reads from one generation's log files.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogFilter {
    /// Continue after this position. Omit for the newest lines (tail).
    #[serde(default)]
    pub after: Option<LogCursor>,
    /// Lines per page, at most [MAX_LOG_LINES]. Defaults to [DEFAULT_LOG_LINES].
    #[serde(default)]
    pub limit: Option<u32>,
    /// Hide lines below this severity.
    #[serde(default)]
    pub min_level: Option<LogLevel>,
    /// Keep only lines containing this text, ignoring ASCII case.
    #[serde(default)]
    pub contains: Option<String>,
}

impl LogFilter {
    /// Effective page size.
    pub fn limit(&self) -> usize {
        self.limit
            .unwrap_or(DEFAULT_LOG_LINES)
            .clamp(1, MAX_LOG_LINES) as usize
    }

    /// Reject oversized or control-character filters before relaying them.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.limit.is_some_and(|n| n == 0 || n > MAX_LOG_LINES) {
            return Err("Request between 1 and 1000 lines");
        }
        if self
            .contains
            .as_deref()
            .is_some_and(|text| text.len() > MAX_LOG_FILTER || text.chars().any(char::is_control))
        {
            return Err("Use a filter of at most 128 printable bytes");
        }
        Ok(())
    }

    /// Whether a line passes the severity and text filters.
    pub fn accepts(&self, level: Option<LogLevel>, text: &str) -> bool {
        let level = level.unwrap_or(LogLevel::Info);
        self.min_level.is_none_or(|min| level >= min)
            && self.contains.as_deref().is_none_or(|needle| {
                needle.is_empty()
                    || text
                        .to_ascii_lowercase()
                        .contains(&needle.to_ascii_lowercase())
            })
    }
}

/// One complete, redacted line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LogLine {
    /// Source stream.
    pub stream: LogStream,
    /// Absolute byte position of the line start in its stream.
    pub offset: u64,
    /// Parsed severity, if the line names one.
    pub level: Option<LogLevel>,
    /// Line text without the trailing newline, cut at [MAX_LOG_LINE] bytes.
    pub text: String,
}

/// A bounded slice of one generation's output.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LogPage {
    /// Process lifetime the lines belong to.
    pub generation: u64,
    /// Matching lines, standard output before standard error within a page.
    pub lines: Vec<LogLine>,
    /// Pass back as `after` to follow the log.
    pub next: LogCursor,
    /// Output between the requested position and the oldest retained byte expired.
    pub gap: bool,
    /// The scan budget ended before the end of the log. Request again at once.
    pub more: bool,
    /// The node redacted credentials or personal data in this page.
    pub redacted: bool,
}

/// Read one instance's log lines.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstanceLogs {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group, part of the authorization boundary.
    pub group_id: GroupId,
    /// Selected instance.
    pub instance_id: InstanceId,
    /// Process lifetime. Omit for the current generation.
    #[serde(default)]
    pub generation: Option<u64>,
    /// Position, page size and filters.
    #[serde(default)]
    pub filter: LogFilter,
}

/// Kind of a workspace entry. Links are listed but never followed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// Symbolic link, shown without its target.
    Link,
    /// Socket, device or other special file.
    Other,
}

/// One directory entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileEntry {
    /// File name within its directory.
    pub name: String,
    /// Entry type, without following links.
    pub kind: FileKind,
    /// Size in bytes for regular files, otherwise zero.
    pub size: u64,
    /// Last modification time, where the platform reports it.
    pub modified: Option<Timestamp>,
}

/// A directory inside the instance workspace.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileListing {
    /// Workspace-relative path, empty for the root.
    pub path: String,
    /// Directories first, then files, each sorted by name.
    pub entries: Vec<FileEntry>,
    /// More than [MAX_LISTING] entries exist.
    pub truncated: bool,
}

/// The start of one workspace file.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FileContent {
    /// Workspace-relative path.
    pub path: String,
    /// Full size in bytes.
    pub size: u64,
    /// Binary files carry no text.
    pub binary: bool,
    /// Only the first [MAX_FILE_BYTES] bytes are included.
    pub truncated: bool,
    /// Redacted UTF-8 text, absent for binary files.
    pub text: Option<String>,
    /// Credentials or personal data were masked.
    pub redacted: bool,
}

/// Address one path inside an instance workspace.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InstanceFile {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group, part of the authorization boundary.
    pub group_id: GroupId,
    /// Selected instance.
    pub instance_id: InstanceId,
    /// Workspace-relative path with `/` separators. Empty for the root.
    #[serde(default)]
    pub path: String,
}

/// Send one line to the server console of a running generation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConsoleCommand {
    /// Owning network.
    pub network_id: NetworkId,
    /// Parent group, part of the authorization boundary.
    pub group_id: GroupId,
    /// Selected instance.
    pub instance_id: InstanceId,
    /// Expected process lifetime. A restarted instance rejects the command.
    pub generation: u64,
    /// One printable line, at most [MAX_COMMAND] bytes, without a leading slash.
    pub command: String,
}

/// Acceptance of a console command for delivery by the owning node.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConsoleReceipt {
    /// Target instance.
    pub instance_id: InstanceId,
    /// Target process lifetime.
    pub generation: u64,
    /// Per-instance delivery order.
    pub sequence: u64,
    /// Time the control host queued the command.
    pub accepted_at: Timestamp,
}

/// Why a workspace path or console command was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InputError {
    /// Absolute, parent, empty or oddly encoded path components.
    #[error("Use a relative path inside the instance workspace")]
    Path,
    /// Empty, multi-line, oversized or control-character command.
    #[error("Send one printable command of at most 256 bytes")]
    Command,
}

/// Split a workspace path into plain components. Rejects absolute paths,
/// `.` and `..`, empty components, backslashes, drive prefixes and control
/// characters, so no textual path can leave the workspace. Nodes must still
/// refuse symbolic links while resolving the components.
pub fn workspace_path(path: &str) -> Result<Vec<&str>, InputError> {
    if path.is_empty() {
        return Ok(Vec::new());
    }
    if path.len() > MAX_PATH || path.starts_with('/') {
        return Err(InputError::Path);
    }
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    if parts.len() > MAX_DEPTH
        || parts.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.contains(['\\', ':'])
                || part.chars().any(char::is_control)
        })
    {
        return Err(InputError::Path);
    }
    Ok(parts)
}

/// Normalize a console line: strip one leading slash and surrounding spaces.
pub fn console_command(command: &str) -> Result<&str, InputError> {
    let line = command.trim();
    let line = line.strip_prefix('/').unwrap_or(line).trim_start();
    if line.is_empty() || line.len() > MAX_COMMAND || line.chars().any(char::is_control) {
        return Err(InputError::Command);
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_paths_cannot_name_a_parent_or_absolute_location() {
        assert_eq!(workspace_path(""), Ok(vec![]));
        assert_eq!(workspace_path("world/region/"), Ok(vec!["world", "region"]));
        for escape in [
            "../secret",
            "world/../../etc",
            "/etc/passwd",
            "./config",
            "a//b",
            "c:\\windows",
            "logs\\..\\x",
            "bad\u{0}name",
            "line\nbreak",
        ] {
            assert_eq!(workspace_path(escape), Err(InputError::Path), "{escape:?}");
        }
        assert!(workspace_path(&"a/".repeat(40)).is_err());
        assert!(workspace_path(&"x".repeat(MAX_PATH + 1)).is_err());
    }

    #[test]
    fn console_lines_are_single_printable_commands() {
        assert_eq!(console_command(" /say hi "), Ok("say hi"));
        assert_eq!(console_command("list"), Ok("list"));
        for bad in [
            "",
            "   ",
            "/",
            "say a\nop me",
            "x\u{1b}[2J",
            &"a".repeat(300),
        ] {
            assert_eq!(console_command(bad), Err(InputError::Command), "{bad:?}");
        }
    }

    #[test]
    fn filters_match_level_and_text() {
        assert_eq!(
            LogLevel::parse_line("2026-01-01T00:00:00Z  WARN pumpkin: slow tick"),
            Some(LogLevel::Warn)
        );
        assert_eq!(
            LogLevel::parse_line("[12:00:00 ERROR]: boom"),
            Some(LogLevel::Error)
        );
        assert_eq!(LogLevel::parse_line("plain output"), None);
        let filter = LogFilter {
            min_level: Some(LogLevel::Warn),
            contains: Some("TICK".into()),
            ..LogFilter::default()
        };
        assert!(filter.accepts(Some(LogLevel::Error), "slow tick"));
        assert!(!filter.accepts(Some(LogLevel::Info), "slow tick"));
        assert!(!filter.accepts(None, "slow tick"));
        assert!(!filter.accepts(Some(LogLevel::Warn), "lag"));
        assert!(
            LogFilter {
                limit: Some(0),
                ..LogFilter::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            LogFilter {
                contains: Some("a\u{7}".into()),
                ..LogFilter::default()
            }
            .validate()
            .is_err()
        );
        assert_eq!(LogFilter::default().limit(), DEFAULT_LOG_LINES as usize);
    }
}
