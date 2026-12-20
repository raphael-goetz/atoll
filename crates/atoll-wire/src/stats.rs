//! Process-wide work counters for frame encoding and decoding.
//!
//! The counters only observe work that [`crate::FrameReader`] and
//! [`crate::FrameWriter`] already do. They never change framing, buffering or
//! scheduling. Read them with [`snapshot`] and subtract two snapshots to get
//! the work done in an interval.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(crate) static FRAMES_WRITTEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static WIRE_BYTES_WRITTEN: AtomicU64 = AtomicU64::new(0);
pub(crate) static SOCKET_WRITES: AtomicU64 = AtomicU64::new(0);
pub(crate) static COMPRESSIONS: AtomicU64 = AtomicU64::new(0);
pub(crate) static COMPRESS_IN_BYTES: AtomicU64 = AtomicU64::new(0);
pub(crate) static ENCRYPTED_BYTES: AtomicU64 = AtomicU64::new(0);
pub(crate) static FRAMES_READ: AtomicU64 = AtomicU64::new(0);
pub(crate) static WIRE_BYTES_READ: AtomicU64 = AtomicU64::new(0);
pub(crate) static DECOMPRESSIONS: AtomicU64 = AtomicU64::new(0);
pub(crate) static DECOMPRESS_OUT_BYTES: AtomicU64 = AtomicU64::new(0);
pub(crate) static DECRYPTED_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn add(counter: &AtomicU64, value: usize) {
    counter.fetch_add(value as u64, Relaxed);
}

/// Totals since process start for every frame reader and writer in this process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireStats {
    /// Packets framed by [`crate::FrameWriter::write`].
    pub frames_written: u64,
    /// Bytes handed to the socket, after compression and encryption.
    pub wire_bytes_written: u64,
    /// Calls that hand a finished frame to the socket. One per written packet.
    pub socket_writes: u64,
    /// Packets that went through zlib on the write path.
    pub compressions: u64,
    /// Uncompressed packet bytes fed to zlib.
    pub compress_in_bytes: u64,
    /// Bytes passed through the outbound stream cipher.
    pub encrypted_bytes: u64,
    /// Packets returned by [`crate::FrameReader`].
    pub frames_read: u64,
    /// Bytes read from the socket, including length prefixes.
    pub wire_bytes_read: u64,
    /// Packets inflated on the read path.
    pub decompressions: u64,
    /// Bytes produced by inflating packets.
    pub decompress_out_bytes: u64,
    /// Bytes passed through the inbound stream cipher.
    pub decrypted_bytes: u64,
}

impl WireStats {
    /// Name and value pairs in a stable order, using Prometheus counter names.
    #[must_use]
    pub fn fields(&self) -> [(&'static str, u64); 11] {
        [
            ("atoll_wire_frames_written_total", self.frames_written),
            ("atoll_wire_bytes_written_total", self.wire_bytes_written),
            ("atoll_wire_socket_writes_total", self.socket_writes),
            ("atoll_wire_compressions_total", self.compressions),
            ("atoll_wire_compress_in_bytes_total", self.compress_in_bytes),
            ("atoll_wire_encrypted_bytes_total", self.encrypted_bytes),
            ("atoll_wire_frames_read_total", self.frames_read),
            ("atoll_wire_bytes_read_total", self.wire_bytes_read),
            ("atoll_wire_decompressions_total", self.decompressions),
            (
                "atoll_wire_decompress_out_bytes_total",
                self.decompress_out_bytes,
            ),
            ("atoll_wire_decrypted_bytes_total", self.decrypted_bytes),
        ]
    }

    /// Prometheus text exposition of [`Self::fields`].
    #[must_use]
    pub fn render_prometheus(&self) -> String {
        let mut text = String::new();
        for (name, value) in self.fields() {
            text.push_str(&format!("# TYPE {name} counter\n{name} {value}\n"));
        }
        text
    }
}

/// Read every counter. Values from concurrent frames may land in either snapshot.
#[must_use]
pub fn snapshot() -> WireStats {
    WireStats {
        frames_written: FRAMES_WRITTEN.load(Relaxed),
        wire_bytes_written: WIRE_BYTES_WRITTEN.load(Relaxed),
        socket_writes: SOCKET_WRITES.load(Relaxed),
        compressions: COMPRESSIONS.load(Relaxed),
        compress_in_bytes: COMPRESS_IN_BYTES.load(Relaxed),
        encrypted_bytes: ENCRYPTED_BYTES.load(Relaxed),
        frames_read: FRAMES_READ.load(Relaxed),
        wire_bytes_read: WIRE_BYTES_READ.load(Relaxed),
        decompressions: DECOMPRESSIONS.load(Relaxed),
        decompress_out_bytes: DECOMPRESS_OUT_BYTES.load(Relaxed),
        decrypted_bytes: DECRYPTED_BYTES.load(Relaxed),
    }
}
