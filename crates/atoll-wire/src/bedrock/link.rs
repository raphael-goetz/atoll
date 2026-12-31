//! Private transport after the signed seat offer. A zero-length Java frame
//! is invalid, so the first byte selects the link without consuming a Java
//! handshake. Both peers prove the forwarding key on this socket. Each
//! direction has its own ordered MAC state, bound to this header and both
//! challenges. The managed listener permits only local handoffs.

use atoll_types::{PlayerId, Timestamp, players::SessionEpoch};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{io, net::SocketAddr};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Marker following a successful seat offer. Never a valid Java frame.
pub const MARKER: u8 = 0;
const MAGIC: [u8; 4] = [MARKER, b'B', b'E', 2];
const MAX_HEADER: usize = 8 << 20;
/// Largest single play input the proxy may forward, including its packet ID.
pub const MAX_INPUT: usize = 256 << 10;
const MAX_OUTPUT: usize = 8 << 20;
const TAG: usize = 32;
type Signer = Hmac<Sha256>;

/// Numbering fixed when the client first enters a world.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tables {
    blocks: [u8; 32],
    items: [u8; 32],
}

impl Tables {
    /// Bind both halves to the same index and its companion archive.
    pub fn with_resources(self, pin: Option<super::world::resources::Pin>) -> Self {
        use sha2::Digest;
        let Some(pin) = pin else {
            return self;
        };
        let bind = |base: [u8; 32]| -> [u8; 32] {
            Sha256::new()
                .chain_update(base)
                .chain_update(pin.index)
                .chain_update(pin.archive)
                .finalize()
                .into()
        };
        Self::new(bind(self.blocks), bind(self.items))
    }

    /// Fingerprints of the exact block and item numbering sent at first spawn.
    pub const fn new(blocks: [u8; 32], items: [u8; 32]) -> Self {
        Self { blocks, items }
    }

    /// Decode the first authenticated reply from [`Link::receive`] after
    /// checking for a player-specific refusal.
    pub fn from_reply(frame: &[u8]) -> io::Result<Self> {
        if frame.len() != 66 || frame[..2] != [MARKER, b'T'] {
            return Err(refused());
        }
        Ok(Self::new(
            frame[2..34].try_into().map_err(|_| refused())?,
            frame[34..].try_into().map_err(|_| refused())?,
        ))
    }
}

/// The current engine's built-in tables. Custom registries need their own
/// fingerprints before they can be used across a switch.
pub const TABLES: Tables = Tables {
    blocks: *include_bytes!(concat!(env!("OUT_DIR"), "/blocks.sha256")),
    items: *include_bytes!(concat!(env!("OUT_DIR"), "/items.sha256")),
};

/// Session data the client cannot supply over the private connection.
/// Kept out of Debug output because this includes private player data.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    /// Account identifier derived by the proxy.
    pub player: PlayerId,
    /// Marked name used in the shared world.
    pub name: String,
    /// Xbox account number, zero when unavailable in local development.
    pub xuid: u64,
    /// The proxy verified the account with Xbox.
    pub verified: bool,
    /// Original transport peer.
    pub address: SocketAddr,
    /// Signed client data JSON, including skin, language and input device.
    pub client_data: String,
    /// Session owner from the signed offer on this stream.
    pub epoch: SessionEpoch,
    /// Exclusive deadline of the same offer.
    pub expires_at: Timestamp,
    /// Admission role from the offer.
    pub spectator: bool,
    /// Player number retained for the lifetime of the public connection.
    pub entity: i32,
    /// Dimension currently visible to the client, absent on first entry.
    pub dimension: Option<i32>,
    /// Identifies the block and item numbering established at first join.
    pub tables: Tables,
    /// Immutable destination pack and index, selected by the authenticated proxy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<super::world::resources::Pin>,
}

impl Header {
    /// Check against the independent, authenticated seat on this same socket.
    pub fn matches(
        &self,
        player: PlayerId,
        epoch: SessionEpoch,
        expires_at: Timestamp,
        spectator: bool,
    ) -> bool {
        self.player == player
            && self.epoch == epoch
            && self.expires_at == expires_at
            && self.spectator == spectator
            && self.expires_at > Timestamp::now()
            && self.entity >= 1 << 30
            && self.dimension.is_none_or(|id| (0..=2).contains(&id))
            && (!self.verified || self.xuid != 0)
    }

    /// A new connection can learn any tables. A running client cannot replace
    /// the numbering in place, even if only one of the two tables changed.
    pub fn compatible_with(&self, destination: Tables) -> bool {
        self.dimension.is_none() || self.tables == destination
    }
}

fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Bedrock forwarding refused",
    )
}

fn transcript(key: &[u8], client: &[u8; 32], server: &[u8; 32]) -> io::Result<Signer> {
    if key.len() < 32 {
        return Err(refused());
    }
    let mut mac = Signer::new_from_slice(key).map_err(|_| refused())?;
    mac.update(b"atoll/bedrock/v2/");
    mac.update(client);
    mac.update(server);
    Ok(mac)
}

