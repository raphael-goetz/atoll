//! The chain without the page: conflicts, refusals and lost answers.
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use atoll_client::Client;
use atoll_kraken::{
    Kraken,
    distribution::{Acknowledgement, ClientMessage, ConsumerKind, Grant, Hub, Phase},
};
use atoll_types::{ApiError, ErrorCode, Scope};
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    super::publish::{self, Done, NAME, Order, Step, Stop},
    Bench, line, rich,
};
use crate::route_tests::change;

async fn order(bench: &Bench, name: &str) -> Order {
    Order {
        seen: bench.now().await.pins(),
        lines: Some([name.into(), "Come in".into()]),
        picture: None,
        seats: 20,
    }
}

async fn run(client: &Client, order: &Order) -> Result<Done, Stop> {
    publish::run(client, order, |_| {}).await
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 64, 64);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&[90, 20, 80].repeat(64 * 64))
        .unwrap();
    writer.finish().unwrap();
    bytes
}

#[tokio::test]
async fn a_picture_changes_nothing_else_and_a_second_press_publishes_nothing() {
    let bench = Bench::new().await;
    bench
        .publish("hub:list", "atoll.server_list", &rich())
        .await;
    let order = Order {
        seen: bench.now().await.pins(),
        lines: None,
        picture: Some(png()),
        seats: 20,
    };
    let client = bench.client();
    let mut steps = Vec::new();
    let done = publish::run(&client, &order, |step| steps.push(step)).await;
    assert_eq!(done, Ok(Done::Offline));
    assert!(steps.contains(&Step::Picture) && steps.ends_with(&[Step::Waiting]));
    let now = bench.now().await;
    assert_eq!(now.generation, 2);
    let icon = now.icon().unwrap().clone();
    let hash = icon["hash"].as_str().unwrap();
    assert_eq!(client.asset_bytes(hash).await.unwrap(), png());
    let mut expected = rich();
    expected["normal"]["icon"] = icon;
    assert_eq!(now.list.unwrap().payload, expected);
    assert_eq!(run(&client, &order).await, Ok(Done::Offline));
    assert_eq!(bench.now().await.generation, 2);
    assert!(bench.open_drafts().await.is_empty());
}

#[tokio::test]
async fn an_older_text_entry_stays_published_and_the_new_entry_wins() {
    let bench = Bench::new().await;
    let motd = json!({
        "locales":{"network_default":"en","required":[]},"refresh_ticks":40,
        "lines":[line("Harbor"),line("Since June")],"maintenance":[line("Closed"),line("")]
    });
    bench.publish("hub:motd", "atoll.motd", &motd).await;
    let order = order(&bench, "Pier").await;
    assert_eq!(run(&bench.client(), &order).await, Ok(Done::Offline));
    let now = bench.now().await;
    assert_eq!(now.motd.as_ref().unwrap().payload, motd);
    let list = &now.list.as_ref().unwrap().payload;
    assert_eq!(list["refresh_ticks"], 40);
    assert_eq!(list["maintenance"]["lines"], motd["maintenance"]);
    assert_eq!(now.text().unwrap()[0], "Pier");
}

#[tokio::test]
async fn a_refused_check_says_why_and_leaves_no_draft() {
    let bench = Bench::new().await;
    let order = order(&bench, &"W".repeat(64)).await;
    let Err(Stop::Refused(error)) = run(&bench.client(), &order).await else {
        panic!("a line of 64 wide letters was accepted");
    };
    assert!(error.message.contains("px"), "{}", error.message);
    assert!(bench.open_drafts().await.is_empty());
    assert_eq!(bench.now().await.generation, 0);
}

#[tokio::test]
async fn somebody_elses_new_name_is_never_overwritten() {
    let bench = Bench::new().await;
    let client = bench.client();
    let first = order(&bench, "Harbor").await;
    let late = order(&bench, "Pier").await;
    assert_eq!(run(&client, &first).await, Ok(Done::Offline));
    assert_eq!(run(&client, &late).await, Err(Stop::Changed));
    assert_eq!(bench.now().await.text().unwrap()[0], "Harbor");
    assert!(bench.open_drafts().await.is_empty());

    // Another entry in the same environment is no conflict.
    let next = order(&bench, "Pier").await;
    let message = json!({
        "locales":{"network_default":"en","required":[]},"placeholders":{},"text":line("Hello")
    });
    bench.publish("hub:hello", "atoll.message", &message).await;
    assert_eq!(run(&client, &next).await, Ok(Done::Offline));
    assert_eq!(bench.now().await.text().unwrap()[0], "Pier");
}

#[tokio::test]
async fn a_draft_that_was_left_behind_is_replaced() {
    let bench = Bench::new().await;
    let left = bench.draft(NAME).await;
    let foreign = bench.draft("Autumn").await;
    let order = order(&bench, "Harbor").await;
    assert_eq!(run(&bench.client(), &order).await, Ok(Done::Offline));
    let open = bench.open_drafts().await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["draft_id"], foreign.as_str());
    assert_ne!(open[0]["draft_id"], left.as_str());
}

