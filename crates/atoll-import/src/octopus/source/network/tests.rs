use std::{
    future::{Ready, ready},
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{Router, routing::post};
use tokio::net::TcpListener;
use tonic::{Response, Status, server::UnaryService};
use tracing_subscriber::{filter::LevelFilter, util::SubscriberInitExt};

use super::*;
use crate::octopus::source::Source;

const MARKER: &str = "synthetic-client-marker";

#[derive(Clone, Copy)]
enum Scenario {
    Retry,
    Drift,
    MissingProtocol,
    Rejected,
    Oversize,
    BadPage,
    Unavailable,
}

#[derive(Clone)]
struct Peer {
    calls: Arc<AtomicUsize>,
    scenario: Scenario,
}

impl UnaryService<Selection> for Peer {
    type Response = Batch;
    type Future = Ready<Result<Response<Batch>, Status>>;

    fn call(&mut self, request: Request<Selection>) -> Self::Future {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(
            request
                .metadata()
                .get("authorization")
                .is_some_and(|v| v == MARKER)
        );
        let query = request.into_inner();
        assert_eq!(query.pattern, "notices.*");
        assert!(query.history);
        assert_eq!(query.storage, 1);
        let Some(window) = query.window else {
            return ready(Err(Status::invalid_argument("missing page")));
        };
        assert_eq!(window.size, PAGE_SIZE);
        let mut count = 1;
        let mut version = 1;
        let mut next = None;
        match self.scenario {
            Scenario::MissingProtocol => return ready(Err(Status::unimplemented("unsupported"))),
            Scenario::Rejected => return ready(Err(Status::unauthenticated(MARKER))),
            Scenario::Unavailable => return ready(Err(Status::unavailable("retry"))),
            Scenario::Drift => version += call as i64,
            Scenario::Oversize => count += PAGE_SIZE,
            Scenario::BadPage => next = Some(1),
            Scenario::Retry if call == 0 => return ready(Err(Status::unavailable("retry"))),
            Scenario::Retry if window.page == 1 => {
                count = PAGE_SIZE;
                next = Some(2);
            }
            Scenario::Retry => assert_eq!(window.page, 2),
        }
        let rows = (0..count)
            .map(|row| {
                let id = uuid::Uuid::from_u128(((window.page - 1) * PAGE_SIZE + row + 1) as u128);
                let data = Struct {
                    fields: [(
                        "title".to_owned(),
                        prost_types::Value {
                            kind: Some(Kind::StringValue("First light".into())),
                        },
                    )]
                    .into_iter()
                    .collect(),
                };
                Versioned {
                    document: Some(Document {
                        key: format!("notices.{id}"),
                        data: Some(data),
                        ..Document::default()
                    }),
                    revision: 1,
                    version,
                }
            })
            .collect();
        ready(Ok(Response::new(Batch {
            rows,
            navigation: Some(Navigation {
                page: window.page,
                size: PAGE_SIZE,
                next,
            }),
        })))
    }
}

async fn fake(
    scenario: Scenario,
) -> Result<(Network, Arc<AtomicUsize>), Box<dyn std::error::Error>> {
    let calls = Arc::new(AtomicUsize::new(0));
    let peer = Peer {
        calls: calls.clone(),
        scenario,
    };
    let server = Router::new().route(
        QUERY,
        post(move |request: axum::extract::Request| {
            let peer = peer.clone();
            async move {
                tonic::server::Grpc::new(ProstCodec::default())
                    .unary(peer, request)
                    .await
            }
        }),
    );
    let socket = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).await?;
    let origin = format!("http://{}", socket.local_addr()?);
    tokio::spawn(async move { axum::serve(socket, server).await });
    let remote = Network::new(
        &origin,
        std::slice::from_ref(&origin),
        "TEST_SOURCE",
        vec!["notices".into()],
    )?;
    Ok((remote, calls))
}

#[tokio::test]
async fn verifies_pages_retries_and_reads_the_same_snapshot_twice()
-> Result<(), Box<dyn std::error::Error>> {
    let (network, calls) = fake(Scenario::Retry).await?;
    let rows = network.read(MARKER).await?;
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert_eq!(rows.len(), PAGE_SIZE as usize + 1);
    assert!(
        rows.iter()
            .all(|row| row.issue.is_none() && row.value["title"] == "First light")
    );
    Ok(())
}

#[tokio::test]
async fn rejects_inconsistent_and_unsupported_sources() -> Result<(), Box<dyn std::error::Error>> {
    for (scenario, reason, attempts) in [
        (Scenario::MissingProtocol, SourceError::Version, 1),
        (Scenario::Drift, SourceError::Changed, 2),
        (Scenario::Oversize, SourceError::Limit, 1),
        (Scenario::BadPage, SourceError::Invalid, 1),
        (Scenario::Unavailable, SourceError::Read, 3),
    ] {
        let (network, calls) = fake(scenario).await?;
        assert_eq!(network.read(MARKER).await.err(), Some(reason));
        assert_eq!(calls.load(Ordering::SeqCst), attempts);
    }
    Ok(())
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("capture unavailable"))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn credentials_do_not_escape_on_peer_rejection() -> Result<(), Box<dyn std::error::Error>> {
    let logs = Capture::default();
    let writer = logs.clone();
    let _guard = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_max_level(LevelFilter::TRACE)
        .finish()
        .set_default();
    let (network, _) = fake(Scenario::Rejected).await?;
    let error = network
        .read(MARKER)
        .await
        .err()
        .ok_or("expected rejection")?;
    assert_eq!(error, SourceError::Credential);
    assert!(!format!("{error} {error:?}").contains(MARKER));
    let captured = logs.0.lock().map_err(|_| "capture unavailable")?;
    assert!(!String::from_utf8_lossy(&captured).contains(MARKER));
    Ok(())
}

#[test]
fn refuses_non_exact_origins_and_versions_before_credentials_or_io() {
    let allowed = ["https://source.invalid".to_owned()];
    let network = |origin: &str, version| {
        Source::network(
            origin,
            &allowed,
            "TEST_SOURCE",
            version,
            vec!["notices".into()],
        )
    };
    assert_eq!(network(&allowed[0], 2).err(), Some(SourceError::Version));
    for url in [
        "https://source.invalid.evil.invalid",
        "https://source.invalid:444",
        "https://source.invalid/path",
        "https://source.invalid?query",
        "https://source.invalid#fragment",
        "https://name@source.invalid",
        "http://source.invalid",
    ] {
        assert_eq!(network(url, 1).err(), Some(SourceError::Origin));
    }
}
