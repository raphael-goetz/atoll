//! Bedrock's free camera and fades, scoped to one viewer. The scene timeline
//! already splits long moves and rotations into short linear segments.
use super::{PacketWrite, VarUInt, io};

/// The only custom preset in the connection's table. It inherits the stock
/// free camera, without changing input, FOV, aim assist or player effects.
pub fn presets() -> io::Result<Vec<u8>> {
    let mut packet = Vec::new();
    VarUInt(198).write(&mut packet)?;
    VarUInt(1).write(&mut packet)?;
    "atoll:scene".write(&mut packet)?;
    "minecraft:free".write(&mut packet)?;
    packet.extend([0; 20]); // Absent position through control scheme.
    packet.extend([0, 0]); // No inherited rotation, no starting rotation.
    Ok(packet)
}

pub(super) const INSTRUCTION: i32 = 300;

fn instruction() -> io::Result<Vec<u8>> {
    let mut packet = Vec::new();
    VarUInt(INSTRUCTION as u32).write(&mut packet)?;
    Ok(packet)
}

/// Set a point immediately or ease to it over a number of server ticks.
pub fn point(at: [f32; 3], pitch: f32, yaw: f32, ticks: u8) -> io::Result<Vec<u8>> {
    let mut packet = instruction()?;
    packet.push(1); // Set
    packet.extend(0_u32.to_le_bytes()); // atoll:scene
    (ticks != 0).write(&mut packet)?;
    if ticks != 0 {
        packet.push(0); // Linear
        (f32::from(ticks) / 20.).write(&mut packet)?;
    }
    packet.push(1);
    for value in at {
        value.write(&mut packet)?;
    }
    packet.push(1);
    pitch.write(&mut packet)?;
    yaw.write(&mut packet)?;
    packet.extend([0; 5]); // No facing, offsets, default or rotation override.
    packet.extend([0; 8]); // Clear through DetachFromEntity.
    Ok(packet)
}

/// Restore the first- or third-person view the player had before the scene.
pub fn clear() -> io::Result<Vec<u8>> {
    let mut packet = instruction()?;
    packet.extend([0, 1, 1]); // No Set, Clear(true).
    packet.extend([0; 7]);
    Ok(packet)
}

/// Fade through black without covering or replacing the current title.
pub fn fade(ticks: [u32; 3]) -> io::Result<Vec<u8>> {
    let mut packet = instruction()?;
    packet.extend([0, 0, 1, 1]); // Fade with explicit timing.
    for duration in ticks {
        (duration as f32 / 20.).write(&mut packet)?;
    }
    packet.push(1);
    packet.extend([0; 12]); // Black RGB.
    packet.extend([0; 6]);
    Ok(packet)
}
