use std::net::SocketAddr;

use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_protocol::{
    ClientPacket, ConnectionState, ServerPacket, VarInt,
    java::{
        client::status::{CPingResponse, CStatusResponse},
        server::{
            handshake::SHandShake,
            status::{SStatusPingRequest, SStatusRequest},
        },
    },
};
use pumpkin_util::text::TextComponent;
use serde::Deserialize;
use tokio::net::TcpStream;

use crate::{PROTOCOL_VERSION, WireError, read_frame, read_varint, write_frame};

/// Server list details returned by the pinned Java server.
#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    /// Advertised protocol number.
    pub protocol: i32,
    /// Advertised Java Edition version name.
    pub version: String,
    /// Message of the day rendered as plain text.
    pub motd: String,
    /// Maximum player count advertised in the server list.
    pub max_players: u32,
}

fn encode(packet: &impl ClientPacket) -> Result<Vec<u8>, WireError> {
    let mut bytes = Vec::new();
    packet
        .write_packet(&CURRENT_MC_VERSION, &mut bytes)
        .map_err(WireError::codec)?;
    Ok(bytes)
}

fn decode<'a, P: ServerPacket<'a>>(mut packet: &'a [u8]) -> Result<P, WireError> {
    if read_varint(&mut packet)? != P::to_id(CURRENT_MC_VERSION) {
        return Err(WireError::Invalid("unexpected status packet ID"));
    }
    let result = P::read(&mut packet, &CURRENT_MC_VERSION).map_err(WireError::codec)?;
    if !packet.is_empty() {
        return Err(WireError::Invalid("trailing status packet data"));
    }
    Ok(result)
}

/// Encode an unframed handshake selecting the status state on the pinned protocol.
pub fn status_handshake(host: &str, port: u16) -> Result<Vec<u8>, WireError> {
    encode(&SHandShake {
        protocol_version: VarInt(PROTOCOL_VERSION),
        server_address: host.into(),
        server_port: port,
        next_state: ConnectionState::Status,
    })
}

/// Encode an unframed status request for an already handshaken connection.
pub fn status_request() -> Result<Vec<u8>, WireError> {
    encode(&SStatusRequest)
}

/// Decode a status packet, including its ID, after removing frame headers.
pub fn decode_status_response(packet: &[u8]) -> Result<Status, WireError> {
    #[derive(Deserialize)]
    struct Response {
        version: Version,
        description: TextComponent,
        players: Players,
    }
    #[derive(Deserialize)]
    struct Version {
        protocol: i32,
        name: String,
    }
    #[derive(Deserialize)]
    struct Players {
        max: u32,
    }

    let response = decode::<CStatusResponse>(packet)?;
    let status: Response = serde_json::from_str(&response.json_response)?;
    Ok(Status {
        protocol: status.version.protocol,
        version: status.version.name,
        motd: status.description.get_text(),
        max_players: status.players.max,
    })
}

/// Query server status and verify the ping echo without logging in.
///
/// The caller controls the overall deadline, for example with Tokio's `timeout`.
pub async fn ping(address: SocketAddr) -> Result<Status, WireError> {
    let mut stream = TcpStream::connect(address).await?;
    let handshake = status_handshake(&address.ip().to_string(), address.port())?;
    write_frame(&mut stream, handshake, None).await?;
    write_frame(&mut stream, status_request()?, None).await?;
    let status = decode_status_response(&read_frame(&mut stream, None).await?)?;

    let request = SStatusPingRequest { payload: 1 };
    write_frame(&mut stream, encode(&request)?, None).await?;
    let pong = decode::<CPingResponse>(&read_frame(&mut stream, None).await?)?;
    if pong.payload != request.payload {
        return Err(WireError::Invalid("incorrect pong echo"));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GAME_VERSION;

    #[test]
    fn status_handshake_and_request_round_trip() -> Result<(), WireError> {
        let handshake = decode::<SHandShake>(&status_handshake("localhost", 25565)?)?;
        assert_eq!(&*handshake.server_address, "localhost");
        assert_eq!(handshake.server_port, 25565);
        assert_eq!(handshake.protocol_version.0, PROTOCOL_VERSION);
        assert_eq!(handshake.next_state, ConnectionState::Status);
        decode::<SStatusRequest>(&status_request()?)?;
        Ok(())
    }

    #[test]
    fn status_response_round_trips_rich_text_and_rejects_trailing_data() -> Result<(), WireError> {
        let json = serde_json::json!({
            "version": { "name": GAME_VERSION, "protocol": PROTOCOL_VERSION },
            "description": { "text": "Atoll", "extra": [" 🌊"] },
            "players": { "max": 8, "online": 0 },
        });
        let mut packet = encode(&CStatusResponse::new(json.to_string()))?;
        assert_eq!(
            decode_status_response(&packet)?,
            Status {
                protocol: PROTOCOL_VERSION,
                version: GAME_VERSION.into(),
                motd: "Atoll 🌊".into(),
                max_players: 8,
            }
        );
        packet.push(0);
        assert!(decode_status_response(&packet).is_err());
        assert!(decode_status_response(&encode(&CPingResponse::new(0))?).is_err());
        Ok(())
    }
}
