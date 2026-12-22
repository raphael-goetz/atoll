use std::{
    net::{Ipv4Addr, Ipv6Addr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Router,
    http::{HeaderMap, StatusCode},
    response::Redirect,
    routing::post,
};
use tokio::net::TcpListener;

use super::*;

fn pin(
    answers: impl IntoIterator<Item = SocketAddr>,
    private: bool,
    plaintext: bool,
) -> Result<Pinned, Failure> {
    select(answers, |ip| {
        Answer::allow(permitted(ip, private, plaintext))
    })
    .map(|addresses| Pinned(addresses[0]))
}

#[tokio::test]
async fn link_local_and_metadata_addresses_are_never_private_targets() {
    let ip = |text: &str| text.parse::<IpAddr>().unwrap();
    for address in ["8.8.8.8", "2606:4700:4700::1111"] {
        assert_eq!(reach(ip(address)), Reach::Public, "{address}");
    }
    for address in [
        "127.0.0.1",
        "10.0.0.5",
        "172.16.0.1",
        "192.168.1.1",
        "::1",
        "fd12:3456::1",
        "::ffff:10.0.0.5",
    ] {
        assert_eq!(reach(ip(address)), Reach::Private, "{address}");
    }
    for address in ["169.254.169.254", "::ffff:169.254.169.254", "fe80::1"] {
        assert_eq!(reach(ip(address)), Reach::LinkLocal, "{address}");
    }
    for address in [
        "168.63.129.16",
        "100.100.100.200",
        "192.0.0.192",
        "0.0.0.0",
        "224.0.0.1",
        "::",
        "fd00:ec2::254",
        "fd20:ce::254",
        "64:ff9b::a9fe:a9fe",
    ] {
        assert_eq!(reach(ip(address)), Reach::Refused, "{address}");
    }
    let url = Url::parse("http://10.0.0.5:8080/v1").unwrap();
    assert_eq!(
        resolve(&url, |ip| Answer::allow(reach(ip) == Reach::Private)).await,
        Ok(vec![SocketAddr::from(([10, 0, 0, 5], 8080))])
    );
    assert_eq!(
        resolve(&url, |ip| Answer::allow(reach(ip) == Reach::Public)).await,
        Err(Failure::Denied)
    );
}

#[test]
fn url_checks_cannot_be_bypassed_by_plaintext_or_noncanonical_hosts() {
    let local = Ipv4Addr::LOCALHOST;
    for raw in [
        "ftp://example.invalid",
        "https://user@example.invalid",
        "https://example.invalid:0",
        "https://example.invalid/#fragment",
        "https://example.invalid/\n",
        "http://example.invalid",
        "http://[::]",
    ] {
        assert!(!validate_url(raw, true, true));
    }
    for raw in [
        format!("http://{local}/"),
        format!("http://[{}]/", Ipv6Addr::LOCALHOST),
        "http://localhost:3000".into(),
    ] {
        assert!(!validate_url(&raw, false, false));
        assert!(!validate_url(&raw, true, false));
        assert!(!validate_url(&raw, false, true));
        assert!(validate_url(&raw, true, true));
    }
    for raw in [
        "https://localhost./".into(),
        "https://test.localhost/".into(),
        format!("https://{}/", u32::from(local)),
        format!("https://{:#x}/", u32::from(local)),
        format!("https://[{}]/", local.to_ipv6_mapped()),
    ] {
        assert!(!validate_url(&raw, false, false));
        assert!(validate_url(&raw, true, false));
    }
    assert!(validate_url("https://example.invalid/hook", false, false));
}

#[test]
fn private_literals_and_mixed_dns_answers_fail_closed() {
    let good = SocketAddr::from(([8, 8, 8, 8], 443));
    let good_v6 = SocketAddr::from(([0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111], 443));
    assert_eq!(pin([], false, false), Err(Failure::Dns));
    assert_eq!(pin([good_v6, good], false, false), Ok(Pinned(good_v6)));
    assert_eq!(pin([good], true, true), Err(Failure::Denied));
    let v4 = [
        [0, 0, 0, 0],
        [0, 0, 0, 1],
        [10, 0, 0, 1],
        [100, 100, 100, 200],
        [127, 0, 0, 2],
        [168, 63, 129, 16],
        [169, 254, 1, 2],
        [169, 254, 169, 254],
        [172, 31, 0, 1],
        [192, 168, 0, 1],
        [198, 18, 0, 1],
        [224, 0, 0, 1],
        [255, 255, 255, 255],
    ];
    let v6 = [
        [0; 8],
        [0, 0, 0, 0, 0, 0, 0, 1],
        [0xfc00, 0, 0, 0, 0, 0, 0, 1],
        [0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254],
        [0xfe80, 0, 0, 0, 0, 0, 0, 1],
        [0xff02, 0, 0, 0, 0, 0, 0, 1],
        [0x64, 0xff9b, 0, 0, 0, 0, 0x7f00, 1],
        [0x2002, 0x7f00, 1, 0, 0, 0, 0, 1],
        [0x2001, 0, 0, 0, 0, 0, 0, 1],
    ];
    let blocked = v4
        .into_iter()
        .map(Ipv4Addr::from)
        .flat_map(|ip| [IpAddr::V4(ip), IpAddr::V6(ip.to_ipv6_mapped())])
        .chain(v6.into_iter().map(|ip| IpAddr::V6(ip.into())));
    for address in blocked {
        let destination = SocketAddr::new(address, 443);
        let url = format!("https://{destination}/");
        assert!(!validate_url(&url, false, false));
        assert!(validate_url(&url, true, false));
        assert_eq!(pin([destination], false, false), Err(Failure::Denied));
        assert_eq!(pin([good, destination], false, false), Err(Failure::Denied));
        assert_eq!(pin([destination], true, false), Ok(Pinned(destination)));
    }
}

#[tokio::test]
async fn pinned_resolver_returns_only_the_validated_address() {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 1234));
    let pinned = pin([address], true, true).unwrap();
    let name = "receiver.invalid".parse::<Name>().unwrap();
    let resolved = pinned.resolve(name).await.unwrap().collect::<Vec<_>>();
    assert_eq!(resolved, [address]);
}