fn signed(base: &Signer, label: u8, data: &[u8]) -> Signer {
    let mut mac = base.clone();
    mac.update(&[label]);
    mac.update(data);
    mac
}

/// Authenticated full-duplex game packets, each including its Bedrock packet
/// ID. There is no public batch framing or compression on this side.
pub struct Link<S> {
    socket: S,
    input: Direction,
    output: Direction,
    prefix: [u8; 4],
    body: Vec<u8>,
    filled: usize,
}

struct Direction {
    mac: Signer,
    next: u64,
    limit: usize,
}

impl Direction {
    fn new(base: &Signer, label: u8, limit: usize) -> Self {
        Self {
            mac: signed(base, label, &[]),
            next: 0,
            limit,
        }
    }

    fn packet(&mut self, data: &[u8]) -> io::Result<Signer> {
        if data.is_empty() || data.len() > self.limit {
            return Err(refused());
        }
        let mut mac = self.mac.clone();
        mac.update(&self.next.to_be_bytes());
        self.next = self.next.checked_add(1).ok_or_else(refused)?;
        mac.update(data);
        Ok(mac)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Link<S> {
    fn new(socket: S, header: Signer, proxy: bool) -> Self {
        let to_game = Direction::new(&header, 3, MAX_INPUT);
        let to_player = Direction::new(&header, 4, MAX_OUTPUT);
        let (input, output) = if proxy {
            (to_player, to_game)
        } else {
            (to_game, to_player)
        };
        Self {
            socket,
            input,
            output,
            prefix: [0; 4],
            body: Vec::new(),
            filled: 0,
        }
    }

    /// Proxy end. Verify the backend before disclosing the player's data.
    pub async fn connect(mut socket: S, key: &[u8], header: &Header) -> io::Result<Self> {
        let client: [u8; 32] = rand::random();
        socket.write_all(&MAGIC).await?;
        socket.write_all(&client).await?;
        let mut server = [0; 32];
        let mut proof = [0; TAG];
        socket.read_exact(&mut server).await?;
        socket.read_exact(&mut proof).await?;
        let mac = transcript(key, &client, &server)?;
        signed(&mac, 1, &[])
            .verify_slice(&proof)
            .map_err(|_| refused())?;
        let data = serde_json::to_vec(header).map_err(|_| refused())?;
        if data.len() > MAX_HEADER {
            return Err(refused());
        }
        let signed_header = signed(&mac, 2, &data);
        socket.write_u32(data.len() as u32).await?;
        socket.write_all(&data).await?;
        socket
            .write_all(&signed_header.clone().finalize().into_bytes())
            .await?;
        Ok(Self::new(socket, signed_header, true))
    }

    /// Authenticate before decoding. Also check [Header::matches] against the seat.
    pub async fn accept(mut socket: S, key: &[u8]) -> io::Result<(Self, Header)> {
        let mut magic = [0; 4];
        socket.read_exact(&mut magic).await?;
        if magic != MAGIC {
            return Err(refused());
        }
        let mut client = [0; 32];
        socket.read_exact(&mut client).await?;
        let server: [u8; 32] = rand::random();
        let mac = transcript(key, &client, &server)?;
        socket.write_all(&server).await?;
        socket
            .write_all(&signed(&mac, 1, &[]).finalize().into_bytes())
            .await?;
        let length = socket.read_u32().await? as usize;
        if !(1..=MAX_HEADER).contains(&length) {
            return Err(refused());
        }
        let mut data = vec![0; length];
        let mut tag = [0; TAG];
        socket.read_exact(&mut data).await?;
        socket.read_exact(&mut tag).await?;
        let signed_header = signed(&mac, 2, &data);
        signed_header
            .clone()
            .verify_slice(&tag)
            .map_err(|_| refused())?;
        let header = serde_json::from_slice(&data).map_err(|_| refused())?;
        Ok((Self::new(socket, signed_header, false), header))
    }

    /// First authenticated reply after checking the seat and profile. Send
    /// this even when the incumbent world would require a fresh connection.
    pub async fn send_tables(&mut self, tables: Tables) -> io::Result<()> {
        let mut frame = [0; 66];
        frame[..2].copy_from_slice(&[MARKER, b'T']);
        frame[2..34].copy_from_slice(&tables.blocks);
        frame[34..].copy_from_slice(&tables.items);
        self.send(&frame).await
    }

    /// Only a signed table reply can trigger a reconnect. A disconnect,
    /// malformed control frame or ordinary game packet is a failed placement.
    pub async fn receive_tables(&mut self) -> io::Result<Tables> {
        Tables::from_reply(&self.receive().await?)
    }

    /// A cancelled write ends the connection. Never append a second frame.
    pub async fn send(&mut self, packet: &[u8]) -> io::Result<()> {
        let tag = self.output.packet(packet)?.finalize().into_bytes();
        self.socket.write_u32(packet.len() as u32).await?;
        self.socket.write_all(packet).await?;
        self.socket.write_all(&tag).await
    }

    /// Cancellation safe, including partial length, packet and tag reads.
    /// A malformed frame is terminal.
    pub async fn receive(&mut self) -> io::Result<Vec<u8>> {
        while self.filled < 4 {
            let count = self.socket.read(&mut self.prefix[self.filled..]).await?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.filled += count;
        }
        let length = u32::from_be_bytes(self.prefix) as usize;
        if !(1..=self.input.limit).contains(&length) {
            return Err(refused());
        }
        self.body.resize(length + TAG, 0);
        while self.filled < 4 + length + TAG {
            let count = self.socket.read(&mut self.body[self.filled - 4..]).await?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.filled += count;
        }
        let (packet, tag) = self.body.split_at(length);
        self.input
            .packet(packet)?
            .verify_slice(tag)
            .map_err(|_| refused())?;
        self.filled = 0;
        self.body.truncate(length);
        Ok(std::mem::take(&mut self.body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::Ipv4Addr, time::Duration};
    use tokio::io::{DuplexStream, duplex};

    fn header() -> io::Result<Header> {
        Ok(Header {
            player: PlayerId(uuid::Uuid::from_u128(42)),
            name: ".Visitor".into(),
            verified: false,
            xuid: 0,
            address: (Ipv4Addr::LOCALHOST, 1234).into(),
            client_data: "{}".into(),
            entity: 1 << 30,
            epoch: SessionEpoch::generate(),
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(30))
                .ok_or_else(refused)?,
            spectator: false,
            dimension: Some(0),
            tables: TABLES,
            resources: None,
        })
    }

    async fn pair() -> io::Result<(Link<DuplexStream>, Link<DuplexStream>)> {
        let (a, b) = duplex(1024);
        let key: [u8; 32] = rand::random();
        let data = header()?;
        let (proxy, (game, mut read)) =
            tokio::try_join!(Link::connect(a, &key, &data), Link::accept(b, &key))?;
        assert!(read.matches(data.player, data.epoch, data.expires_at, false));
        assert!(!read.matches(
            data.player,
            SessionEpoch::generate(),
            data.expires_at,
            false
        ));
        assert!(!read.matches(data.player, data.epoch, data.expires_at, true));
        assert!(read.compatible_with(TABLES));
        read.tables.items[0] ^= 1;
        assert!(!read.compatible_with(TABLES));
        read.dimension = None;
        assert!(read.compatible_with(TABLES));
        Ok((proxy, game))
    }

    #[tokio::test]
    async fn a_registry_change_needs_a_signed_table_reply() -> io::Result<()> {
        let (mut proxy, mut game) = pair().await?;
        let mut next = TABLES;
        next.blocks[0] ^= 1;
        game.send_tables(next).await?;
        let received = proxy.receive_tables().await?;
        assert!(received == next);
        assert!(!header()?.compatible_with(received));
        game.send(&[0; 66]).await?;
        assert!(proxy.receive_tables().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn bidirectional_packets_survive_a_cancelled_partial_read() -> io::Result<()> {
        let (mut proxy, mut game) = pair().await?;
        proxy.socket.write_all(&[0, 0]).await?;
        tokio::select! {
            biased;
            _ = game.receive() => return Err(refused()),
            () = std::future::ready(()) => {}
        }
        let packet = [1, 2, 3];
        let tag = proxy.output.packet(&packet)?.finalize().into_bytes();
        proxy.socket.write_all(&[0, 3, 1, 2, 3]).await?;
        proxy.socket.write_all(&tag).await?;
        assert_eq!(game.receive().await?, packet);
        game.send(&[4, 5]).await?;
        assert_eq!(proxy.receive().await?, [4, 5]);
        proxy.socket.write_all(&[0, 0, 0, 3, 1, 2, 3]).await?;
        proxy.socket.write_all(&tag).await?;
        assert!(game.receive().await.is_err(), "replayed a signed frame");
        Ok(())
    }

    #[tokio::test]
    async fn refuses_wrong_key_before_profile_and_tampered_header_before_decode() -> io::Result<()>
    {
        let data = header()?;
        let (a, b) = duplex(1024);
        let (client, server) =
            tokio::join!(Link::connect(a, &[1; 32], &data), Link::accept(b, &[2; 32]));
        assert!(client.is_err() && server.is_err());
        let (mut client, server) = duplex(1024);
        let key = [2; 32];
        let lie = async {
            client.write_all(&MAGIC).await?;
            client.write_all(&[1; 32]).await?;
            let mut proof = [0; 64];
            client.read_exact(&mut proof).await?;
            let data = serde_json::to_vec(&data).map_err(|_| refused())?;
            client.write_u32(data.len() as u32).await?;
            client.write_all(&data).await?;
            client.write_all(&[0; 32]).await
        };
        let (sent, result) = tokio::join!(lie, Link::accept(server, &key));
        sent?;
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
        Ok(())
    }

    #[tokio::test]
    async fn oversized_input_is_rejected_from_its_length_alone() -> io::Result<()> {
        let (mut proxy, mut game) = pair().await?;
        proxy.socket.write_u32(MAX_INPUT as u32 + 1).await?;
        assert!(game.receive().await.is_err());
        assert_eq!(game.body.capacity(), 0);
        Ok(())
    }
}
