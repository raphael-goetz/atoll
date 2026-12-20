use flate2::{Compression, Decompress, FlushDecompress, Status};
use pumpkin_protocol::{
    MAX_PACKET_DATA_SIZE, MAX_PACKET_SIZE, VarInt, java::packet_encoder::TCPNetworkEncoder,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};

use crate::{WireError, read_varint};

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
    let Some(threshold) = threshold else {
        return Ok(frame);
    };

    let mut data = frame.as_slice();
    let declared = read_varint(&mut data)?;
    if declared == 0 {
        if data.is_empty() || data.len() >= threshold {
            return Err(WireError::Invalid("invalid uncompressed packet size"));
        }
        return Ok(data.to_vec());
    }
    if !(1..=MAX_PACKET_DATA_SIZE as i32).contains(&declared) || (declared as usize) < threshold {
        return Err(WireError::Invalid("invalid decompressed packet size"));
    }

    // One spare byte distinguishes exact output from inflation past the limit.
    let mut packet = vec![0; declared as usize + 1];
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
    packet.truncate(declared as usize);
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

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
