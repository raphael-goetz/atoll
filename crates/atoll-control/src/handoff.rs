//! Local handoff from the admission authority to a managed Java runtime.
//!
//! The runtime challenges the proxy on the actual Java socket before Velocity
//! forwarding. A separate, single-use loopback stream carries the runtime's
//! load acknowledgement so the Java stream remains unmodified. All proofs bind
//! the challenge and exact claim, including the epoch and replica generation.
//! No address or callback host can be supplied by a Minecraft client.
//!
//! The same preface can instead carry one signed staff request, such as a step
//! of an observation, which the server answers before closing the socket.

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use atoll_routing::seats::{Claim, Role};
use atoll_types::{InstanceId, Timestamp};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Serialize, de::DeserializeOwned};
use sha2::Sha256;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Instant, timeout, timeout_at},
};

const SETUP: Duration = Duration::from_secs(2);
const MAX_OFFER: usize = 2048;
/// Marks a staff request in the length field, far above any valid offer.
const STAFF: u16 = 0x8000;

fn refused() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "seat handoff refused")
}

fn tag(secret: &[u8], step: u8, nonce: &[u8; 32], body: &[u8]) -> io::Result<Hmac<Sha256>> {
    if secret.len() < 32 {
        return Err(refused());
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| refused())?;
    // The local installation already provisions this key for Velocity.
    // Keep every message here disjoint from a signed Velocity profile.
    mac.update(b"atoll/seat/v1/");
    mac.update(&[step]);
    mac.update(nonce);
    mac.update(body);
    Ok(mac)
}

async fn verify(stream: &mut TcpStream, mac: Hmac<Sha256>) -> io::Result<()> {
    let mut signature = [0; 32];
    stream.read_exact(&mut signature).await?;
    mac.verify_slice(&signature).map_err(|_| refused())
}

/// Proxy end of the pending load acknowledgement. Closing this before commit
/// aborts the pending admission on the runtime.
pub struct Proof {
    stream: TcpStream,
    deadline: Instant,
    mac: Hmac<Sha256>,
    signature: [u8; 32],
    received: usize,
}

impl Proof {
    /// Wait for this exact connection to load the world. Safe to cancel and
    /// poll again while relaying packets, including in the middle of a proof.
    pub async fn arrived(&mut self) -> io::Result<()> {
        while self.received < self.signature.len() {
            let count = timeout_at(
                self.deadline,
                self.stream.read(&mut self.signature[self.received..]),
            )
            .await??;
            if count == 0 {
                return Err(refused());
            }
            self.received += count;
        }
        self.mac
            .clone()
            .verify_slice(&self.signature)
            .map_err(|_| refused())
    }

    /// Acknowledge only after the authority has converted the hold to occupancy.
    pub async fn commit(mut self) -> io::Result<()> {
        self.arrived().await?;
        timeout(SETUP, self.stream.write_u8(1)).await?
    }
}

/// Present an active hold to a managed runtime before starting Java login.
/// The caller has already checked policy and validated the claim at the authority.
pub async fn offer(socket: &mut TcpStream, secret: &[u8], claim: &Claim) -> io::Result<Proof> {
    timeout(SETUP, async {
        if !socket.peer_addr()?.ip().is_loopback() {
            return Err(refused());
        }
        let remaining = claim
            .expires_at
            .duration_since(Timestamp::now())
            .ok_or_else(refused)?;
        let deadline = Instant::now().checked_add(remaining).ok_or_else(refused)?;
        let mut nonce = [0; 32];
        socket.read_exact(&mut nonce).await?;
        let target = serde_json::to_vec(&claim.target).map_err(|_| refused())?;
        verify(socket, tag(secret, 1, &nonce, &target)?).await?;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let body =
            serde_json::to_vec(&(listener.local_addr()?.port(), claim)).map_err(|_| refused())?;
        if body.len() > MAX_OFFER {
            return Err(refused());
        }
        socket.set_nodelay(true)?;
        socket.write_u16(body.len() as u16).await?;
        socket.write_all(&body).await?;
        socket
            .write_all(&tag(secret, 2, &nonce, &body)?.finalize().into_bytes())
            .await?;

        let (mut stream, _) = listener.accept().await?;
        verify(&mut stream, tag(secret, 3, &nonce, &body)?).await?;
        Ok(Proof {
            stream,
            deadline,
            mac: tag(secret, 4, &nonce, &body)?,
            signature: [0; 32],
            received: 0,
        })
    })
    .await?
}