#[tokio::test]
async fn a_required_approval_ends_at_the_review() {
    let bench = Bench::new().await;
    let client = bench.client();
    let input = json!({"environment":"dev"});
    let environment = client
        .read::<Value>("kraken.environment.get", &input)
        .await
        .unwrap()
        .output;
    let input = json!({"environment":"dev","expected_version":environment["settings_version"],
        "required_approvals":1,"exclude_author":true});
    change(&client, "kraken.environment.configure", input).await;
    assert_eq!(bench.now().await.approvals, 1);
    let order = order(&bench, "Harbor").await;
    let Ok(Done::Sent { draft }) = run(&client, &order).await else {
        panic!("the change did not wait for approval");
    };
    let open = bench.open_drafts().await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["draft_id"], draft.as_str());
    assert_eq!(open[0]["status"], "in_review");
    assert_eq!(bench.now().await.generation, 0);
}

#[tokio::test]
async fn the_chain_ends_when_the_proxy_shows_or_rejects_the_release() {
    let bench = Bench::new().await;
    let client = bench.client();
    let hub = Hub::new(Kraken::new(bench.store.clone(), bench.network), "dev", 4).unwrap();
    let grant =
        Grant::new("proxy.edge", ConsumerKind::Proxy, "dev").allow_schema("atoll.server_list");
    for (generation, answer) in [
        (1, None),
        (
            2,
            Some(ApiError::new(ErrorCode::Conflict, "No room for it")),
        ),
    ] {
        let order = order(&bench, &format!("Harbor {generation}")).await;
        let proxy = async {
            while bench.now().await.generation < generation {
                tokio::task::yield_now().await;
            }
            let mut feed = hub.subscribe(grant.clone(), grant.hello()).await.unwrap();
            let last = answer.clone().map_or(Phase::Activated, Phase::Rejected);
            for phase in [Phase::Downloaded, Phase::Staged, last] {
                let ack = Acknowledgement::new("proxy.edge", generation, phase);
                feed.receive(ClientMessage::Ack(ack)).await.unwrap();
            }
        };
        let (result, ()) = tokio::join!(run(&client, &order), proxy);
        match &answer {
            None => assert_eq!(result, Ok(Done::Seen)),
            Some(error) => assert_eq!(result, Err(Stop::Rejected(error.message.clone()))),
        }
    }
}

/// Pass requests on, but lose the answers to some applied changes.
async fn lossy(bench: &Bench, operation: &'static str, lost: usize) -> (Client, Arc<AtomicUsize>) {
    let left = Arc::new(AtomicUsize::new(lost));
    let (target, counter) = (bench.base.clone(), left.clone());
    let http = reqwest::Client::new();
    let relay = move |method: axum::http::Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let (http, target, left) = (http.clone(), target.clone(), counter.clone());
        async move {
            let lose = uri.path().ends_with(operation)
                && serde_json::from_slice::<Value>(&body).is_ok_and(|c| c["mode"] == "apply")
                && left
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .is_ok();
            let mut request = http.request(method, format!("{target}{uri}")).body(body);
            for (name, value) in &headers {
                match name.as_str() {
                    "host" | "content-length" => {}
                    "origin" => request = request.header(name, &target),
                    _ => request = request.header(name, value),
                }
            }
            let answer = request.send().await.unwrap();
            let status = answer.status();
            let kind = answer.headers().get("content-type").cloned();
            let bytes = answer.bytes().await.unwrap();
            if lose {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            let mut response: Response = (status, bytes).into_response();
            if let Some(kind) = kind {
                response.headers_mut().insert("content-type", kind);
            }
            response
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(relay);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new(&base)
        .unwrap()
        .cookie(bench.token.clone())
        .with_scope(Scope::Network(bench.network));
    (client, left)
}

#[tokio::test]
async fn a_lost_answer_never_publishes_twice() {
    for operation in [
        "kraken.draft.create",
        "kraken.draft.add",
        "kraken.review.request",
        "kraken.release.publish",
    ] {
        let bench = Bench::new().await;
        let (client, left) = lossy(&bench, operation, 1).await;
        let order = order(&bench, "Harbor").await;
        assert_eq!(run(&client, &order).await, Ok(Done::Offline), "{operation}");
        assert_eq!(left.load(Ordering::SeqCst), 0, "{operation}");
        assert_eq!(bench.now().await.generation, 1, "{operation}");
        assert!(bench.open_drafts().await.is_empty(), "{operation}");
    }
    // The connection stays away right after the publication.
    let bench = Bench::new().await;
    let (client, _) = lossy(&bench, "kraken.release.publish", 5).await;
    let order = order(&bench, "Harbor").await;
    assert!(matches!(run(&client, &order).await, Err(Stop::Lost(_))));
    assert_eq!(bench.now().await.generation, 1);
    assert_eq!(run(&client, &order).await, Ok(Done::Offline));
    assert_eq!(bench.now().await.generation, 1);
    assert!(bench.open_drafts().await.is_empty());
}
