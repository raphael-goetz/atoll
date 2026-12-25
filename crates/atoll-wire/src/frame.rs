mod relay;
pub use relay::{ChunkCache, RelayFrame};

use aes::{Aes128, cipher::KeyIvInit};
use flate2::{Compression, Decompress, FlushDecompress, Status};
use pumpkin_protocol::{
    MAX_PACKET_DATA_SIZE, MAX_PACKET_SIZE, VarInt, java::packet_encoder::TCPNetworkEncoder,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::Semaphore,
};

use crate::{
    WireError, read_varint,
    stats::{self, add},
    write_varint,
};

/// Write one packet, including its ID, without flushing the stream.
///
/// `None` disables the compression header. With `Some(threshold)`, packets
/// at or above the threshold in bytes are zlib-compressed.
pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    packet: Vec<u8>,
    threshold: Option<usize>,
) -> Result<(), WireError> {
    if packet.is_empty() {
        return Err(WireError::Invalid("missing packet ID"));
    }
    let mut encoder = TCPNetworkEncoder::new(writer);
    if let Some(threshold) = threshold {
        encoder.set_compression((threshold, Compression::default().level()));
    }
    encoder
        .write_packet(packet.into())
        .await
        .map_err(WireError::codec)
}

/// Read exactly one bounded frame and return its uncompressed ID and payload.
///
/// Pass the same negotiated threshold as for [`write_frame`]. Discard the
/// connection after an error or cancellation, which may consume a partial frame.
pub async fn read_frame(
    reader: &mut (impl AsyncRead + Unpin),
    threshold: Option<usize>,
) -> Result<Vec<u8>, WireError> {
    // Java frame lengths use at most three VarInt bytes. Read the entire
    // advertised frame before decoding so EOF cannot yield a partial packet.
    let length = VarInt::decode_async(&mut reader.take(3))
        .await
        .map_err(WireError::codec)?
        .0;
    if !(1..MAX_PACKET_SIZE as i32).contains(&length) {
        return Err(WireError::Invalid("frame length out of range"));
    }
    let mut frame = vec![0; length as usize];
    reader.read_exact(&mut frame).await?;
    Ok(unpack(frame, threshold, None)?.into_packet())
}

fn unpack(
    mut frame: Vec<u8>,
    threshold: Option<usize>,
    cache: Option<&ChunkCache>,
) -> Result<RelayFrame, WireError> {
    let Some(threshold) = threshold else {
        return Ok(frame.into());
    };

    let mut data = frame.as_slice();
    let declared = read_varint(&mut data)?;
    if declared == 0 {
        if data.is_empty() || data.len() >= threshold {
            return Err(WireError::Invalid("invalid uncompressed packet size"));
        }
        let size = data.len();
        let offset = frame.len() - size;
        frame.copy_within(offset.., 0);
        frame.truncate(size);
        return Ok(frame.into());
    }
    if !(1..=MAX_PACKET_DATA_SIZE as i32).contains(&declared) || (declared as usize) < threshold {
        return Err(WireError::Invalid("invalid decompressed packet size"));
    }

    if let Some(cache) = cache {
        let offset = frame.len() - data.len();
        return cache.decode(frame, offset, declared as usize);
    }
    Ok(inflate(data, declared as usize)?.into())
}

fn inflate(data: &[u8], declared: usize) -> Result<Vec<u8>, WireError> {
    // One spare byte distinguishes exact output from inflation past the limit.
    let mut packet = vec![0; declared + 1];
    let mut decoder = Decompress::new(true);
    let status = decoder
        .decompress(data, &mut packet, FlushDecompress::Finish)
        .map_err(WireError::codec)?;
    if status != Status::StreamEnd
        || decoder.total_in() != data.len() as u64
        || decoder.total_out() != declared as u64
    {
        return Err(WireError::Invalid("zlib stream length mismatch"));
    }
    packet.truncate(declared);
    add(&stats::DECOMPRESSIONS, 1);
    add(&stats::DECOMPRESS_OUT_BYTES, declared);
    Ok(packet)
}

// Keep large cipher operations and zlib off the socket executor. A permit
// travels with the actual job even when its connection is cancelled.
async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, WireError> + Send + 'static,
) -> Result<T, WireError> {
    static SLOTS: Semaphore = Semaphore::const_new(4);
    let slot = SLOTS.acquire().await.map_err(WireError::codec)?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        work()
    })
    .await
    .map_err(WireError::codec)?
}