#[tokio::test]
async fn refuses_redirects_and_bounds_untrusted_receiver_diagnostics() {
    let connections = Arc::new(AtomicUsize::new(0));
    let visits = connections.clone();
    let app = Router::new()
        .route("/redirect", post(|| async { Redirect::temporary("/echo") }))
        .route(
            "/echo",
            post(move |headers: HeaderMap| async move {
                visits.fetch_add(1, Ordering::SeqCst);
                assert_eq!(headers["idempotency-key"], headers["x-atoll-event-id"]);
                assert_eq!(headers["x-atoll-timestamp"], "123");
                let reflected = headers["x-atoll-signature"].to_str().unwrap();
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "Too many requests {reflected} {} later",
                        "busy ".repeat(500)
                    ),
                )
            }),
        );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let receiver = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let attempt = async |path: &str| {
        send(
            &format!("http://{address}/{path}"),
            true,
            true,
            "event",
            "123",
            "reflected",
            vec![],
        )
        .await
    };
    let result = attempt("redirect").await;
    assert_eq!(result.status, Some(307));
    assert_eq!(result.error.as_deref(), Some("redirect"));
    assert_eq!(connections.load(Ordering::SeqCst), 0);
    let result = attempt("echo").await;
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    assert_eq!(result.status, Some(429));
    assert_eq!(result.error.as_deref(), Some("http"));
    assert!(result.excerpt.starts_with("Too many requests [redacted] "));
    assert!(!result.excerpt.contains("reflected"));
    assert!(!result.excerpt.contains("later"));
    assert!(result.excerpt.len() <= EXCERPT_BYTES);
    receiver.abort();
}

#[test]
fn every_usable_answer_is_kept_in_order_and_skipped_ones_are_left_out() {
    let at = |ip: &str| SocketAddr::new(ip.parse().unwrap(), 11434);
    let judge = |ip: IpAddr| match reach(ip) {
        Reach::Private => Answer::Use,
        Reach::LinkLocal => Answer::Skip,
        _ => Answer::Refuse,
    };
    assert_eq!(
        select([at("::1"), at("127.0.0.1"), at("::1")], judge),
        Ok(vec![at("::1"), at("127.0.0.1")])
    );
    assert_eq!(
        select([at("fe80::1"), at("192.168.1.4")], judge),
        Ok(vec![at("192.168.1.4")])
    );
    assert_eq!(select([at("fe80::1")], judge), Err(Failure::Denied));
    assert_eq!(
        select([at("192.168.1.4"), at("8.8.8.8")], judge),
        Err(Failure::Denied)
    );
    assert_eq!(select([], judge), Err(Failure::Dns));
}