/// Runtime's one-use right to attest that the named Java connection loaded.
pub struct Pending {
    claim: Claim,
    stream: TcpStream,
    mac: Hmac<Sha256>,
}

impl Pending {
    /// The authenticated offer, already checked against runtime registration.
    pub fn claim(&self) -> &Claim {
        &self.claim
    }

    /// Require the engine to verify this role before reporting an arrival.
    pub fn spectator(&self) -> bool {
        self.claim.role == Role::Spectator
    }

    /// Send only after the engine has checked the actual forwarded player and
    /// the world-load acknowledgement on the connection that carried this offer.
    pub async fn loaded(mut self) -> io::Result<()> {
        let remaining = self
            .claim
            .expires_at
            .duration_since(Timestamp::now())
            .ok_or_else(refused)?;
        let proof = self.mac.finalize().into_bytes();
        timeout(SETUP, self.stream.write_all(&proof)).await??;
        // The proxy commits only after the authority has converted the hold
        // to occupancy, a durable write that can outlast the local setup
        // budget on a loaded host. The claim's own deadline bounds that wait.
        if timeout(remaining, self.stream.read_u8()).await?? != 1 {
            return Err(refused());
        }
        Ok(())
    }
}

/// What an authenticated proxy wants on a new connection.
pub enum Arrival {
    /// A player's reserved seat. The Java login follows on the same socket.
    Seat(Box<Pending>),
    /// One staff request. Answer it with [StaffRequest::reply] and close.
    Staff(StaffRequest),
}

/// A staff request authenticated against this server's assignment. The
/// server's fresh challenge covers it, so it cannot be replayed.
pub struct StaffRequest {
    nonce: [u8; 32],
    body: Vec<u8>,
}

impl StaffRequest {
    /// The decoded request.
    pub fn read<T: DeserializeOwned>(&self) -> io::Result<T> {
        serde_json::from_slice(&self.body).map_err(|_| refused())
    }

    /// Send the signed answer.
    pub async fn reply(
        self,
        socket: &mut TcpStream,
        secret: &[u8],
        answer: &impl Serialize,
    ) -> io::Result<()> {
        let body = serde_json::to_vec(answer).map_err(|_| refused())?;
        let len = u16::try_from(body.len()).map_err(|_| refused())?;
        timeout(SETUP, async {
            socket.write_u16(len).await?;
            socket.write_all(&body).await?;
            let mac = tag(secret, 6, &self.nonce, &body)?;
            socket.write_all(&mac.finalize().into_bytes()).await?;
            socket.shutdown().await
        })
        .await?
    }
}

/// Send one staff request to a managed server and wait for its signed
/// answer. Both ends prove the forwarding key for this exact generation.
pub async fn staff<T: DeserializeOwned>(
    endpoint: SocketAddr,
    secret: &[u8],
    target: &atoll_routing::Target,
    request: &impl Serialize,
) -> io::Result<T> {
    timeout(SETUP, async {
        if !endpoint.ip().is_loopback() {
            return Err(refused());
        }
        let mut socket = TcpStream::connect(endpoint).await?;
        socket.set_nodelay(true)?;
        let mut nonce = [0; 32];
        socket.read_exact(&mut nonce).await?;
        let identity = serde_json::to_vec(target).map_err(|_| refused())?;
        verify(&mut socket, tag(secret, 1, &nonce, &identity)?).await?;
        let body = serde_json::to_vec(request).map_err(|_| refused())?;
        if body.len() > MAX_OFFER {
            return Err(refused());
        }
        socket.write_u16(STAFF | body.len() as u16).await?;
        socket.write_all(&body).await?;
        let mac = tag(secret, 5, &nonce, &body)?;
        socket.write_all(&mac.finalize().into_bytes()).await?;
        let len = usize::from(socket.read_u16().await?);
        if len > MAX_OFFER {
            return Err(refused());
        }
        let mut answer = vec![0; len];
        socket.read_exact(&mut answer).await?;
        verify(&mut socket, tag(secret, 6, &nonce, &answer)?).await?;
        serde_json::from_slice(&answer).map_err(|_| refused())
    })
    .await?
}

/// Authenticate the proxy on an accepted Java socket against this child's
/// independently registered assignment. Velocity still authenticates the
/// profile on this same socket after the handoff. Refuses staff requests.
pub async fn accept(
    socket: &mut TcpStream,
    secret: &[u8],
    assignment: (InstanceId, u64),
) -> io::Result<Pending> {
    match receive(socket, secret, assignment).await? {
        Arrival::Seat(pending) => Ok(*pending),
        Arrival::Staff(_) => Err(refused()),
    }
}