const INLINE_BYTES: usize = 4096;
const INLINE_ZLIB: usize = 64 * 1024;
const BATCH_BYTES: usize = 64 * 1024;
const FRAME_LIMIT: usize = MAX_PACKET_SIZE as usize - 1;

/// One inbound byte stream. Cipher state spans frame boundaries, including
/// the length prefixes. Drop the connection after cancellation or an error.
pub struct FrameReader<R> {
    stream: R,
    cipher: Option<Box<cfb8::Decryptor<Aes128>>>,
    threshold: Option<usize>,
    last_size: usize,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    /// Begin with ordinary length-prefixed frames.
    pub fn new(stream: R) -> Self {
        Self {
            stream,
            cipher: None,
            threshold: None,
            last_size: 0,
        }
    }

    /// The underlying stream. Bytes read from it are lost to this reader.
    pub fn get_ref(&self) -> &R {
        &self.stream
    }

    /// Enable AES/CFB8 for the next byte, including bytes buffered by the reader.
    pub fn set_encryption(&mut self, key: &[u8; 16], iv: &[u8; 16]) -> Result<(), WireError> {
        if self.cipher.is_some() {
            return Err(WireError::Invalid("encryption already active"));
        }
        self.cipher = Some(Box::new(cfb8::Decryptor::new(key.into(), iv.into())));
        Ok(())
    }

    /// Expect compression headers from the next frame.
    pub fn set_compression(&mut self, threshold: usize) {
        self.threshold = Some(threshold);
    }

    /// Wire bytes consumed by the last successful read, including its length.
    pub fn last_size(&self) -> usize {
        self.last_size
    }

    /// Read one packet subject to the Java frame and inflation limits.
    pub async fn read(&mut self) -> Result<Vec<u8>, WireError> {
        self.read_bounded(FRAME_LIMIT).await
    }

    /// Apply a tighter wire limit before allocating the frame, e.g. during login.
    pub async fn read_bounded(&mut self, limit: usize) -> Result<Vec<u8>, WireError> {
        Ok(self.receive(limit, None).await?.into_packet())
    }

    /// Retain the original validated compression body for forwarding. Both
    /// size limits and the current connection threshold still apply on hits.
    pub async fn read_relay(&mut self, cache: &ChunkCache) -> Result<RelayFrame, WireError> {
        self.receive(FRAME_LIMIT, Some(cache)).await
    }

    async fn receive(
        &mut self,
        limit: usize,
        cache: Option<&ChunkCache>,
    ) -> Result<RelayFrame, WireError> {
        let mut prefix = [0; 3];
        let mut used = 0;
        for byte in &mut prefix {
            *byte = self.stream.read_u8().await?;
            if let Some(cipher) = &mut self.cipher {
                cipher.decrypt(std::slice::from_mut(byte));
            }
            used += 1;
            if *byte < 128 {
                break;
            }
        }
        let length = read_varint(&mut &prefix[..used])? as usize;
        if length == 0 || length > limit || length >= MAX_PACKET_SIZE as usize {
            return Err(WireError::Invalid("frame length out of range"));
        }
        let mut frame = vec![0; length];
        self.stream.read_exact(&mut frame).await?;
        self.last_size = used + length;
        add(&stats::FRAMES_READ, 1);
        add(&stats::WIRE_BYTES_READ, used + length);
        if self.cipher.is_some() {
            add(&stats::DECRYPTED_BYTES, used + length);
        }
        let threshold = self.threshold;
        let large_cipher = self.cipher.is_some() && length > INLINE_BYTES;
        if !large_cipher {
            if let Some(cipher) = &mut self.cipher {
                cipher.decrypt(&mut frame);
            }
            // Bound work by both the compressed size and the declared output.
            // A tiny compressed stream can expand into a multi-MiB packet.
            if threshold.is_none()
                || frame[0] == 0
                || (length <= INLINE_ZLIB
                    && read_varint(&mut frame.as_slice())? <= INLINE_ZLIB as i32)
            {
                return unpack(frame, threshold, cache);
            }
        }
        let mut cipher = self.cipher.take();
        let cache = cache.cloned();
        let (cipher, packet) = worker(move || {
            if large_cipher && let Some(cipher) = &mut cipher {
                cipher.decrypt(&mut frame);
            }
            Ok((cipher, unpack(frame, threshold, cache.as_ref())?))
        })
        .await?;
        self.cipher = cipher;
        Ok(packet)
    }
}

