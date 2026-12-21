//! Keep process-wide work counters isolated from other readers and writers.
use atoll_wire::{
    ChunkCache, FrameReader, FrameWriter, WireError, stats, write_frame, write_varint,
};
use pumpkin_data::packet::clientbound::play;

#[tokio::test]
async fn ordered_batch_reuses_only_validated_compression_bodies() -> Result<(), WireError> {
    let cache = ChunkCache::default();
    let mut packet = vec![];
    write_varint(&mut packet, play::LEVEL_CHUNK_WITH_LIGHT.0)?;
    packet.resize(32 * 1024, 17);
    let mut source = vec![];
    write_frame(&mut source, packet.clone(), Some(256)).await?;
    let before = stats::snapshot();
    let mut output = vec![];
    let mut writer = FrameWriter::new(&mut output);
    writer.set_compression(256);
    for _ in 0..4 {
        let mut reader = FrameReader::new(source.as_slice());
        reader.set_compression(256);
        let chunk = reader.read_relay(&cache).await?;
        assert_eq!(chunk.packet(), packet);
        writer.write_batch([chunk]).await?;
    }
    let after = stats::snapshot();
    assert_eq!(after.compressions, before.compressions);
    assert_eq!(after.decompressions - before.decompressions, 1);
    assert_eq!(output, source.repeat(4));

    // An incompatible peer must receive a correctly reframed packet.
    let mut reader = FrameReader::new(source.as_slice());
    reader.set_compression(256);
    let chunk = reader.read_relay(&cache).await?;
    let mut changed = Vec::new();
    let mut writer = FrameWriter::new(&mut changed);
    writer.set_compression(packet.len() + 1);
    writer.write_batch([chunk]).await?;
    let mut reader = FrameReader::new(changed.as_slice());
    reader.set_compression(packet.len() + 1);
    assert_eq!(reader.read().await?, packet);

    // Check negotiated constraints even for a byte-for-byte cache hit.
    let mut reader = FrameReader::new(source.as_slice());
    reader.set_compression(packet.len() + 1);
    assert!(reader.read_relay(&cache).await.is_err());
    let last = source.len() - 1;
    source[last] ^= 1;
    let mut reader = FrameReader::new(source.as_slice());
    reader.set_compression(256);
    assert!(reader.read_relay(&cache).await.is_err());

    let key = [14; 16];
    let iv = [8; 16];
    let before = stats::snapshot();
    let mut wire = Vec::new();
    let mut writer = FrameWriter::new(&mut wire);
    writer.set_encryption(&key, &iv)?;
    writer.set_compression(256);
    for batch in 0..16_u8 {
        writer
            .write_batch((0..64_u8).map(|i| vec![1, batch, i].into()))
            .await?;
    }
    let after = stats::snapshot();
    assert_eq!(after.frames_written - before.frames_written, 1024);
    assert_eq!(after.socket_writes - before.socket_writes, 16);
    let mut reader = FrameReader::new(wire.as_slice());
    reader.set_encryption(&key, &iv)?;
    reader.set_compression(256);
    for batch in 0..16_u8 {
        for i in 0..64_u8 {
            assert_eq!(reader.read().await?, [1, batch, i]);
        }
    }
    Ok(())
}
