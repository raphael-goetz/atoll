//! Real WebSocket delivery from a committed publication to a runtime subscriber.

#![cfg(feature = "websocket")]

use std::{net::Ipv4Addr, time::Duration};

use atoll_kraken::{
    BuildOutput, ContentRevision, DraftEdit, Kraken, Schema,
    distribution::{
        Acknowledgement, ClientMessage, ConsumerKind, ConsumerStatus, Grant, Hub, Phase,
        ServerMessage, drive_websocket, websocket_config,
    },
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::{AccountId, NetworkId};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    WebSocketStream, accept_async_with_config, client_async, tungstenite::Message,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type Socket = WebSocketStream<TcpStream>;
type Server = tokio::task::JoinHandle<TestResult<ConsumerStatus>>;

async fn send(socket: &mut Socket, message: ClientMessage) -> TestResult {
    let text = serde_json::to_string(&message)?;
    socket.send(Message::Text(text.into())).await?;
    Ok(())
}

async fn receive(socket: &mut Socket) -> TestResult<ServerMessage> {
    let Some(Ok(Message::Text(text))) = socket.next().await else {
        return Err("expected a Kraken text message".into());
    };
    Ok(serde_json::from_str(&text)?)
}

fn publish(cms: &Kraken, content: &ContentRevision, pack: BlobId) -> TestResult {
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "update greeting", author)?;
    let draft = cms.save_draft(
        draft.id,
        draft.edit_version,
        &[DraftEdit::Pin(content.reference())],
    )?;
    let candidate = cms.submit_with(draft.id, draft.edit_version, |_| {
        let mut output = BuildOutput::default();
        output.artifacts.insert("pack".into(), pack);
        Ok(output)
    })?;
    cms.publish(candidate.draft, candidate.digest, author)?;
    Ok(())
}

fn fixture(store: Store, network: NetworkId) -> TestResult<(Kraken, ContentRevision, BlobId)> {
    let pack = store.blobs().put(b"first pack")?;
    let cms = Kraken::new(store, network);
    cms.register_schema(Schema::new("message", 1, json!({"type":"string"})))?;
    let first = cms.create("hub:greeting".parse()?, "message", 1, json!("first"))?;
    publish(&cms, &first, pack)?;
    Ok((cms, first, pack))
}

fn grant() -> Grant {
    Grant::new("lobby", ConsumerKind::Server, "dev")
        .allow_schema("message")
        .allow_artifact("pack")
}

async fn connect(hub: Hub, grant: Grant) -> TestResult<(Socket, Server)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let socket = accept_async_with_config(tcp, Some(websocket_config())).await?;
        drive_websocket(&hub, grant, socket).await?;
        hub.status("lobby")?.ok_or("missing status".into())
    });

    let tcp = TcpStream::connect(address).await?;
    let (client, _) = client_async("ws://localhost/kraken", tcp).await?;
    Ok((client, server))
}

#[tokio::test]
async fn socket_delivers_snapshot_artifact_change_and_acknowledgements() -> TestResult {
    tokio::time::timeout(Duration::from_secs(10), round_trip()).await?
}

async fn round_trip() -> TestResult {
    let dir = tempfile::tempdir()?;
    let (cms, first, pack) = fixture(Store::open(dir.path())?, NetworkId::generate())?;
    let grant = grant();
    let hello = grant.hello();
    let (mut client, server) = connect(Hub::new(cms.clone(), "dev", 4)?, grant).await?;
    client
        .send(Message::Ping(b"ping".as_slice().into()))
        .await?;
    assert_eq!(
        client.next().await.ok_or("missing pong")??,
        Message::Pong(b"ping".as_slice().into())
    );
    send(&mut client, ClientMessage::Hello(hello)).await?;
    let ServerMessage::Snapshot(snapshot) = receive(&mut client).await? else {
        return Err("missing initial snapshot".into());
    };
    snapshot.verify()?;
    assert_eq!(snapshot.cursor.generation, 1);
    assert_eq!(snapshot.entries[&first.id], first);
    let cursor = snapshot.cursor;
    send(
        &mut client,
        ClientMessage::Fetch {
            cursor,
            digest: pack,
        },
    )
    .await?;
    let ServerMessage::Artifact {
        cursor: returned,
        digest,
        bytes,
    } = receive(&mut client).await?
    else {
        return Err("missing requested artifact".into());
    };
    assert_eq!(returned, cursor);
    assert_eq!(digest, pack);
    assert_eq!(bytes, b"first pack");

    let second = cms.update(first.id, first.revision, 1, json!("second"))?;
    publish(&cms, &second, pack)?;
    let ServerMessage::Change(change) = receive(&mut client).await? else {
        return Err("missing live change".into());
    };
    assert_eq!(change.cursor.generation, 2);
    let updated = change.apply(&snapshot)?;
    assert_eq!(updated.entries[&first.id], second);
    for phase in [Phase::Downloaded, Phase::Staged, Phase::Activated] {
        let ack = Acknowledgement::new("lobby", 2, phase);
        send(&mut client, ClientMessage::Ack(ack)).await?;
    }
    client.close(None).await?;
    assert!(matches!(client.next().await, Some(Ok(Message::Close(_)))));
    let status = server.await??;
    assert_eq!(status.active.ok_or("missing activation")?.generation, 2);
    Ok(())
}

#[cfg(feature = "client")]
#[tokio::test]
async fn sdk_fetches_compiles_and_activates_over_the_socket() -> TestResult {
    use atoll_kraken::client::{Boundary, Cache, Client, Compiler};

    tokio::time::timeout(Duration::from_secs(10), async {
        let dir = tempfile::tempdir()?;
        let network = NetworkId::generate();
        let (cms, first, _) = fixture(Store::open(dir.path())?, network)?;
        let grant = grant();
        let projection = grant.projection(network, &grant.hello())?;
        let mut compiler = Compiler::default();
        compiler.register::<String>("message", 1, Boundary::Live)?;
        compiler.require_artifact("message", 1, "pack")?;
        let mut sdk = Client::open(
            Cache::open(dir.path().join("consumer"))?,
            grant.hello(),
            projection,
            compiler.into(),
        )
        .await?;
        let (mut socket, server) = connect(Hub::new(cms, "dev", 4)?, grant).await?;
        send(&mut socket, ClientMessage::Hello(sdk.hello())).await?;
        // The snapshot triggers a fetch. The artifact completes staging.
        for _ in 0..2 {
            for reply in sdk.receive(receive(&mut socket).await?).await? {
                send(&mut socket, reply).await?;
            }
        }
        let (_, ack) = sdk.activate(1, 42, Boundary::Live, &Default::default())?;
        send(&mut socket, ack.ok_or("incomplete activation")?).await?;
        let view = sdk.view().ok_or("missing view")?;
        assert_eq!(
            view.get::<String>(first.id).map(String::as_str),
            Some("first")
        );
        assert_eq!(
            view.artifact_for(first.id, "pack"),
            Some(b"first pack".as_slice())
        );
        socket.close(None).await?;
        let status = server.await??;
        assert_eq!(status.downloaded.ok_or("missing download")?.generation, 1);
        assert_eq!(status.staged.ok_or("missing stage")?.generation, 1);
        assert_eq!(status.active.ok_or("missing activation")?.generation, 1);
        Ok(())
    })
    .await?
}