/// Ordered frame writer with independently negotiated encryption and compression.
/// A failed or cancelled write is terminal, because the cipher has advanced.
pub struct FrameWriter<W> {
    stream: W,
    cipher: Option<Box<cfb8::Encryptor<Aes128>>>,
    encoder: Option<Box<TCPNetworkEncoder<tokio::io::Sink>>>,
    scratch: Vec<u8>,
    draining: Option<(usize, usize)>,
    threshold: Option<usize>,
    last_size: usize,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    /// Start a plaintext connection.
    pub fn new(stream: W) -> Self {
        Self {
            stream,
            cipher: None,
            encoder: None,
            scratch: Vec::new(),
            draining: None,
            threshold: None,
            last_size: 0,
        }
    }

    /// Enable AES/CFB8 for the next length prefix and all following bytes.
    pub fn set_encryption(&mut self, key: &[u8; 16], iv: &[u8; 16]) -> Result<(), WireError> {
        if self.cipher.is_some() {
            return Err(WireError::Invalid("encryption already active"));
        }
        self.cipher = Some(Box::new(cfb8::Encryptor::new(key.into(), iv.into())));
        Ok(())
    }

    /// Send compression headers from the next packet.
    pub fn set_compression(&mut self, threshold: usize) {
        self.threshold = Some(threshold);
    }

    /// Wire bytes written by the last successful write.
    pub fn last_size(&self) -> usize {
        self.last_size
    }

    /// Frame, optionally compress, encrypt and fully write one packet.
    pub async fn write(&mut self, packet: Vec<u8>) -> Result<(), WireError> {
        self.write_batch(std::iter::once(packet.into())).await
    }

    /// Write complete frames in order, encrypting for this stream only. Flush
    /// at 64 KiB or before a large packet. A single legal oversized packet
    /// may exceed this target, but never the protocol frame limit.
    /// A failed or interrupted batch is terminal, even before the first flush.
    pub async fn write_batch(
        &mut self,
        frames: impl IntoIterator<Item = RelayFrame>,
    ) -> Result<(), WireError> {
        if self.draining.is_some() {
            return Err(WireError::Invalid("incomplete frame write"));
        }
        self.last_size = 0;
        let mut count = 0;
        for packet in frames {
            let size = packet.packet().len();
            if size == 0 {
                return Err(WireError::Invalid("missing packet ID"));
            }
            if count > 0 && self.scratch.len().saturating_add(size + 8) > BATCH_BYTES {
                self.flush_frames(count).await?;
                count = 0;
            }
            self.append(packet).await?;
            count += 1;
            if self.scratch.len() >= BATCH_BYTES {
                self.flush_frames(count).await?;
                count = 0;
            }
        }
        if count > 0 {
            self.flush_frames(count).await?;
        }
        Ok(())
    }

    async fn append(&mut self, packet: RelayFrame) -> Result<(), WireError> {
        let threshold = self.threshold;
        let len = packet.packet().len();
        if let Some(body) = packet.compressed(threshold) {
            write_varint(&mut self.scratch, body.len() as i32)?;
            self.scratch.extend_from_slice(body);
            return Ok(());
        }
        let compressed = threshold.is_some_and(|t| len >= t);
        let mut encoder = self
            .encoder
            .take()
            .unwrap_or_else(|| Box::new(TCPNetworkEncoder::new(tokio::io::sink())));
        let mut frame = std::mem::take(&mut self.scratch);
        let encode = move || {
            if let Some(threshold) = threshold {
                encoder.set_compression((threshold, Compression::fast().level()));
            }
            encoder
                .frame_packet(&packet.into_packet().into(), &mut frame)
                .map_err(WireError::codec)?;
            Ok((frame, encoder))
        };
        let (frame, encoder) = if compressed && len > INLINE_ZLIB {
            worker(encode).await?
        } else {
            encode()?
        };
        if compressed {
            add(&stats::COMPRESSIONS, 1);
            add(&stats::COMPRESS_IN_BYTES, len);
        }
        self.scratch = frame;
        if len <= BATCH_BYTES {
            self.encoder = Some(encoder);
        }
        Ok(())
    }

