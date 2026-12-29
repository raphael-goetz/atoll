use std::net::SocketAddr;

use pumpkin_protocol::{
    ConnectionState, VarInt,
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

use crate::{PROTOCOL_VERSION, WireError, decode, encode, read_frame, write_frame};

/// Server list details returned by the pinned Java server.
#[derive(Debug, PartialEq, Eq)]
pub struct Status {
    /// Advertised protocol number.
    pub protocol: i32,
    /// Advertised Java Edition version name.
    pub version: String,
    /// Message of the day rendered as plain text.
    pub motd: String,
    /// If true, both numeric fields below are placeholders set to zero.
    pub players_hidden: bool,
    /// Maximum player count advertised in the server list.
    pub max_players: u32,
    /// Currently connected players.
    pub online_players: u32,
}

/// Encode an unframed handshake selecting the status state on the pinned protocol.
pub fn status_handshake(host: &str, port: u16) -> Result<Vec<u8>, WireError> {
    status_handshake_with_protocol(host, port, PROTOCOL_VERSION)
}

/// Select status, including from clients that cannot join this protocol.
pub fn status_handshake_with_protocol(
    host: &str,
    port: u16,
    protocol: i32,
) -> Result<Vec<u8>, WireError> {
    encode(&SHandShake {
        protocol_version: VarInt(protocol),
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
        players: Option<Players>,
    }
    #[derive(Deserialize)]
    struct Version {
        protocol: i32,
        name: String,
    }
    #[derive(Deserialize)]
    struct Players {
        max: u32,
        #[serde(default)]
        online: u32,
    }

    let response = decode::<CStatusResponse>(packet)?;
    let status: Response = serde_json::from_str(&response.json_response)?;
    Ok(Status {
        protocol: status.version.protocol,
        version: status.version.name,
        motd: status.description.get_text(),
        players_hidden: status.players.is_none(),
        max_players: status.players.as_ref().map_or(0, |p| p.max),
        online_players: status.players.as_ref().map_or(0, |p| p.online),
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
    fn hidden_counts_round_trip() -> Result<(), WireError> {
        let packet = crate::edge::status_packet(&crate::edge::ServerStatus {
            description: serde_json::json!({"text": "Hidden"}),
            players: None,
            version: None,
            favicon: None,
        })?;
        let status = decode_status_response(&packet)?;
        assert!(status.players_hidden);
        assert_eq!(status.motd, "Hidden");
        assert_eq!((status.online_players, status.max_players), (0, 0));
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
                players_hidden: false,
                max_players: 8,
                online_players: 0,
            }
        );
        packet.push(0);
        assert!(decode_status_response(&packet).is_err());
        assert!(decode_status_response(&encode(&CPingResponse::new(0))?).is_err());
        Ok(())
    }
}
