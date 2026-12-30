//! Stock PlaySound and StopSound packets for pack events. A channel is
//! selected by the event identifier. The shared director owns all repeats.
use super::{BlockPos, PacketWrite, VarInt, VarULong, io};

/// Start one voice at a fixed point, or attach it to the receiving player.
pub fn play(
    name: &str,
    position: [f64; 3],
    volume: f32,
    pitch: f32,
    follow: Option<u64>,
) -> io::Result<Vec<u8>> {
    let mut packet = vec![86];
    name.write(&mut packet)?;
    let [x, y, z] = position.map(|coord| (coord * 8.) as i32);
    BlockPos::new(x, y, z).write(&mut packet)?;
    volume.write(&mut packet)?;
    pitch.write(&mut packet)?;
    VarInt(0).write(&mut packet)?; // No client-side loop.
    follow.is_some().write(&mut packet)?;
    packet.extend([0; 3]); // No server handle, playback offset or delay.
    follow.map(VarULong).write(&mut packet)?;
    Ok(packet)
}

/// Stop one exact event. Only a world transition should silence the whole mix.
pub fn stop(name: Option<&str>) -> io::Result<Vec<u8>> {
    let mut packet = vec![87];
    name.unwrap_or_default().write(&mut packet)?;
    name.is_none().write(&mut packet)?;
    false.write(&mut packet)?; // Leave the client's own legacy music alone.
    Ok(packet)
}
