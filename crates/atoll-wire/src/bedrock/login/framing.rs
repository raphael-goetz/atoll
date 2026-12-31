//! NetherNet transports a Bedrock batch without the outer 0xfe byte.

use std::io::Write;

use flate2::{Compression, Decompress, FlushDecompress, Status, write::DeflateEncoder};
use pumpkin_protocol::{
    MAX_PACKET_DATA_SIZE, Packet,
    bedrock::{
        client::{disconnect::CDisconnect, network_settings::CNetworkSettings},
        packet_encoder::BedrockBatchEncoder,
        server::{SClientCacheStatus, SLogin, SRequestNetworkSettings},
    },
    codec::var_uint::VarUInt,
    serial::PacketRead,
};

use super::{LoginError, PROTOCOL};

const THRESHOLD: u16 = 256;
// NetherNet's count of remaining fragments is one byte.
const MAX_FRAME: usize = 256 * 10_000;
const MAX_PACKETS: usize = 512;

fn check_version(version: i32) -> Result<(), LoginError> {
    match version.cmp(&PROTOCOL) {
        std::cmp::Ordering::Less => Err(LoginError::Older),
        std::cmp::Ordering::Greater => Err(LoginError::Newer),
        std::cmp::Ordering::Equal => Ok(()),
    }
}

fn varuint(input: &mut &[u8]) -> Result<u32, LoginError> {
    let before = input.len();
    let value = VarUInt::read(input).map_err(|_| LoginError::Malformed)?;
    if before - input.len() != value.written_size() {
        return Err(LoginError::Malformed);
    }
    Ok(value.0)
}

fn take<'a>(input: &mut &'a [u8]) -> Result<&'a [u8], LoginError> {
    let size = varuint(input)? as usize;
    let (packet, rest) = input.split_at_checked(size).ok_or(LoginError::Malformed)?;
    *input = rest;
    Ok(packet)
}

// A private visit has exactly one seat. Split-screen players must never
// inherit the primary player's admission, even inside a coalesced batch.
fn id(input: &mut &[u8]) -> Result<i32, LoginError> {
    let id = varuint(input)?;
    if !(1..=0x3ff).contains(&id) {
        return Err(LoginError::Malformed);
    }
    Ok(id as i32)
}

/// Check the first uncompressed batch and return a complete settings reply.
/// A caller should flush a pre-negotiation disconnect on a version error.
pub fn settings(batch: &[u8]) -> Result<Vec<u8>, LoginError> {
    settings_for(requested_protocol(batch)?)
}

/// Read the version before deciding if this server supports it.
pub fn requested_protocol(mut batch: &[u8]) -> Result<i32, LoginError> {
    let mut packet = take(&mut batch)?;
    match id(&mut packet)? {
        SRequestNetworkSettings::PACKET_ID => {}
        SLogin::PACKET_ID => return Err(LoginError::Version),
        _ => return Err(LoginError::Malformed),
    }
    let request = SRequestNetworkSettings::read(&mut packet).map_err(|_| LoginError::Malformed)?;
    if !batch.is_empty() || !packet.is_empty() {
        return Err(LoginError::Malformed);
    }
    Ok(request.client_network_version)
}

/// Build settings only for a compatible request.
pub fn settings_for(protocol: i32) -> Result<Vec<u8>, LoginError> {
    check_version(protocol)?;
    let reply = CNetworkSettings {
        compression_threshold: THRESHOLD,
        compression_algorithm: 0,
        client_throttle_enabled: false,
        client_throttle_threshold: 0,
        client_throttle_scalar: 0.0,
        sctp_recovery_profile: CNetworkSettings::SCTP_RECOVERY_PROFILE_FAST,
    };
    let encoded = BedrockBatchEncoder::new()
        .serialize_packet(&reply)
        .map_err(|_| LoginError::Malformed)?;
    Ok(encoded[1..].to_vec())
}

/// A complete batch that displays the explanation before closing the session.
/// Set `negotiated` once the network settings reply has been sent.
pub fn disconnect(message: &str, negotiated: bool) -> Result<Vec<u8>, LoginError> {
    let mut encoder = BedrockBatchEncoder::new();
    if negotiated {
        encoder.set_compression((usize::from(THRESHOLD), Compression::fast().level()));
    }
    let packet = CDisconnect::new(55, message.to_owned());
    let encoded = encoder
        .serialize_packet(&packet)
        .map_err(|_| LoginError::Malformed)?;
    Ok(encoded[1..].to_vec())
}

