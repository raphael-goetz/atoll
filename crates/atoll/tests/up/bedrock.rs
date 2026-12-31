//! The same authenticated operations as the Joining page, against a fresh host.

use super::*;
use atoll_testkit::bedrock::{
    Bot as Phone, BotOptions as PhoneOptions, Error as PhoneError, PROTOCOL_VERSION,
};
use atoll_types::bedrock::BedrockView;
use tokio::net::{TcpListener, TcpStream, UdpSocket};

#[path = "bedrock_chat.rs"]
mod chat;
#[path = "bedrock_rollout.rs"]
mod rollout;

const GET: &str = "network.bedrock.get";
const SET: &str = "network.bedrock.set";

/// Holds a UDP port whose TCP twin is free. Other tests open TCP ports at the
/// same time, so the first one the system offers can be half taken.
async fn both_free() -> Result<(UdpSocket, SocketAddr)> {
    for _ in 0..20 {
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = udp.local_addr()?;
        if TcpListener::bind(address).await.is_ok() {
            return Ok((udp, address));
        }
    }
    anyhow::bail!("found no port that is free for TCP and UDP")
}

pub(super) async fn enable(staff: &Client) -> Result<SocketAddr> {
    let (udp, address) = both_free().await?;
    drop(udp);
    change(staff, SET, json!({"enabled":true, "port":address.port()})).await?;
    observe(staff, |v| v.listening).await?;
    Ok(address)
}

async fn observe(owner: &Client, until: impl Fn(&BedrockView) -> bool) -> Result<BedrockView> {
    timeout(WAIT, async {
        loop {
            let view = owner.read::<BedrockView>(GET, &json!({})).await?.output;
            if until(&view) {
                return Ok(view);
            }
            sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .context("Bedrock listener did not reach its expected state")?
}

#[tokio::test]
async fn bedrock_switch_keeps_java_and_bedrock_players_connected() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let password = bootstrap(dir.path(), true).await?;
    let (network, ready) = Network::start(dir.path(), true).await?;
    let staff = ready
        .studio(&password)
        .await?
        .with_scope(Scope::Network(ready.network_id));
    let before = staff.read::<BedrockView>(GET, &json!({})).await?.output;
    assert!(!before.settings.enabled && !before.listening);
    assert!(!dir.path().join("proxy/bedrock.key").exists());
    let mut java = Bot::connect(ready.public, BotOptions::named("Observer")).await?;
    ready.occupied(&staff).await?;

    // Hold the UDP port to exercise a partial bind. Java must remain usable.
    let (busy, address) = both_free().await?;
    let port = address.port();
    change(&staff, SET, json!({"enabled":true, "port":port})).await?;
    observe(&staff, |v| {
        !v.listening && v.status.contains("port is in use")
    })
    .await?;
    lobby_echo(&ready, &staff, &mut java, "still online").await?;
    drop(busy);
    let view = observe(&staff, |v| v.listening).await?;
    assert_eq!(view.addresses, [Ipv4Addr::LOCALHOST]);
    assert_eq!(view.accounts_checked, Some(false));
    let wrong = Phone::connect(
        address,
        PhoneOptions {
            protocol: PROTOCOL_VERSION + 1,
            ..PhoneOptions::named("Newer")
        },
    )
    .await;
    assert!(matches!(wrong, Err(PhoneError::Disconnected(text)) if text.contains("newer")));
    observe(&staff, |v| {
        v.failures
            .iter()
            .any(|attempt| attempt.reason.contains("newer"))
    })
    .await?;
    let mut phone = Phone::connect(address, PhoneOptions::named("Visitor")).await?;
    let pin = phone.server_key();
    phone
        .wait_until(
            |s| s.players.contains_key(&java.uuid()) && s.commands.contains_key("msg"),
            WAIT,
        )
        .await?;

    change(&staff, SET, json!({"enabled":false})).await?;
    timeout(WAIT, async {
        while TcpStream::connect(address).await.is_ok() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await?;
    let id = phone.entity_id();
    let [x, y, z] = phone.state().position;
    phone.move_to(x + 1., y, z).await?;
    java.wait_for(
        |event| {
            matches!(event, BotEvent::EntityMoved { entity_id, position, .. }
        if *entity_id == id && (position[0] - x - 1.).abs() < 0.1)
        },
        WAIT,
    )
    .await?;
    change(&staff, SET, json!({"enabled":true})).await?;
    assert_eq!(observe(&staff, |v| v.listening).await?.settings.port, port);
    let other = Phone::connect(
        address,
        PhoneOptions {
            server_key: Some(pin),
            ..PhoneOptions::named("Friend")
        },
    )
    .await?;
    phone
        .wait_until(|s| s.entities.contains_key(&other.entity_id()), WAIT)
        .await?;
    // A visible entity can still be waiting for proof of arrival. The
    // network sends its palette only after the seat has been established.
    other
        .wait_until(|s| s.commands.contains_key("msg"), WAIT)
        .await?;
    let view = staff.read::<BedrockView>(GET, &json!({})).await?.output;
    assert_eq!(view.failures.len(), 1);
    assert!(view.failures[0].reason.contains("newer"));
    other.disconnect().await?;
    phone.disconnect().await?;
    java.disconnect().await?;
    ensure!(network.stop().await?.success());
    Ok(())
}
