//! Separate client connection control from input for an attached player.

use std::{borrow::Cow, io};

use pumpkin_protocol::{
    bedrock::{
        client::{CPlayStatus, CTransfer},
        network_stack_latency::NetworkStackLatency,
        server::{
            SActorEvent, SAnimate, SBlockActorData, SBlockPickRequest, SCommandRequest,
            SContainerClose, SDisconnect, SEmote, SEmoteList, SInteract, SInventoryTransaction,
            SItemStackRequest, SMobEquipment, SModalFormResponse, SPlayerAction, SPlayerAuthInput,
            SPlayerHotbar, SRequestAbility, SRequestChunkRadius, SResourcePackClientResponse,
            SRespawn, SSetLocalPlayerAsInitialized, SShowCredits, SStonecutterSetRecipe, SText,
        },
    },
    codec::{var_int::VarInt, var_uint::VarUInt, var_ulong::VarULong},
    packet::Packet,
    serial::{PacketRead, PacketReadSlice, PacketWrite},
};

use super::{encode, invalid, split};

/// Is this a disconnect? Both directions use the same packet number.
pub fn disconnected(packet: &[u8]) -> bool {
    split(packet).is_ok_and(|(id, _)| id == SDisconnect::PACKET_ID)
}

/// A player-specific refusal must not be retried on another game server.
/// Parse only the reason code. Backend diagnostic text stays private.
pub fn player_kick(packet: &[u8]) -> bool {
    player_refusal(packet).is_some()
}

/// A safe login explanation for a player-specific disconnect. Capacity,
/// shutdown and network errors still allow another destination.
pub fn player_refusal(packet: &[u8]) -> Option<&'static str> {
    let Ok((SDisconnect::PACKET_ID, mut body)) = split(packet) else {
        return None;
    };
    match VarInt::read(&mut body).ok()?.0 {
        43 => Some("You are already connected to this game server."),
        45 => Some("This game server does not allow you to join."),
        42 | 46 | 48..=50 | 55..=57 | 90 => Some("The game server refused your connection."),
        _ => None,
    }
}

/// Is this the server's signal that terrain is ready for the player?
pub fn spawned(packet: &[u8]) -> bool {
    split(packet).is_ok_and(|(id, data)| {
        id == CPlayStatus::PACKET_ID && data == (CPlayStatus::PlayerSpawn as i32).to_be_bytes()
    })
}

/// Check world readiness against the entity actually assigned to this client.
pub fn initialized(packet: &[u8], entity: u64) -> bool {
    split(packet).is_ok_and(|(id, mut data)| {
        id == SSetLocalPlayerAsInitialized::PACKET_ID
            && SSetLocalPlayerAsInitialized::read(&mut data)
                .is_ok_and(|ack| ack.player_id.0 == entity && data.is_empty())
    })
}

/// Convey a completed dimension change to the destination's normal load handler.
pub fn initialize(entity: u64) -> io::Result<Vec<u8>> {
    let mut packet = Vec::new();
    VarUInt(SSetLocalPlayerAsInitialized::PACKET_ID as u32).write(&mut packet)?;
    VarULong(entity).write(&mut packet)?;
    Ok(packet)
}

/// Remember the player's preferred radius for the next backend.
pub fn radius(packet: &[u8]) -> Option<i32> {
    let (SRequestChunkRadius::PACKET_ID, mut data) = split(packet).ok()? else {
        return None;
    };
    let radius = SRequestChunkRadius::read(&mut data).ok()?.chunk_radius.0;
    (data.is_empty() && radius > 0).then_some(radius)
}

/// Ask the destination to start streaming chunks with the saved radius.
pub fn request_radius(radius: i32) -> io::Result<Vec<u8>> {
    let mut packet = Vec::new();
    VarUInt(SRequestChunkRadius::PACKET_ID as u32).write(&mut packet)?;
    VarInt(radius).write(&mut packet)?;
    u8::try_from(radius).unwrap_or(u8::MAX).write(&mut packet)?;
    Ok(packet)
}

/// Read an empty-stack pack response. `Some(false)` requests the stack,
/// `Some(true)` completes negotiation, and `None` is an unrelated packet.
pub fn pack_response(packet: &[u8]) -> io::Result<Option<bool>> {
    let (SResourcePackClientResponse::PACKET_ID, mut data) = split(packet)? else {
        return Ok(None);
    };
    // Read just the two fields allowed for these responses. A client cannot
    // request downloads from an empty offer or supply an array of pack IDs.
    let response = VarUInt::read(&mut data)?.0;
    let _name = <&str>::read_slice(&mut data)?;
    if !data.is_empty() {
        return Err(invalid());
    }
    match u8::try_from(response).ok().and_then(|v| v.checked_add(1)) {
        Some(SResourcePackClientResponse::STATUS_HAVE_ALL_PACKS) => Ok(Some(false)),
        Some(SResourcePackClientResponse::STATUS_COMPLETED) => Ok(Some(true)),
        _ => Err(invalid()),
    }
}

