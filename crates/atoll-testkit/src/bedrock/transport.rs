//! Direct address signalling and the two NetherNet data channels.
use bytes::BytesMut;
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
};
use tokio::sync::Notify;
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        RTCSessionDescription,
    },
};

use super::{
    BotOptions, Error, Result,
    identity::{self, Identity},
};

const SEGMENT: usize = 10_000;
const SDP_LIMIT: usize = 1 << 20;
type Channel = Arc<dyn DataChannel>;

async fn body(mut response: reqwest::Response) -> Result<Vec<u8>> {
    response.error_for_status_ref()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > SDP_LIMIT - data.len() {
            return Err(Error::Invalid("NetherNet response too large"));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

// Retail clients do not make an offer if the capability request fails.
// Check the whole server-list entry, but still let a version-mismatch test
// reach the player-facing disconnect during network settings.
async fn capabilities(http: &reqwest::Client, addr: SocketAddr) -> Result<()> {
    let response = http.get(format!("http://{addr}/v1/join")).send().await?;
    let status: serde_json::Value = serde_json::from_slice(&body(response).await?)?;
    if !["name", "version", "level"]
        .iter()
        .all(|key| status[*key].is_string())
        || !["protocol", "players", "maxPlayers", "gameType"]
            .iter()
            .all(|key| status[*key].is_u64())
    {
        return Err(Error::Invalid("incomplete Bedrock server list entry"));
    }
    Ok(())
}

#[derive(Default)]
struct Gather(Notify);

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Gather {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.0.notify_one();
        }
    }
}

struct Peer(Arc<dyn PeerConnection>);
impl Drop for Peer {
    fn drop(&mut self) {
        // Also runs when a connect deadline expires during signalling.
        let peer = self.0.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = peer.close().await;
            });
        }
    }
}

pub(super) struct Link {
    _peer: Peer,
    reliable: Channel,
    unreliable: Channel,
    fragments: Fragments,
    pub(super) server_key: [u8; 32],
}

async fn opened(channel: &Channel) -> Result<()> {
    loop {
        match channel.poll().await {
            Some(DataChannelEvent::OnOpen) => return Ok(()),
            Some(DataChannelEvent::OnClose | DataChannelEvent::OnError) | None => {
                return Err(Error::Closed);
            }
            _ => {}
        }
    }
}

impl Link {
    pub(super) async fn connect(
        addr: SocketAddr,
        options: &BotOptions,
        identity: &Identity,
        stage: &mut &'static str,
    ) -> Result<Self> {
        *stage = "the server list entry";
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        capabilities(&http, addr).await?;
        *stage = "the local SDP offer";
        let local = if addr.ip().is_loopback() {
            addr.ip()
        } else if addr.is_ipv4() {
            Ipv4Addr::UNSPECIFIED.into()
        } else {
            Ipv6Addr::UNSPECIFIED.into()
        };
        let gather = Arc::new(Gather::default());
        let peer = Peer(Arc::new(
            Box::pin(
                PeerConnectionBuilder::new()
                    .with_udp_addrs(vec![SocketAddr::new(local, 0)])
                    .with_handler(gather.clone())
                    .build(),
            )
            .await?,
        ));
        let reliable = peer
            .0
            .create_data_channel(
                "ReliableDataChannel",
                Some(RTCDataChannelInit {
                    ordered: true,
                    ..Default::default()
                }),
            )
            .await?;
        let unreliable = peer
            .0
            .create_data_channel(
                "UnreliableDataChannel",
                Some(RTCDataChannelInit {
                    ordered: false,
                    max_retransmits: Some(0),
                    ..Default::default()
                }),
            )
            .await?;
        let offer = peer.0.create_offer(None).await?;
        peer.0.set_local_description(offer).await?;
        gather.0.notified().await;
        let sdp = peer
            .0
            .local_description()
            .await
            .ok_or(Error::Invalid("missing WebRTC offer"))?
            .sdp;
        let offer = identity.offer(&sdp)?;
        *stage = "the server's SDP answer";
        let url = format!("http://{addr}/v1/join/{}", rand::random::<u64>());
        let response = http
            .post(url)
            .header("content-type", "application/sdp")
            .body(offer)
            .send()
            .await?;
        let data = body(response).await?;
        let answer =
            std::str::from_utf8(&data).map_err(|_| Error::Invalid("invalid WebRTC answer"))?;
        let (sdp, server_key) = identity::answer(answer, options.server_key)?;
        *stage = "both data channels to open";
        peer.0
            .set_remote_description(RTCSessionDescription::answer(sdp)?)
            .await?;
        tokio::try_join!(opened(&reliable), opened(&unreliable))?;
        Ok(Self {
            _peer: peer,
            reliable,
            unreliable,
            fragments: Fragments::default(),
            server_key,
        })
    }

    pub(super) async fn write(&self, frame: &[u8]) -> Result<()> {
        let count = frame.len().div_ceil(SEGMENT);
        if !(1..=256).contains(&count) {
            return Err(Error::Invalid("invalid frame length"));
        }
        for (i, chunk) in frame.chunks(SEGMENT).enumerate() {
            let mut data = BytesMut::with_capacity(chunk.len() + 1);
            data.extend_from_slice(&[(count - i - 1) as u8]);
            data.extend_from_slice(chunk);
            self.reliable.send(data).await?;
        }
        Ok(())
    }
    pub(super) async fn read(&mut self) -> Result<Vec<u8>> {
        loop {
            let (ordered, event) = tokio::select! {
                e=self.reliable.poll() => (true,e),
                e=self.unreliable.poll() => (false,e),
            };
            match event {
                Some(DataChannelEvent::OnMessage(msg)) => {
                    let (&left, payload) = msg
                        .data
                        .split_first()
                        .ok_or(Error::Invalid("empty segment"))?;
                    if payload.is_empty() || payload.len() > SEGMENT {
                        return Err(Error::Invalid("invalid segment length"));
                    }
                    if !ordered {
                        if left != 0 {
                            return Err(Error::Invalid("fragmented unreliable message"));
                        }
                        return Ok(payload.to_vec());
                    }
                    if let Some(frame) = self.fragments.push(left, payload)? {
                        return Ok(frame);
                    }
                }
                Some(DataChannelEvent::OnClose | DataChannelEvent::OnError) | None => {
                    return Err(Error::Closed);
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct Fragments {
    expected: Option<u8>,
    data: Vec<u8>,
}
impl Fragments {
    fn push(&mut self, left: u8, payload: &[u8]) -> Result<Option<Vec<u8>>> {
        if self.expected.is_some_and(|n| n != left) {
            return Err(Error::Invalid("out-of-order segment"));
        }
        self.data.extend_from_slice(payload);
        self.expected = left.checked_sub(1);
        Ok((left == 0).then(|| std::mem::take(&mut self.data)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn countdown_finishes_one_frame_at_a_time() -> Result<()> {
        let mut f = Fragments::default();
        assert_eq!(f.push(1, &[3, 4])?, None);
        assert_eq!(f.push(0, &[5])?, Some(vec![3, 4, 5]));
        assert_eq!(f.push(0, &[6])?, Some(vec![6]));
        f.push(2, &[1])?;
        assert!(f.push(0, &[2]).is_err());
        Ok(())
    }
}