    async fn flush_frames(&mut self, count: usize) -> Result<(), WireError> {
        if let Some(mut cipher) = self.cipher.take() {
            let mut frame = std::mem::take(&mut self.scratch);
            let large = frame.len() > INLINE_BYTES;
            let encrypt = move || {
                cipher.encrypt(&mut frame);
                Ok((cipher, frame))
            };
            let (cipher, frame) = if large {
                worker(encrypt).await?
            } else {
                encrypt()?
            };
            self.cipher = Some(cipher);
            self.scratch = frame;
            add(&stats::ENCRYPTED_BYTES, self.scratch.len());
        }
        self.draining = Some((0, count));
        self.finish_pending().await?;
        Ok(())
    }

    /// Complete only the already encrypted part of a cancelled batch before
    /// a terminal disconnect. Never restart encryption or append to a partial
    /// frame. A cancellation during encoding leaves no resumable write.
    pub async fn finish_pending(&mut self) -> Result<Option<usize>, WireError> {
        let Some((offset, count)) = &mut self.draining else {
            return Ok(None);
        };
        while *offset < self.scratch.len() {
            // AsyncWriteExt::write is cancellation safe. Commit its byte
            // count before the next await, even across a short socket write.
            let written = self.stream.write(&self.scratch[*offset..]).await?;
            add(&stats::SOCKET_WRITES, 1);
            if written == 0 {
                return Err(WireError::Io(std::io::ErrorKind::WriteZero.into()));
            }
            *offset += written;
        }
        let count = *count;
        self.draining = None;
        self.last_size += self.scratch.len();
        add(&stats::FRAMES_WRITTEN, count);
        add(&stats::WIRE_BYTES_WRITTEN, self.scratch.len());
        if self.scratch.capacity() > BATCH_BYTES {
            self.scratch = Vec::new();
        } else {
            self.scratch.clear();
        }
        Ok(Some(count))
    }

    /// Release compressor and scratch space before a long idle period. The
    /// negotiated threshold and the continuous stream cipher are unchanged.
    pub fn release_buffers(&mut self) {
        if self.draining.is_none() {
            self.encoder = None;
            self.scratch = Vec::new();
        }
    }