/// Read the submitted command, leaving the choice of permitted commands to the edge.
pub fn command(packet: &[u8]) -> io::Result<Option<&str>> {
    let (SCommandRequest::PACKET_ID, mut data) = split(packet)? else {
        return Ok(None);
    };
    let request = SCommandRequest::read_slice(&mut data)?;
    match request.command {
        Cow::Borrowed(command) if !request.is_internal && data.is_empty() => {
            crate::chat::validate(command.strip_prefix('/').unwrap_or(command))
                .map_err(|_| invalid())?;
            Ok(Some(command))
        }
        _ => Err(invalid()),
    }
}

/// Run a command of the game server without anything from the client's own
/// packet. A client can claim any origin, and the connection already names
/// the player.
pub fn run_command(name: &str) -> io::Result<Vec<u8>> {
    let mut packet = Vec::new();
    VarUInt(SCommandRequest::PACKET_ID as u32).write(&mut packet)?;
    format!("/{name}").write(&mut packet)?;
    "player".write(&mut packet)?;
    packet.extend([0; 16]);
    "".write(&mut packet)?;
    0i64.write(&mut packet)?;
    false.write(&mut packet)?;
    "latest".write(&mut packet)?;
    Ok(packet)
}

/// Whether this is a command exactly as [`run_command`] writes it. A game
/// server takes no other one, so nothing that a client wrote gets through.
pub fn edge_command(packet: &[u8]) -> bool {
    command(packet).is_ok_and(|command| {
        command
            .and_then(|command| command.strip_prefix('/'))
            .is_some_and(|name| run_command(name).is_ok_and(|own| own == packet))
    })
}

/// Forward only known play input. Login, split-screen, resource packs, cache,
/// chat, commands and the one-time load acknowledgement belong to the edge.
pub fn play_input(packet: &[u8]) -> bool {
    if packet.len() > super::super::link::MAX_INPUT {
        return false;
    }
    split(packet).is_ok_and(|(id, _)| {
        matches!(
            id,
            SPlayerAuthInput::PACKET_ID
                | SRequestChunkRadius::PACKET_ID
                | SInventoryTransaction::PACKET_ID
                | SItemStackRequest::PACKET_ID
                | SInteract::PACKET_ID
                | SContainerClose::PACKET_ID
                | SShowCredits::PACKET_ID
                | SStonecutterSetRecipe::PACKET_ID
                | SPlayerAction::PACKET_ID
                | SRespawn::PACKET_ID
                | SAnimate::PACKET_ID
                | SActorEvent::PACKET_ID
                | SEmote::PACKET_ID
                | SEmoteList::PACKET_ID
                | SModalFormResponse::PACKET_ID
                | SBlockPickRequest::PACKET_ID
                | SBlockActorData::PACKET_ID
                | SRequestAbility::PACKET_ID
                | NetworkStackLatency::PACKET_ID
                | SMobEquipment::PACKET_ID
                | SPlayerHotbar::PACKET_ID
        )
    })
}

/// Display a plain system notice in the player's chat.
pub fn message(text: &str) -> io::Result<Vec<u8>> {
    encode(&SText::system_message(text.to_owned()))
}

/// Send a proxy latency probe while waiting for a backend.
pub fn keep_alive(timestamp: u64) -> io::Result<Vec<u8>> {
    encode(&NetworkStackLatency {
        timestamp,
        from_server: true,
    })
}

/// Ask a client to reconnect to a proxy-approved endpoint with a fresh world.
pub fn transfer(host: &str, port: u16) -> io::Result<Vec<u8>> {
    encode(&CTransfer::new(host.to_owned(), port, true))
}

/// Read a latency timestamp and its origin flag. Clients can echo the original
/// server flag or send an independent probe of their own.
pub fn latency(packet: &[u8]) -> Option<(u64, bool)> {
    let (NetworkStackLatency::PACKET_ID, mut data) = split(packet).ok()? else {
        return None;
    };
    let response = NetworkStackLatency::read(&mut data).ok()?;
    data.is_empty()
        .then_some((response.timestamp, response.from_server))
}
