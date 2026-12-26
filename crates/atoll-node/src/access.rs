//! Serve relayed reads for this node's instances and spool console commands.
//!
//! Log reads use a generation's rotating `stdout.log` and `stderr.log`. File
//! access is confined to the instance's data directory: textual escapes are
//! refused, every component is checked without following links, and an
//! opened file must still be the entry that was checked. All of it is
//! read-only. The control host redacts every text before a client sees it.

use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use atoll_ops::instances::{Outcome, Request, Task};
use atoll_types::{
    ErrorCode, InstanceId, Timestamp,
    instances::{
        FileContent, FileEntry, FileKind, FileListing, LogFilter, LogLevel, LogLine, LogPage,
        LogStream, MAX_FILE_BYTES, MAX_LISTING, MAX_LOG_LINE, workspace_path,
    },
};

/// Bytes scanned per stream and request.
const SCAN: u64 = 256 * 1024;
/// Text bytes per page, so a response fits one API request body.
const PAGE: usize = 64 * 1024;
/// Window searched for the newest lines when no cursor is given.
const TAIL: u64 = 64 * 1024;
/// Undelivered console commands kept per generation.
const SPOOL: usize = 32;

fn generation_dir(root: &Path, instance: InstanceId, generation: u64) -> PathBuf {
    root.join("instances")
        .join(instance.to_string())
        .join(generation.to_string())
}

/// Perform one relayed task under an environment root.
pub(crate) fn serve(root: &Path, request: &Request) -> Outcome {
    let failed = |code| Outcome::Failed { code };
    match &request.task {
        Task::Logs { filter } => {
            let dir = generation_dir(root, request.instance_id, request.generation);
            if !dir.join("launch.json").is_file() {
                return failed(ErrorCode::NotFound);
            }
            match logs(&dir, request.generation, filter) {
                Ok(page) => Outcome::Logs { page },
                Err(_) => failed(ErrorCode::Unavailable),
            }
        }
        Task::ListFiles { path } => {
            let workspace = workspace(root, request.instance_id);
            match list(&workspace, path) {
                Ok(listing) => Outcome::Listing { listing },
                Err(code) => failed(code),
            }
        }
        Task::ReadFile { path } => {
            let workspace = workspace(root, request.instance_id);
            match read_report(&workspace, request, path) {
                Ok(content) => Outcome::Content { content },
                Err(code) => failed(code),
            }
        }
    }
}

// While a shorter list is being published, the previous tail can still be
// present. Check the first page before handing any owner's ID to the relay.
fn read_report(workspace: &Path, request: &Request, path: &str) -> Result<FileContent, ErrorCode> {
    use atoll_ops::furniture_live::{FurniturePage, page_file};
    let content = read(workspace, path)?;
    if let Some(index) = path
        .strip_prefix("furniture-v1-")
        .and_then(|s| s.strip_suffix(".json"))
        .and_then(|s| s.parse::<usize>().ok())
        && index != 0
    {
        let parse = |file: &FileContent| {
            file.text
                .as_deref()
                .and_then(|s| serde_json::from_str::<FurniturePage>(s).ok())
                .ok_or(ErrorCode::NotFound)
        };
        let first = parse(&read(workspace, &page_file(0))?)?;
        let page = parse(&content)?;
        if first.instance_id != request.instance_id
            || first.generation != request.generation
            || index >= first.pages
            || page.total != first.total
            || page.pages != first.pages
        {
            return Err(ErrorCode::NotFound);
        }
    }
    Ok(content)
}

/// The persistent data directory shared by an instance's generations.
fn workspace(root: &Path, instance: InstanceId) -> PathBuf {
    root.join("instances")
        .join(instance.to_string())
        .join("data")
}

struct Stream {
    stream: LogStream,
    /// Absolute offset of `bytes[0]`.
    earliest: u64,
    bytes: Vec<u8>,
}