    /// Flush outstanding bytes and close the write side.
    pub async fn shutdown(&mut self) -> Result<(), WireError> {
        Ok(self.stream.shutdown().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_disconnect_can_follow_a_partially_written_encrypted_batch()
    -> Result<(), WireError> {
        let (socket, client) = tokio::io::duplex(16);
        let mut writer = FrameWriter::new(socket);
        writer.set_encryption(&[3; 16], &[5; 16])?;
        tokio::select! {
            biased;
            _ = writer.write_batch([vec![3; 60].into(), vec![4; 120].into()]) => panic!("a blocked socket cannot finish"),
            () = std::future::ready(()) => {}
        }
        let mut reader = FrameReader::new(client);
        reader.set_encryption(&[3; 16], &[5; 16])?;
        let reason = crate::limbo::disconnect("Access suspended")?;
        let (_, _) = tokio::try_join!(
            async {
                assert_eq!(writer.finish_pending().await?, Some(2));
                writer.write(reason.clone()).await
            },
            async {
                assert_eq!(reader.read().await?, [3; 60]);
                assert_eq!(reader.read().await?, [4; 120]);
                assert_eq!(reader.read().await?, reason);
                Ok::<_, WireError>(())
            }
        )?;
        Ok(())
    }

    #[tokio::test]
    async fn stalled_writer_stops_pulling_frames_at_the_batch_limit() {
        let (socket, _slow_reader) = tokio::io::duplex(16);
        let mut writer = FrameWriter::new(socket);
        let pulled = std::cell::Cell::new(0);
        let frames = std::iter::repeat_with(|| {
            pulled.set(pulled.get() + 1);
            vec![1; 1024].into()
        })
        .take(4096);
        tokio::select! {
            biased;
            _ = writer.write_batch(frames) => panic!("a blocked socket cannot finish"),
            () = std::future::ready(()) => {}
        }
        assert!((1..=64).contains(&pulled.get()));
        assert!(writer.scratch.len() <= BATCH_BYTES);
    }

    #[tokio::test]
    async fn large_inflation_keeps_cipher_state_between_batches() -> Result<(), WireError> {
        let mut wire = vec![];
        let mut writer = FrameWriter::new(&mut wire);
        writer.set_compression(64);
        writer.set_encryption(&[12; 16], &[3; 16])?;
        let large = vec![3; INLINE_ZLIB + 1];
        writer
            .write_batch([vec![1].into(), large.clone().into(), vec![2].into()])
            .await?;
        assert!(writer.scratch.capacity() <= BATCH_BYTES);
        let mut reader = FrameReader::new(wire.as_slice());
        reader.set_compression(64);
        reader.set_encryption(&[12; 16], &[3; 16])?;
        assert_eq!(reader.read().await?, [1]);
        assert_eq!(reader.read().await?, large);
        assert_eq!(reader.read().await?, [2]);
        Ok(())
    }

    #[tokio::test]
    async fn encrypted_frames_keep_state_across_option_changes() -> Result<(), WireError> {
        let key = rand::random();
        let iv = rand::random();
        let mut wire = Vec::new();
        let mut writer = FrameWriter::new(&mut wire);
        writer.write(vec![5]).await?;
        writer.set_encryption(&key, &iv)?;
        assert!(writer.set_encryption(&key, &iv).is_err());
        writer.write(vec![7; 256]).await?;
        writer.set_compression(64);
        let noisy: Vec<u8> = (0..8192).map(|_| rand::random()).collect();
        for bytes in [&[1, 2][..], &[3; 64], &noisy, &[4; 8192]] {
            writer.write(bytes.to_vec()).await?;
        }
        let mut reader = FrameReader::new(tokio::io::BufReader::new(wire.as_slice()));
        assert_eq!(reader.read().await?, [5]);
        reader.set_encryption(&key, &iv)?;
        assert!(reader.set_encryption(&key, &iv).is_err());
        assert_eq!(reader.read().await?, [7; 256]);
        reader.set_compression(64);
        for bytes in [&[1, 2][..], &[3; 64], &noisy, &[4; 8192]] {
            assert_eq!(reader.read().await?, bytes);
        }
        Ok(())
    }

    #[tokio::test]
    async fn preallocation_and_inflation_limits_apply_to_streams() {
        let mut reader = FrameReader::new(&[0x81, 0x20][..]);
        assert!(matches!(
            reader.read_bounded(4096).await,
            Err(WireError::Invalid(_))
        ));
        for bytes in [&[4, 0x81, 0x80, 0x80, 4][..], &[2, 0, 1], &[0x80; 3]] {
            let mut reader = FrameReader::new(bytes);
            reader.set_compression(1);
            assert!(reader.read().await.is_err());
        }
    }

    #[tokio::test]
    async fn consecutive_frames_round_trip_across_thresholds() -> Result<(), WireError> {
        let packet = vec![0x21; 512];
        let mut bytes = vec![];
        let thresholds = [None, Some(513), Some(512), Some(0)];
        for threshold in thresholds {
            write_frame(&mut bytes, packet.clone(), threshold).await?;
        }
        let mut input = bytes.as_slice();
        for threshold in thresholds {
            assert_eq!(read_frame(&mut input, threshold).await?, packet);
        }
        assert!(input.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn rejects_invalid_lengths_and_compression() -> Result<(), WireError> {
        for mut input in [&[0][..], &[2, 1], &[0x80, 0x80, 0x80, 1]] {
            assert!(read_frame(&mut input, None).await.is_err());
        }
        // Uncompressed at threshold, or a compressed length beyond the limit.
        for mut input in [&[2, 0, 1][..], &[4, 0x81, 0x80, 0x80, 4]] {
            assert!(read_frame(&mut input, Some(1)).await.is_err());
        }
        let mut bytes = vec![];
        write_frame(&mut bytes, vec![1; 42], Some(1)).await?;
        assert!(read_frame(&mut bytes.as_slice(), Some(43)).await.is_err());
        bytes[1] = 41;
        assert!(read_frame(&mut bytes.as_slice(), Some(1)).await.is_err());
        Ok(())
    }
}