/// Frame one packet, including its VarUInt ID, after network settings.
pub fn encode(packet: &[u8]) -> Result<Vec<u8>, LoginError> {
    let mut input = packet;
    id(&mut input)?;
    if packet.len() > MAX_PACKET_DATA_SIZE {
        return Err(LoginError::Malformed);
    }
    let length = VarUInt(packet.len() as u32);
    if packet.len() + length.written_size() > MAX_PACKET_DATA_SIZE {
        return Err(LoginError::Malformed);
    }
    if packet.len() < usize::from(THRESHOLD) {
        let mut batch = Vec::with_capacity(1 + length.written_size() + packet.len());
        batch.push(0xff);
        length
            .encode(&mut batch)
            .map_err(|_| LoginError::Malformed)?;
        batch.extend_from_slice(packet);
        return Ok(batch);
    }
    let mut encoder = DeflateEncoder::new(vec![0], Compression::fast());
    length
        .encode(&mut encoder)
        .map_err(|_| LoginError::Malformed)?;
    encoder
        .write_all(packet)
        .map_err(|_| LoginError::Malformed)?;
    let batch = encoder.finish().map_err(|_| LoginError::Malformed)?;
    if batch.len() > MAX_FRAME {
        return Err(LoginError::Malformed);
    }
    Ok(batch)
}

// The standard Read adapter also ends at input EOF. Check StreamEnd explicitly
// so a truncated last block cannot deliver a complete-looking packet prefix.
fn inflate(input: &[u8]) -> Result<Vec<u8>, LoginError> {
    let mut stream = Decompress::new(false);
    let mut bytes = Vec::new();
    let mut scratch = [0; 8192];
    loop {
        let offset = stream.total_in() as usize;
        let status = stream
            .decompress(&input[offset..], &mut scratch, FlushDecompress::None)
            .map_err(|_| LoginError::Malformed)?;
        let written = stream.total_out() as usize - bytes.len();
        if written + bytes.len() > MAX_PACKET_DATA_SIZE {
            return Err(LoginError::Malformed);
        }
        bytes.extend_from_slice(&scratch[..written]);
        if status == Status::StreamEnd && stream.total_in() as usize == input.len() {
            return Ok(bytes);
        }
        if status == Status::StreamEnd || (written == 0 && stream.total_in() as usize == offset) {
            return Err(LoginError::Malformed);
        }
    }
}

/// Validate a complete post-settings batch before releasing any packets.
/// Each packet starts with its VarUInt ID and contains no length prefix.
pub fn decode(batch: &[u8]) -> Result<Vec<Vec<u8>>, LoginError> {
    if batch.len() > MAX_FRAME {
        return Err(LoginError::Malformed);
    }
    let inflated;
    let mut input = match batch {
        [0, rest @ ..] => {
            inflated = inflate(rest)?;
            inflated.as_slice()
        }
        [0xff, rest @ ..] => rest,
        _ => return Err(LoginError::Malformed),
    };
    let mut packets = Vec::new();
    while !input.is_empty() {
        if packets.len() >= MAX_PACKETS {
            return Err(LoginError::Malformed);
        }
        let packet = take(&mut input)?;
        let mut header = packet;
        id(&mut header)?;
        packets.push(packet.to_vec());
    }
    if packets.is_empty() {
        return Err(LoginError::Malformed);
    }
    Ok(packets)
}

pub(super) fn login(batch: &[u8]) -> Result<SLogin, LoginError> {
    let packets = decode(batch)?;
    let packet = match packets.as_slice() {
        [login] => login,
        // A phone can send its cache capability at login. We send complete
        // chunks either way. Never consume a second login or early play
        // input as if it were the cache flag.
        [login, cache] => {
            let mut data = cache.as_slice();
            if id(&mut data)? != SClientCacheStatus::PACKET_ID || !matches!(data, [0 | 1]) {
                return Err(LoginError::Malformed);
            }
            login
        }
        _ => return Err(LoginError::Malformed),
    };
    let mut input = packet.as_slice();
    if id(&mut input)? != SLogin::PACKET_ID {
        return Err(LoginError::Malformed);
    }
    let mut body = input;
    let protocol = i32::read_be(&mut body).map_err(|_| LoginError::Malformed)?;
    check_version(protocol)?;
    // Check the whole connection-request length before allocating its JWTs.
    if varuint(&mut body)? as usize != body.len() {
        return Err(LoginError::Malformed);
    }
    SLogin::read(&mut input).map_err(|_| LoginError::Malformed)
}
