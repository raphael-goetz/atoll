use std::net::Ipv4Addr;

use bytes::BytesMut;
use rtc_ice::mdns::MulticastDnsMode;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use webrtc::{
    data_channel::{DataChannel, DataChannelEvent, RTCDataChannelInit},
    peer_connection::{
        PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler, RTCIceGatheringState,
        RTCSessionDescription, SettingEngineBuilder,
    },
};

use super::*;

fn config(dir: &tempfile::TempDir) -> Config {
    Config {
        address: (Ipv4Addr::LOCALHOST, 0).into(),
        identity_key: dir.path().join("operator.der"),
        online: false,
        external_ip: None,
        verify_token: Arc::new(|_| None),
        status: Arc::new(|| Status {
            name: "Test network".into(),
            level: "Lobby".into(),
            players: 2,
            max_players: 5,
            protocol: 2259,
            version: "1.26.70".into(),
        }),
    }
}

async fn request(address: SocketAddr, route: &str, body: &str) -> String {
    let mut tcp = TcpStream::connect(address).await.unwrap();
    let request = format!(
        "{route} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    tcp.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    tcp.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn status_is_available_before_login_and_public_offline_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = config(&dir);
    settings.address.set_ip(Ipv4Addr::UNSPECIFIED.into());
    assert!(
        matches!(Listener::bind(settings).await, Err(err) if err.kind() == io::ErrorKind::InvalidInput)
    );

    let mut settings = config(&dir);
    settings.online = true;
    let listener = Listener::bind(settings).await.unwrap();
    let addr = listener.local_addr();
    let status = request(addr, "GET /v1/join", "").await;
    assert!(status.starts_with("HTTP/1.1 200"));
    let body = status.split_once("\r\n\r\n").unwrap().1;
    let status: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(status["players"], 2);
    assert_eq!(status["maxPlayers"], 5);
    assert_eq!(status["gameType"], 2);
    let response = request(
        addr,
        "POST /v1/join/test",
        "v=0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 401"));
}

struct ClientEvents(CancellationToken);

#[async_trait::async_trait]
impl PeerConnectionEventHandler for ClientEvents {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            self.0.cancel();
        }
    }
}

struct Client {
    peer: Arc<dyn PeerConnection>,
    reliable: Arc<dyn DataChannel>,
    unreliable: Arc<dyn DataChannel>,
    offer: String,
}

impl Client {
    async fn new() -> Self {
        let events = Arc::new(ClientEvents(CancellationToken::new()));
        let peer = Box::pin(
            PeerConnectionBuilder::new()
                .with_udp_addrs(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 0))])
                .with_setting_engine(
                    SettingEngineBuilder::new()
                        .with_multicast_dns_mode(MulticastDnsMode::Disabled)
                        .build(),
                )
                .with_handler(events.clone())
                .build(),
        )
        .await
        .unwrap();
        let reliable = peer
            .create_data_channel("ReliableDataChannel", None)
            .await
            .unwrap();
        let unreliable = peer
            .create_data_channel(
                "UnreliableDataChannel",
                Some(RTCDataChannelInit {
                    ordered: false,
                    max_retransmits: Some(0),
                    ..Default::default()
                }),
            )
            .await
            .unwrap();
        let description = peer.create_offer(None).await.unwrap();
        peer.set_local_description(description).await.unwrap();
        events.0.cancelled().await;
        let offer = peer.local_description().await.unwrap().sdp;
        Self {
            peer: Arc::new(peer),
            reliable,
            unreliable,
            offer,
        }
    }

    async fn join(&self, listener: &Listener) -> Arc<Session> {
        let addr = listener.local_addr();
        let response = request(addr, "POST /v1/join/opaque", &self.offer).await;
        assert!(response.starts_with("HTTP/1.1 200"));
        let answer = response.split_once("\r\n\r\n").unwrap().1;
        assert!(answer.contains("a=identity:"));
        assert!(answer.contains(&format!("127.0.0.1 {} typ host", addr.port())));
        let mut answer = answer
            .lines()
            .filter(|line| !line.starts_with("a=identity:"))
            .collect::<Vec<_>>()
            .join("\r\n");
        answer.push_str("\r\n");
        self.peer
            .set_remote_description(RTCSessionDescription::answer(answer).unwrap())
            .await
            .unwrap();
        for channel in [&self.reliable, &self.unreliable] {
            while !matches!(channel.poll().await.unwrap(), DataChannelEvent::OnOpen) {}
        }
        listener.accept().await.unwrap().0
    }

    async fn read(&self) -> BytesMut {
        loop {
            if let DataChannelEvent::OnMessage(msg) = self.reliable.poll().await.unwrap() {
                return msg.data;
            }
        }
    }
}