/// Like [accept], for a server that also carries out staff requests.
pub async fn receive(
    socket: &mut TcpStream,
    secret: &[u8],
    assignment: (InstanceId, u64),
) -> io::Result<Arrival> {
    timeout(SETUP, async {
        if assignment.1 == 0 || !socket.peer_addr()?.ip().is_loopback() {
            return Err(refused());
        }
        let target = atoll_routing::Target {
            replica: assignment.0.to_string(),
            generation: assignment.1,
        };
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).map_err(|_| refused())?;
        let identity = serde_json::to_vec(&target).map_err(|_| refused())?;
        socket.set_nodelay(true)?;
        socket.write_all(&nonce).await?;
        socket
            .write_all(&tag(secret, 1, &nonce, &identity)?.finalize().into_bytes())
            .await?;

        let len = socket.read_u16().await?;
        let staff = len & STAFF != 0;
        let len = usize::from(len & !STAFF);
        if len > MAX_OFFER {
            return Err(refused());
        }
        let mut body = vec![0; len];
        socket.read_exact(&mut body).await?;
        if staff {
            verify(socket, tag(secret, 5, &nonce, &body)?).await?;
            return Ok(Arrival::Staff(StaffRequest { nonce, body }));
        }
        verify(socket, tag(secret, 2, &nonce, &body)?).await?;
        let (port, claim): (u16, Claim) = serde_json::from_slice(&body).map_err(|_| refused())?;
        if port == 0 || target != claim.target || claim.expires_at <= Timestamp::now() {
            return Err(refused());
        }
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
        stream.set_nodelay(true)?;
        stream
            .write_all(&tag(secret, 3, &nonce, &body)?.finalize().into_bytes())
            .await?;
        Ok(Arrival::Seat(Box::new(Pending {
            claim,
            stream,
            mac: tag(secret, 4, &nonce, &body)?,
        })))
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_routing::{
        Target,
        seats::{Member, ReservationId},
    };
    use atoll_types::{
        PlayerId,
        players::{PlayerRef, SessionEpoch},
    };

    fn key() -> io::Result<[u8; 32]> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| refused())?;
        Ok(bytes)
    }

    fn claim(instance: InstanceId) -> io::Result<Claim> {
        Ok(Claim {
            placement: None,
            reservation: ReservationId::generate(),
            target: Target {
                replica: instance.to_string(),
                generation: 1,
            },
            member: Member {
                player: PlayerId(Default::default()),
                epoch: SessionEpoch::generate(),
                reference: Some(PlayerRef::generate()),
            },
            role: Role::Spectator,
            expires_at: Timestamp::now()
                .checked_add(Duration::from_secs(30))
                .ok_or_else(refused)?,
        })
    }

    async fn pair() -> io::Result<(TcpStream, TcpStream)> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let edge = TcpStream::connect(listener.local_addr()?).await?;
        let (runtime, _) = listener.accept().await?;
        Ok((edge, runtime))
    }

    #[tokio::test]
    async fn callback_waits_for_load_and_commit_without_consuming_java_bytes() -> io::Result<()> {
        let instance = InstanceId::generate();
        let secret = key()?;
        let claim = claim(instance)?;
        let (mut edge, mut runtime) = pair().await?;
        let (mut proof, pending) = tokio::try_join!(
            offer(&mut edge, &secret, &claim),
            accept(&mut runtime, &secret, (instance, 1))
        )?;
        assert!(pending.claim() == &claim && pending.spectator());
        edge.write_all(b"java").await?;
        let mut bytes = [0; 4];
        runtime.read_exact(&mut bytes).await?;
        assert_eq!(&bytes, b"java");
        assert!(
            timeout(Duration::from_millis(5), proof.arrived())
                .await
                .is_err()
        );
        let mut arrival = Box::pin(pending.loaded());
        tokio::select! {
            result = &mut arrival => panic!("premature arrival result: {result:?}"),
            result = proof.arrived() => result?,
        }
        tokio::try_join!(arrival, proof.commit())?;
        Ok(())
    }

    #[tokio::test]
    async fn runtime_waits_for_a_commit_that_outlasts_setup_within_the_hold() -> io::Result<()> {
        let instance = InstanceId::generate();
        let secret = key()?;
        let claim = claim(instance)?;
        let (mut edge, mut runtime) = pair().await?;
        let (mut proof, pending) = tokio::try_join!(
            offer(&mut edge, &secret, &claim),
            accept(&mut runtime, &secret, (instance, 1))
        )?;
        // The authority write between the runtime's proof and the proxy's
        // commit takes longer than the setup budget. The 30 s hold remains.
        let proxy = async {
            proof.arrived().await?;
            tokio::time::sleep(SETUP + Duration::from_millis(500)).await;
            proof.commit().await
        };
        tokio::try_join!(pending.loaded(), proxy)?;
        Ok(())
    }

    #[tokio::test]
    async fn runtime_refuses_a_commit_after_the_hold_expires() -> io::Result<()> {
        let instance = InstanceId::generate();
        let secret = key()?;
        let mut claim = claim(instance)?;
        claim.expires_at = Timestamp::now()
            .checked_add(Duration::from_millis(300))
            .ok_or_else(refused)?;
        let (mut edge, mut runtime) = pair().await?;
        let (mut proof, pending) = tokio::try_join!(
            offer(&mut edge, &secret, &claim),
            accept(&mut runtime, &secret, (instance, 1))
        )?;
        let proxy = async {
            proof.arrived().await?;
            tokio::time::sleep(Duration::from_millis(800)).await;
            // The runtime has already given up; a late commit cannot revive it.
            let _ = proof.commit().await;
            Ok::<_, io::Error>(())
        };
        let (runtime, proxy) = tokio::join!(pending.loaded(), proxy);
        proxy?;
        assert!(runtime.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn setup_rejects_another_generation_key_or_expired_claim() -> io::Result<()> {
        let instance = InstanceId::generate();
        let secret = key()?;
        for (generation, presented, expired) in
            [(2, secret, false), (1, key()?, false), (1, secret, true)]
        {
            let mut claim = claim(instance)?;
            if expired {
                claim.expires_at = Timestamp::now();
            }
            let (mut edge, mut runtime) = pair().await?;
            let (proxy, server) = tokio::join!(
                async move { offer(&mut edge, &presented, &claim).await },
                accept(&mut runtime, &secret, (instance, generation))
            );
            assert!(proxy.is_err() && server.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn disconnect_or_invalid_runtime_proof_never_confirms() -> io::Result<()> {
        let instance = InstanceId::generate();
        let secret = key()?;
        let claim = claim(instance)?;
        for forged in [false, true] {
            let (mut edge, mut runtime) = pair().await?;
            let (mut proof, mut pending) = tokio::try_join!(
                offer(&mut edge, &secret, &claim),
                accept(&mut runtime, &secret, (instance, 1))
            )?;
            if forged {
                pending.stream.write_all(&[0; 32]).await?;
            }
            drop(pending);
            assert!(proof.arrived().await.is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn staff_requests_need_the_key_and_generation_and_never_become_a_seat() -> io::Result<()>
    {
        let instance = InstanceId::generate();
        let secret = key()?;
        let target = |generation| Target {
            replica: instance.to_string(),
            generation,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let endpoint = listener.local_addr()?;
        let staff_target = target(1);
        let (answer, ()) = tokio::try_join!(
            staff::<String>(endpoint, &secret, &staff_target, &"ready"),
            async {
                let (mut socket, _) = listener.accept().await?;
                let Arrival::Staff(request) = receive(&mut socket, &secret, (instance, 1)).await?
                else {
                    return Err(refused());
                };
                assert_eq!(request.read::<String>()?, "ready");
                request.reply(&mut socket, &secret, &"done").await
            }
        )?;
        assert_eq!(answer, "done");
        for (presented, generation) in [(key()?, 1), (secret, 2)] {
            let expected = target(generation);
            let (sent, received) = tokio::join!(
                staff::<String>(endpoint, &presented, &expected, &"ready"),
                async {
                    let (mut socket, _) = listener.accept().await?;
                    receive(&mut socket, &secret, (instance, 1)).await
                }
            );
            assert!(sent.is_err() && received.is_err());
        }
        // A caller that only seats players refuses the request.
        let expected = target(1);
        let (sent, seat) = tokio::join!(
            staff::<String>(endpoint, &secret, &expected, &"ready"),
            async {
                let (mut socket, _) = listener.accept().await?;
                accept(&mut socket, &secret, (instance, 1)).await
            }
        );
        assert!(sent.is_err() && seat.is_err());
        Ok(())
    }
}
