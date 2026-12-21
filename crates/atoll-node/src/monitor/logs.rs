//! Pipe readers stay with the child across agent restarts. Keep draining on a
//! log storage error so that a full filesystem cannot block the server.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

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
}

impl Capture {
    pub(super) fn spawn(
        self: &Arc<Self>,
        directory: &Path,
        name: &str,
        limit: u64,
        mut pipe: impl Read + Send + 'static,
    ) -> io::Result<JoinHandle<()>> {
        let mut log = Some(Log::new(directory.join(name), limit)?);
        let state = self.clone();
        thread::Builder::new().spawn(move || {
            let mut buf = [0; 8192];
            loop {
                let count = match pipe.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        state.error.store(true, Relaxed);
                        break;
                    }
                };
                if let Some(writer) = &mut log
                    && writer.append(&buf[..count], &state.rotations).is_err()
                {
                    state.error.store(true, Relaxed);
                    log = None;
                }
            }
        })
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
