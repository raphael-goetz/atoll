//! Pipe readers stay with the child across agent restarts. Keep draining on a
//! log storage error so that a full filesystem cannot block the server. Files
//! are written by a second thread per pipe: while a disk is blocked, its lines
//! wait in memory, because a full pipe would stop the server's ticks.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use aho_corasick::{Anchored, automaton::Automaton, nfa::contiguous::NFA};
use atoll_control::ServiceSecrets;
use atoll_ops::instances::redact;

// Pipe reads and rotations can split a credential at any byte. Hold at most
// one bounded line, then mask it before a single byte reaches either file.
// Service secrets are masked first, because their values can span lines.
const MAX_LINE: usize = 64 * 1024;

/// Most bytes of one stream that wait for a blocked disk. Later lines are
/// left out, and a line in the log says how many.
const MAX_WAITING: usize = 1024 * 1024;

#[derive(Default)]
struct Waiting {
    bytes: Vec<u8>,
    left_out: u64,
    /// No more lines arrive, or nobody writes them any more.
    closed: bool,
}

/// Masked text on its way from the pipe to the file.
#[derive(Default)]
struct Queue {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, line: &[u8]) {
        let mut waiting = self.lock();
        if waiting.closed {
            return;
        }
        // After the first gap everything is left out until the next write, so
        // the remark stands at the right place.
        if waiting.left_out > 0 || waiting.bytes.len() + line.len() > MAX_WAITING {
            waiting.left_out += 1;
        } else {
            waiting.bytes.extend_from_slice(line);
        }
        self.changed.notify_one();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_one();
    }

    /// Everything that waits, or nothing after the last line.
    fn take(&self) -> Option<Vec<u8>> {
        let mut waiting = self
            .changed
            .wait_while(self.lock(), |w| {
                w.bytes.is_empty() && w.left_out == 0 && !w.closed
            })
            .unwrap_or_else(PoisonError::into_inner);
        let mut bytes = std::mem::take(&mut waiting.bytes);
        let left_out = std::mem::take(&mut waiting.left_out);
        if left_out > 0 {
            bytes.extend_from_slice(
                format!("[{left_out} lines left out, the disk was too slow]\n").as_bytes(),
            );
        }
        (!bytes.is_empty()).then_some(bytes)
    }
}

#[derive(Default)]
struct Pending {
    line: Vec<u8>,
    oversized: bool,
}

impl Pending {
    fn push(&mut self, log: &Queue, bytes: &[u8]) {
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.line.len() + part.len() > MAX_LINE {
                self.oversized = true;
            } else if !self.oversized {
                self.line.extend_from_slice(part);
            }
            if part.ends_with(b"\n") {
                self.flush(log);
            }
        }
    }

    fn flush(&mut self, log: &Queue) {
        if self.oversized {
            log.push(b"[redacted]\n");
        } else if !self.line.is_empty() {
            let (safe, _) = redact(&String::from_utf8_lossy(&self.line));
            log.push(safe.as_bytes());
        }
        self.oversized = false;
        self.line.clear();
    }
}

struct Log {
    path: PathBuf,
    file: File,
    limit: u64,
    used: u64,
    /// Absolute offset of the current file's first byte, published in
    /// `<name>.base` at each rotation so readers can resume across it.
    base: u64,
}

impl Log {
    fn new(path: PathBuf, limit: u64) -> io::Result<Self> {
        Ok(Self {
            file: File::create_new(&path)?,
            path,
            limit: limit.max(1),
            used: 0,
            base: 0,
        })
    }