#[tokio::test]
async fn two_peers_share_the_port_and_keep_playing_while_draining() {
    timeout(Duration::from_secs(60), async {
        let dir = tempfile::tempdir().unwrap();
        let listener = Listener::bind(config(&dir)).await.unwrap();
        let first = Client::new().await;
        let one = first.join(&listener).await;
        assert_eq!(one.advertised_addr(), listener.local_addr());
        let second = Client::new().await;
        let two = second.join(&listener).await;
        listener.drain();
        assert!(listener.accept().await.is_none());
        first
            .unreliable
            .send(BytesMut::from(&b"\0walk"[..]))
            .await
            .unwrap();
        second
            .reliable
            .send(BytesMut::from(&b"\x01sec"[..]))
            .await
            .unwrap();
        second
            .reliable
            .send(BytesMut::from(&b"\0ond"[..]))
            .await
            .unwrap();
        assert_eq!(one.recv().await.unwrap(), "walk");
        assert_eq!(two.recv().await.unwrap(), "second");
        one.send(Bytes::from(vec![42; 10_001])).await.unwrap();
        let head = first.read().await;
        assert_eq!(head.len(), 10_001);
        assert_eq!(head[0], 1);
        assert_eq!(first.read().await.as_ref(), &[0, 42]);
        one.flush_reliable(Duration::from_secs(10)).await.unwrap();
        one.close().await;
        assert!(one.recv().await.is_none());
        drop(listener);
        assert!(two.recv().await.is_none());
        first.peer.close().await.unwrap();
        second.peer.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn switching_off_and_back_on_keeps_only_live_udp_routes() {
    timeout(Duration::from_secs(60), async {
        let dir = tempfile::tempdir().unwrap();
        let mut pool = SocketPool::default();
        let capacity = pool.peers.available_permits();
        let (send, reports) = std::sync::mpsc::channel();
        pool.observe(Arc::new(move |report| {
            send.send(report).unwrap();
        }));
        let first = Listener::bind_in(config(&dir), &mut pool).await.unwrap();
        let address = first.local_addr();
        let player = Client::new().await;
        let peer = player.join(&first).await;
        peer.attempt().finish(None);
        let report = reports.try_recv().unwrap();
        assert_eq!(report.failure, None);
        let stages: Vec<_> = report.stages.iter().map(|(name, _)| *name).collect();
        assert_eq!(&stages[..3], ["request", "offer", "answer"]);
        assert!(stages.contains(&"reliable") && stages.contains(&"unreliable"));
        assert_eq!(stages.last(), Some(&"connection"));
        let closed = peer.finished_for_test();
        first.retire().await;
        assert!(TcpStream::connect(address).await.is_err());
        assert!(UdpSocket::bind(address).is_err());
        peer.send(Bytes::from_static(b"still here")).await.unwrap();
        assert_eq!(player.read().await.as_ref(), b"\0still here");
        let second = Listener::bind_in(
            Config {
                address,
                ..config(&dir)
            },
            &mut pool,
        )
        .await
        .unwrap();
        let friend = Client::new().await;
        let other = friend.join(&second).await;
        other.attempt().finish(None);
        assert!(reports.try_recv().unwrap().failure.is_none());
        let other_closed = other.finished_for_test();
        peer.send(Bytes::from_static(b"same peer")).await.unwrap();
        assert_eq!(player.read().await.as_ref(), b"\0same peer");
        other.send(Bytes::from_static(b"joined")).await.unwrap();
        assert_eq!(friend.read().await.as_ref(), b"\0joined");
        second.retire().await;
        assert_eq!(pool.peers.available_permits(), capacity - 2);
        tokio::select! {
            biased;
            () = pool.wait_until_idle() => panic!("live players still need their routes"),
            () = std::future::ready(()) => {}
        }
        drop((peer, other));
        // This current-thread runtime has not polled either close task yet.
        assert_eq!(pool.peers.available_permits(), capacity - 2);
        closed.cancelled().await;
        other_closed.cancelled().await;
        pool.wait_until_idle().await;
        assert_eq!(pool.peers.available_permits(), capacity);
        player.peer.close().await.unwrap();
        friend.peer.close().await.unwrap();
        while UdpSocket::bind(address).is_err() {
            sleep(Duration::from_millis(10)).await;
        }
        assert!(TcpListener::bind(address).await.is_ok());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_answer_without_a_connection_releases_its_permit_and_peer() {
    timeout(Duration::from_secs(90), async {
        let dir = tempfile::tempdir().unwrap();
        let listener = Listener::bind(config(&dir)).await.unwrap();
        let client = Client::new().await;
        let gate = Arc::new(Gate::default());
        let address = listener.local_addr();
        let permit = gate.admit(address.ip()).unwrap();
        let held = Arc::downgrade(&permit);
        let (send, reports) = std::sync::mpsc::channel();
        let attempt = Attempt::new(Some(Arc::new(move |report| {
            send.send(report).unwrap();
        })), permit.started);
        let (session, _) = Session::negotiate(&listener.state, listener.local_addr(), client.offer.clone(), None, attempt).await.unwrap();
        let finished = session.finished_for_test();
        session.attempt().mark("answer", "No connection.");
        tokio::time::pause();
        let waiting = wait_for_channels(listener.state.clone(), Pending {
            session,
            address,
            _permit: permit,
        });
        tokio::join!(biased; waiting, tokio::time::advance(CHANNEL_DEADLINE + Duration::from_secs(1)));
        tokio::time::resume();
        finished.cancelled().await;
        assert!(held.upgrade().is_none());
        let report = reports.try_recv().unwrap();
        assert_eq!(report.failure, Some("No connection."));
        assert_eq!(report.stages[0].0, "answer");
        assert_eq!(report.stages[1].0, "failed");
        assert!(report.stages[1].1 >= CHANNEL_DEADLINE.as_millis() as u64);
        assert!(report.elapsed_ms >= CHANNEL_DEADLINE.as_millis() as u64);
        assert!(reports.try_recv().is_err());
        assert!(listener.state.incoming.lock().unwrap().is_empty());
        client.peer.close().await.unwrap();
    }).await.unwrap();
}