fn read_base(dir: &Path, name: &str) -> io::Result<u64> {
    match fs::read_to_string(dir.join(format!("{name}.base"))) {
        Ok(text) => text
            .trim()
            .parse()
            .map_err(|_| io::Error::other("invalid log base")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

fn read_optional(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

// The current file starts at its recorded base, the rotated one ends there.
fn snapshot(dir: &Path, stream: LogStream) -> io::Result<Stream> {
    let name = match stream {
        LogStream::Stdout => "stdout.log",
        LogStream::Stderr => "stderr.log",
    };
    for _ in 0..3 {
        let base = read_base(dir, name)?;
        let mut bytes = read_optional(&dir.join(format!("{name}.1")))?;
        let previous = bytes.len() as u64;
        bytes.extend(read_optional(&dir.join(name))?);
        if read_base(dir, name)? == base {
            return Ok(Stream {
                stream,
                earliest: base.saturating_sub(previous),
                bytes,
            });
        }
    }
    Err(io::Error::other("log rotated during read"))
}

struct Slice {
    lines: Vec<LogLine>,
    next: u64,
    gap: bool,
    more: bool,
}

fn line(stream: LogStream, offset: u64, raw: &[u8]) -> LogLine {
    let text = String::from_utf8_lossy(raw.strip_suffix(b"\r").unwrap_or(raw));
    let mut text = text.into_owned();
    if text.len() > MAX_LOG_LINE {
        let mut cut = MAX_LOG_LINE;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    LogLine {
        stream,
        offset,
        level: LogLevel::parse_line(&text),
        text,
    }
}

impl Stream {
    fn end(&self) -> u64 {
        self.earliest + self.bytes.len() as u64
    }

    // Skip a partial first line unless the window starts at a line start.
    fn aligned(&self, start: u64) -> u64 {
        if start <= self.earliest && self.earliest == 0 {
            return start;
        }
        let at = (start - self.earliest) as usize;
        if at > 0 && self.bytes.get(at - 1) == Some(&b'\n') {
            return start;
        }
        match self.bytes[at..].iter().position(|&b| b == b'\n') {
            Some(newline) => start + newline as u64 + 1,
            None => self.end(),
        }
    }

    fn follow(&self, after: u64, filter: &LogFilter, limit: usize, budget: &mut usize) -> Slice {
        let gap = after < self.earliest;
        let mut at = if gap {
            self.aligned(self.earliest)
        } else {
            after.min(self.end())
        };
        let mut lines = Vec::new();
        let mut more = false;
        let stop = at.saturating_add(SCAN);
        while at < self.end() {
            let index = (at - self.earliest) as usize;
            let Some(len) = self.bytes[index..].iter().position(|&b| b == b'\n') else {
                break;
            };
            if lines.len() >= limit || *budget == 0 || at >= stop {
                more = true;
                break;
            }
            let entry = line(self.stream, at, &self.bytes[index..index + len]);
            if filter.accepts(entry.level, &entry.text) {
                *budget = budget.saturating_sub(entry.text.len() + 32);
                lines.push(entry);
            }
            at += len as u64 + 1;
        }
        Slice {
            lines,
            next: at,
            gap,
            more,
        }
    }

    fn tail(&self, filter: &LogFilter, limit: usize, budget: &mut usize) -> Slice {
        let start = self.aligned(self.end().saturating_sub(TAIL).max(self.earliest));
        let mut unlimited = usize::MAX;
        let mut slice = self.follow(start, filter, usize::MAX, &mut unlimited);
        let keep = slice.lines.len().saturating_sub(limit);
        slice.lines.drain(..keep);
        // Keep the newest lines that fit the byte budget.
        let mut used = 0;
        let fits = slice
            .lines
            .iter()
            .rev()
            .take_while(|l| {
                used += l.text.len() + 32;
                used <= *budget
            })
            .count();
        let drop = slice.lines.len() - fits;
        slice.lines.drain(..drop);
        *budget = budget.saturating_sub(used.min(*budget));
        slice.gap = false;
        slice.more = false;
        slice
    }
}

/// Read one page from both streams, standard output first.
pub(crate) fn logs(dir: &Path, generation: u64, filter: &LogFilter) -> io::Result<LogPage> {
    let mut page = LogPage {
        generation,
        ..LogPage::default()
    };
    let mut budget = PAGE;
    let mut remaining = filter.limit();
    for kind in [LogStream::Stdout, LogStream::Stderr] {
        let stream = snapshot(dir, kind)?;
        let slice = match filter.after {
            Some(cursor) => {
                let after = match kind {
                    LogStream::Stdout => cursor.stdout,
                    LogStream::Stderr => cursor.stderr,
                };
                stream.follow(after, filter, remaining, &mut budget)
            }
            None => stream.tail(filter, remaining, &mut budget),
        };
        remaining -= slice.lines.len().min(remaining);
        page.gap |= slice.gap;
        page.more |= slice.more;
        match kind {
            LogStream::Stdout => page.next.stdout = slice.next,
            LogStream::Stderr => page.next.stderr = slice.next,
        }
        page.lines.extend(slice.lines);
    }
    Ok(page)
}

fn io_code(error: &io::Error) -> ErrorCode {
    match error.kind() {
        io::ErrorKind::NotFound => ErrorCode::NotFound,
        io::ErrorKind::PermissionDenied => ErrorCode::Forbidden,
        _ => ErrorCode::Unavailable,
    }
}

// The workspace grant cannot stand in for permission to inspect player data.
// Hide the entries as well as their contents: some names are player UUIDs.
fn private(part: &str) -> bool {
    let name = part.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    name.starts_with(".tmp")
        || crate::world::private_entry(&name)
        || matches!(
            name.as_str(),
            "players"
                | "playerdata"
                | "stats"
                | "advancements"
                | "entities"
                | "atoll-furniture.json"
                | ".atoll"
                | ".atoll-privacy"
                | "results"
                | "refused"
                | "console"
                | "clicks"
                | "live.json"
                | "arena.json"
                | "usercache.json"
                | "ops.json"
                | "whitelist.json"
                | "banned-players.json"
                | "banned-ips.json"
        )
}

/// Resolve a workspace path without following links at any component.
fn resolve(workspace: &Path, path: &str) -> Result<(PathBuf, fs::Metadata), ErrorCode> {
    let parts = workspace_path(path).map_err(|_| ErrorCode::Forbidden)?;
    if parts.iter().any(|part| private(part)) {
        return Err(ErrorCode::Forbidden);
    }
    let root = workspace.canonicalize().map_err(|e| io_code(&e))?;
    let mut current = root.clone();
    let mut meta = fs::symlink_metadata(&current).map_err(|e| io_code(&e))?;
    for part in parts {
        current.push(part);
        meta = fs::symlink_metadata(&current).map_err(|e| io_code(&e))?;
        if meta.file_type().is_symlink() {
            return Err(ErrorCode::Forbidden);
        }
    }
    // Defense in depth against a component swapped for a link meanwhile.
    if !current
        .canonicalize()
        .map_err(|e| io_code(&e))?
        .starts_with(&root)
    {
        return Err(ErrorCode::Forbidden);
    }
    Ok((current, meta))
}

fn modified(meta: &fs::Metadata) -> Option<Timestamp> {
    let age = SystemTime::now()
        .duration_since(meta.modified().ok()?)
        .ok()?;
    Timestamp::now().checked_sub(age)
}

/// List a workspace directory, directories first.
pub(crate) fn list(workspace: &Path, path: &str) -> Result<FileListing, ErrorCode> {
    let (dir, meta) = resolve(workspace, path)?;
    if !meta.is_dir() {
        return Err(ErrorCode::InvalidInput);
    }
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in fs::read_dir(&dir).map_err(|e| io_code(&e))? {
        let entry = entry.map_err(|e| io_code(&e))?;
        if private(&entry.file_name().to_string_lossy())
            || atoll_control::server_privacy::live_report(&entry.file_name().to_string_lossy())
        {
            continue;
        }
        if entries.len() == MAX_LISTING {
            truncated = true;
            break;
        }
        // Neither call follows a link.
        let meta = entry.metadata().map_err(|e| io_code(&e))?;
        let kind = entry.file_type().map_err(|e| io_code(&e))?;
        let kind = if kind.is_symlink() {
            FileKind::Link
        } else if kind.is_dir() {
            FileKind::Directory
        } else if kind.is_file() {
            FileKind::File
        } else {
            FileKind::Other
        };
        entries.push(FileEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            kind,
            size: if kind == FileKind::File {
                meta.len()
            } else {
                0
            },
            modified: modified(&meta),
        });
    }
    entries.sort_by(|a, b| {
        (a.kind != FileKind::Directory, &a.name).cmp(&(b.kind != FileKind::Directory, &b.name))
    });
    Ok(FileListing {
        path: path.trim_end_matches('/').into(),
        entries,
        truncated,
    })
}

#[cfg(unix)]
fn same_entry(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_entry(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len() && a.file_type() == b.file_type()
}

/// Read the start of a regular workspace file.
pub(crate) fn read(workspace: &Path, path: &str) -> Result<FileContent, ErrorCode> {
    let (file, checked) = resolve(workspace, path)?;
    if !checked.is_file() {
        return Err(ErrorCode::InvalidInput);
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&checked) != 1 {
        return Err(ErrorCode::Forbidden);
    }
    let handle = File::open(&file).map_err(|e| io_code(&e))?;
    let opened = handle.metadata().map_err(|e| io_code(&e))?;
    // The entry must not have been replaced between the check and the open.
    if !opened.is_file() || !same_entry(&checked, &opened) {
        return Err(ErrorCode::Forbidden);
    }
    let mut bytes = Vec::new();
    handle
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| io_code(&e))?;
    let truncated = opened.len() > bytes.len() as u64;
    let text = match std::str::from_utf8(&bytes) {
        _ if bytes.contains(&0) => None,
        Ok(text) => Some(text.to_owned()),
        // A cut multi-byte character at the end is still text.
        Err(e) if e.error_len().is_none() && truncated => {
            std::str::from_utf8(&bytes[..e.valid_up_to()])
                .ok()
                .map(str::to_owned)
        }
        Err(_) => None,
    };
    Ok(FileContent {
        path: path.into(),
        size: opened.len(),
        binary: text.is_none(),
        truncated,
        text,
        redacted: false,
    })
}

/// Highest console sequence already spooled for a generation.
pub(crate) fn console_after(dir: &Path) -> u64 {
    fs::read_to_string(dir.join("console").join("last"))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0)
}

/// Hand one command to a running generation. Its monitor offers `console/`
/// over the runtime link in name order and removes each delivered line.
pub(crate) fn spool(
    dir: &Path,
    sequence: u64,
    command: &str,
    accepted_at: Timestamp,
) -> io::Result<()> {
    let spool = dir.join("console");
    fs::create_dir_all(&spool)?;
    if !fs::symlink_metadata(&spool)?.is_dir() {
        return Err(io::Error::other("invalid console directory"));
    }
    if sequence <= console_after(dir) {
        return Ok(());
    }
    let now = SystemTime::now();
    let at = SystemTime::try_from(accepted_at.into_jiff())
        .map_err(|_| io::Error::other("invalid command time"))?;
    let pending = atoll_control::server_privacy::pending_commands(dir, now, false)?;
    if pending.len() < SPOOL
        && !now
            .duration_since(at)
            .is_ok_and(|age| age >= atoll_control::CONSOLE_TTL)
    {
        let mut file = tempfile::NamedTempFile::new_in(&spool)?;
        io::Write::write_all(&mut file, format!("{command}\n").as_bytes())?;
        // A delayed poll cannot extend the controller's delivery deadline.
        file.as_file().set_modified(at.min(now))?;
        file.persist(spool.join(format!("{sequence:020}.cmd")))?;
    }
    let mut last = tempfile::NamedTempFile::new_in(&spool)?;
    io::Write::write_all(&mut last, sequence.to_string().as_bytes())?;
    last.persist(spool.join("last"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use atoll_types::instances::LogCursor;

    use super::*;

    #[test]
    fn a_shorter_list_hides_the_old_tail_before_unlink() -> io::Result<()> {
        use atoll_ops::furniture_live::{FurniturePage, page_file};
        let dir = tempfile::tempdir()?;
        let request = Request {
            id: 1,
            instance_id: InstanceId::generate(),
            generation: 1,
            task: Task::ReadFile { path: page_file(1) },
        };
        let write = |index, pages| -> io::Result<()> {
            let page = FurniturePage {
                instance_id: request.instance_id,
                generation: request.generation,
                total: 0,
                pages,
                pieces: vec![],
            };
            fs::write(
                dir.path().join(page_file(index)),
                serde_json::to_vec(&page)?,
            )
        };
        write(0, 2)?;
        write(1, 2)?;
        assert!(list(dir.path(), "").is_ok_and(|listing| listing.entries.is_empty()));
        assert!(read_report(dir.path(), &request, &page_file(1)).is_ok());
        write(0, 1)?;
        assert_eq!(
            read_report(dir.path(), &request, &page_file(1)),
            Err(ErrorCode::NotFound)
        );
        Ok(())
    }

    fn filter(after: Option<LogCursor>) -> LogFilter {
        LogFilter {
            after,
            ..LogFilter::default()
        }
    }

    #[test]
    fn logs_follow_across_rotation_and_report_gaps() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let d = dir.path();
        fs::write(d.join("stdout.log"), "one\n INFO two\nWARN three\npartial")?;
        let page = logs(d, 1, &filter(None))?;
        let texts: Vec<_> = page.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["one", " INFO two", "WARN three"]);
        assert_eq!(page.lines[2].level, Some(LogLevel::Warn));
        assert_eq!(page.next.stdout, 25);
        // Nothing new until the partial line completes.
        let cursor = page.next;
        assert!(logs(d, 1, &filter(Some(cursor)))?.lines.is_empty());
        // Rotate: the current file moves to .1 and the base advances.
        fs::rename(d.join("stdout.log"), d.join("stdout.log.1"))?;
        fs::write(d.join("stdout.log.base"), "32")?;
        fs::write(d.join("stdout.log"), " line\nERROR four\n")?;
        let page = logs(d, 1, &filter(Some(cursor)))?;
        let texts: Vec<_> = page.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["partial line", "ERROR four"]);
        assert!(!page.gap);
        // A reader behind the retained window sees a gap.
        fs::rename(d.join("stdout.log"), d.join("stdout.log.1"))?;
        fs::write(d.join("stdout.log.base"), "48")?;
        fs::write(d.join("stdout.log"), "five\n")?;
        let page = logs(d, 1, &filter(Some(cursor)))?;
        assert!(page.gap);
        assert_eq!(page.lines.last().map(|l| l.text.as_str()), Some("five"));
        let errors = LogFilter {
            min_level: Some(LogLevel::Error),
            ..filter(None)
        };
        assert_eq!(logs(d, 1, &errors)?.lines.len(), 1);
        Ok(())
    }

    #[test]
    fn workspace_access_refuses_escapes_and_links() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let ws = dir.path().join("data");
        fs::create_dir_all(ws.join("world"))?;
        fs::write(ws.join("server.properties"), "motd=hello\n")?;
        fs::write(ws.join("level.dat"), [0u8, 1, 2])?;
        fs::write(dir.path().join("secret"), "outside")?;
        let listing = list(&ws, "").map_err(|_| io::Error::other("list"))?;
        let names: Vec<_> = listing.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["world", "level.dat", "server.properties"]);
        let text = read(&ws, "server.properties").map_err(|_| io::Error::other("read"))?;
        assert_eq!(text.text.as_deref(), Some("motd=hello\n"));
        assert!(read(&ws, "level.dat").is_ok_and(|c| c.binary && c.text.is_none()));
        for escape in ["../secret", "/etc/passwd", "world/../../secret"] {
            assert_eq!(read(&ws, escape), Err(ErrorCode::Forbidden), "{escape}");
        }
        assert_eq!(read(&ws, "missing"), Err(ErrorCode::NotFound));
        assert_eq!(read(&ws, "world"), Err(ErrorCode::InvalidInput));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("secret"), ws.join("link"))?;
            std::os::unix::fs::symlink(dir.path(), ws.join("world/up"))?;
            assert_eq!(read(&ws, "link"), Err(ErrorCode::Forbidden));
            assert_eq!(read(&ws, "world/up/secret"), Err(ErrorCode::Forbidden));
            assert_eq!(list(&ws, "world/up"), Err(ErrorCode::Forbidden));
            let listing = list(&ws, "world").map_err(|_| io::Error::other("list"))?;
            assert_eq!(listing.entries[0].kind, FileKind::Link);
        }
        Ok(())
    }

    #[test]
    fn workspace_cannot_list_or_download_player_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let ws = dir.path();
        for name in [
            "world/players/data/save.dat",
            "world/entities/r.0.0.pump",
            "world/entities/c.0.0.mcc",
            "world/.atoll/checkpoints/copy/save.dat",
            "world/atoll-furniture.json",
            "world/.tmpUnpublished",
            "data/usercache.json",
            "results/round.json",
            "refused/round.json",
            "clicks/click.json",
            "live.json",
            "arena.json",
            "console/1",
            ".atoll-privacy/pending",
        ] {
            let path = ws.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, "private")?;
            assert_eq!(read(ws, name), Err(ErrorCode::Forbidden));
        }
        assert_eq!(list(ws, "world/PLAYERS"), Err(ErrorCode::Forbidden));
        assert!(list(ws, "world").is_ok_and(|listing| listing.entries.is_empty()));
        assert!(list(ws, "data").is_ok_and(|listing| listing.entries.is_empty()));
        #[cfg(unix)]
        {
            fs::hard_link(ws.join("data/usercache.json"), ws.join("also.txt"))?;
            assert_eq!(read(ws, "also.txt"), Err(ErrorCode::Forbidden));
        }
        Ok(())
    }

    #[test]
    fn console_spool_is_ordered_and_idempotent() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        assert_eq!(console_after(dir.path()), 0);
        let now = Timestamp::now();
        spool(dir.path(), 1, "say hi", now)?;
        spool(dir.path(), 1, "say hi", now)?;
        spool(dir.path(), 2, "list", now)?;
        spool(
            dir.path(),
            3,
            "say expired",
            now.checked_sub(atoll_control::CONSOLE_TTL).unwrap(),
        )?;
        assert_eq!(console_after(dir.path()), 3);
        let mut names: Vec<_> = fs::read_dir(dir.path().join("console"))?
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".cmd"))
            .collect();
        names.sort();
        assert_eq!(names.len(), 2);
        assert_eq!(
            fs::read_to_string(dir.path().join("console").join(&names[0]))?,
            "say hi\n"
        );
        Ok(())
    }
}