    fn append(&mut self, mut bytes: &[u8], rotations: &AtomicU64) -> io::Result<()> {
        while !bytes.is_empty() {
            if self.used == self.limit {
                fs::rename(&self.path, self.path.with_added_extension("1"))?;
                self.file = File::create_new(&self.path)?;
                rotations.fetch_add(1, Relaxed);
                self.base += self.used;
                self.used = 0;
                let marker = self.path.with_added_extension("base");
                let staged = self.path.with_added_extension("base.tmp");
                fs::write(&staged, self.base.to_string())?;
                fs::rename(staged, marker)?;
            }
            let len = (self.limit - self.used).min(bytes.len() as u64) as usize;
            self.file.write_all(&bytes[..len])?;
            self.used += len as u64;
            bytes = &bytes[len..];
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Capture {
    pub(super) rotations: AtomicU64,
    pub(super) error: AtomicBool,
    secrets: Option<NFA>,
}

impl Capture {
    pub(super) fn new(values: &ServiceSecrets) -> io::Result<Self> {
        let secrets = if values.is_empty() {
            None
        } else {
            let patterns = values.values().map(|value| value.expose().as_bytes());
            Some(NFA::new(patterns).map_err(|_| io::Error::other("cannot protect logs"))?)
        };
        Ok(Self {
            secrets,
            ..Self::default()
        })
    }

    pub(super) fn spawn(
        self: &Arc<Self>,
        directory: &Path,
        name: &str,
        limit: u64,
        pipe: impl Read + Send + 'static,
    ) -> io::Result<JoinHandle<()>> {
        let mut log = Log::new(directory.join(name), limit)?;
        let state = self.clone();
        self.copy(pipe, move |bytes| log.append(bytes, &state.rotations))
    }

    // The returned thread ends after the last line has been written.
    fn copy(
        self: &Arc<Self>,
        mut pipe: impl Read + Send + 'static,
        mut write: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static,
    ) -> io::Result<JoinHandle<()>> {
        let queue = Arc::new(Queue::default());
        let (state, lines) = (self.clone(), queue.clone());
        let writer = thread::Builder::new().spawn(move || {
            while let Some(bytes) = lines.take() {
                if write(&bytes).is_err() {
                    state.error.store(true, Relaxed);
                    lines.close();
                    return;
                }
            }
        })?;
        let (state, lines) = (self.clone(), queue.clone());
        let reader = thread::Builder::new().spawn(move || {
            let mut pending = Pending::default();
            let result = state.drain(&mut pipe, |bytes| pending.push(&lines, bytes));
            pending.flush(&lines);
            lines.close();
            if writer.join().is_err() || result.is_err() {
                state.error.store(true, Relaxed);
            }
        });
        if reader.is_err() {
            queue.close();
        }
        reader
    }

    // Mask accidental echoes before writing even the first fragment to
    // disk. Carry the search state across reads, including overlapping
    // matches, and release live log lines as soon as no prefix is pending.
    fn drain(&self, pipe: &mut impl Read, mut write: impl FnMut(&[u8])) -> io::Result<()> {
        let mut state = self
            .secrets
            .as_ref()
            .map(|nfa| nfa.start_state(Anchored::No))
            .transpose()
            .map_err(|_| io::Error::other("cannot protect logs"))?;
        let mut pending = Vec::new();
        let mut buf = [0; 8192];
        loop {
            let count = match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let (Some(nfa), Some(current)) = (&self.secrets, &mut state) else {
                write(&buf[..count]);
                continue;
            };
            let mut safe = 0;
            for &byte in &buf[..count] {
                pending.push(byte);
                *current = nfa.next_state(Anchored::No, *current, byte);
                if nfa.is_start(*current) {
                    safe = pending.len();
                } else if nfa.is_match(*current) {
                    let length = (0..nfa.match_len(*current))
                        .map(|i| nfa.pattern_len(nfa.match_pattern(*current, i)))
                        .max()
                        .unwrap_or_default();
                    let start = pending.len() - length;
                    pending[start..].fill(b'*');
                }
            }
            // Even a never-ending run of prefixes holds at most one value.
            safe = safe.max(pending.len().saturating_sub(nfa.max_pattern_len()));
            write(&pending[..safe]);
            pending.drain(..safe);
        }
        write(&pending);
        Ok(())
    }

    pub(super) fn finish(&self, readers: [JoinHandle<()>; 2]) {
        // A descendant might have inherited one of the write ends.
        let deadline = Instant::now() + Duration::from_millis(500);
        for reader in readers {
            while !reader.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if !reader.is_finished() || reader.join().is_err() {
                self.error.store(true, Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn mask_before_rotation_even_when_a_key_straddles_two_reads() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let capture = Arc::new(Capture::default());
        let mut data = vec![b'x'; 8189];
        data.extend_from_slice(b" tokeN=marker\n<chat> private words\n");
        data.extend(vec![b'x'; MAX_LINE + 1]);
        data.extend_from_slice(b" hidden tail\nlast password=private");
        let reader = capture.spawn(directory.path(), "out", 8192, Cursor::new(data))?;
        reader.join().map_err(|_| io::Error::other("reader"))?;
        assert!(!capture.error.load(Relaxed));
        let logs = fs::read_to_string(directory.path().join("out.1"))?
            + &fs::read_to_string(directory.path().join("out"))?;
        assert!(
            logs.ends_with(" tokeN=[redacted]\n[redacted]\n[redacted]\nlast password=[redacted]")
        );
        Ok(())
    }

    #[test]
    fn a_service_secret_an_address_and_chat_stay_masked_on_one_stream() -> io::Result<()> {
        use atoll_control::SecretValue;

        let values = ServiceSecrets::from([
            ("words".into(), SecretValue::new("two words".into())),
            ("lines".into(), SecretValue::new("first\nsecond".into())),
        ]);
        let directory = tempfile::tempdir()?;
        let capture = Arc::new(Capture::new(&values)?);
        // Every value is split across two reads.
        let input = Cursor::new(b"key two wo")
            .chain(Cursor::new(b"rds end\npeer 192.0."))
            .chain(Cursor::new(b"2.7 left\n<ch"))
            .chain(Cursor::new(b"at> Subject private words\nkey fir"))
            .chain(Cursor::new(b"st\nsec"))
            .chain(Cursor::new(b"ond end\n"));
        let reader = capture.spawn(directory.path(), "out", 4096, input)?;
        reader.join().map_err(|_| io::Error::other("reader"))?;
        assert!(!capture.error.load(Relaxed));
        let log = fs::read_to_string(directory.path().join("out"))?;
        for private in ["words", "192.0.2.7", "Subject", "first", "second"] {
            assert!(!log.contains(private), "{private} in {log}");
        }
        assert!(log.contains("key ********* end\n"), "{log}");
        Ok(())
    }

    #[test]
    fn overlapping_values_split_across_reads_are_masked_before_rotation() -> io::Result<()> {
        use atoll_control::SecretValue;

        let values = ServiceSecrets::from([
            ("short".into(), SecretValue::new("abc".into())),
            ("long".into(), SecretValue::new("abcde".into())),
            ("overlap".into(), SecretValue::new("def".into())),
        ]);
        let directory = tempfile::tempdir()?;
        let capture = Arc::new(Capture::new(&values)?);
        let input = Cursor::new(b"ok ab").chain(Cursor::new(b"cdef!"));
        let reader = capture.spawn(directory.path(), "out", 5, input)?;
        reader.join().map_err(|_| io::Error::other("reader"))?;
        assert_eq!(fs::read(directory.path().join("out.1"))?, b"ok **");
        assert_eq!(fs::read(directory.path().join("out"))?, b"****!");
        Ok(())
    }

    #[test]
    fn a_blocked_disk_does_not_fill_the_pipe_of_the_server() -> io::Result<()> {
        use std::sync::mpsc;

        let line = [&[b'x'; 8191][..], b"\n"].concat();
        // Far more than a pipe holds. The second run also exceeds the memory.
        for (lines, all) in [(100, true), (300, false)] {
            let (pipe, mut server) = io::pipe()?;
            let (started, writes) = mpsc::channel();
            let (release, gate) = mpsc::channel::<()>();
            let capture = Arc::new(Capture::default());
            let reader = capture.copy(pipe, move |bytes| {
                let _ = started.send(bytes.to_vec());
                let _ = gate.recv();
                Ok(())
            })?;
            server.write_all(b"first\n")?;
            assert_eq!(writes.recv().map_err(io::Error::other)?, b"first\n");
            // The first write is stuck, and still the server can go on.
            for _ in 0..lines {
                server.write_all(&line)?;
            }
            drop(server);
            drop(release);
            reader.join().map_err(|_| io::Error::other("reader"))?;
            assert!(!capture.error.load(Relaxed));
            let log = writes.iter().flatten().collect::<Vec<u8>>();
            if all {
                assert_eq!(log, line.repeat(lines));
            } else {
                assert!(log.len() < lines * line.len());
                assert!(log.windows(18).any(|part| part == b" lines left out, t"));
            }
        }
        Ok(())
    }

    #[test]
    fn log_bytes_cross_read_and_rotation_boundaries() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let capture = Arc::new(Capture::default());
        let mut data = vec![b'x'; 8190];
        data.extend_from_slice(b"Java listener ready");
        let reader = capture.spawn(directory.path(), "out", 1024, Cursor::new(data))?;
        reader.join().map_err(|_| io::Error::other("reader"))?;
        assert!(!capture.error.load(Relaxed));
        assert_eq!(capture.rotations.load(Relaxed), 8);
        assert_eq!(fs::metadata(directory.path().join("out.1"))?.len(), 1024);
        assert_eq!(
            fs::read(directory.path().join("out"))?,
            b"va listener ready"
        );
        assert_eq!(
            fs::read_to_string(directory.path().join("out.base"))?,
            (8 * 1024).to_string()
        );
        Ok(())
    }
}
