//! The provider client and session loop against the deterministic fake.
#![cfg(test)]

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use atoll_ai::{
    ApiKey, DraftKind, DraftProposal, Estimate, Ledger, LimitError, Limits, Message, Meter,
    MeterError, OpenAiCompatible, Pricing, ProviderError, ProviderKind, ProviderSettings,
    Reservation, Role, StepResult, TurnError, Usage,
    fake::{FakeProvider, Reply},
    run,
};

const MARKER: &str = "sk-SYNTHETIC-MARKER-0001";

struct Books {
    kind: ProviderKind,
    limits: Limits,
    pricing: Pricing,
    ledger: Mutex<Ledger>,
    stall_until: Option<Instant>,
}

impl Books {
    fn new(kind: ProviderKind, limits: Limits) -> Self {
        Self {
            kind,
            limits,
            pricing: Pricing {
                prompt_micros_per_1k: 1000,
                completion_micros_per_1k: 1000,
            },
            ledger: Mutex::default(),
            stall_until: None,
        }
    }
}

impl Meter for Books {
    fn reserve(&self, estimate: Estimate) -> Result<Reservation, MeterError> {
        if let Some(end) = self.stall_until {
            std::thread::sleep(end.saturating_duration_since(Instant::now()));
        }
        Ok(self
            .ledger
            .lock()
            .unwrap()
            .reserve(self.kind, &self.limits, &self.pricing, estimate)?)
    }
    fn settle(&self, reservation: Reservation, usage: Option<Usage>) -> Result<(), MeterError> {
        self.ledger
            .lock()
            .unwrap()
            .settle(self.kind, &self.pricing, reservation, usage);
        Ok(())
    }
    fn release(&self, reservation: Reservation) -> Result<(), MeterError> {
        self.ledger.lock().unwrap().release(reservation);
        Ok(())
    }
}

fn client(fake: &FakeProvider, kind: ProviderKind) -> OpenAiCompatible {
    let key = (kind == ProviderKind::Remote).then(|| ApiKey::new(MARKER).unwrap());
    OpenAiCompatible::new(
        ProviderSettings {
            kind,
            endpoint: fake.endpoint().into(),
            model: "fake-model".into(),
        },
        key,
        Duration::from_secs(5),
    )
    .unwrap()
}

fn prompt() -> Vec<Message> {
    vec![
        Message::new(Role::System, "Answer with JSON."),
        Message::new(Role::User, "A glowing blade."),
    ]
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

const VALID: &str =
    r#"{"key":"demo:blade","name":"Blade","payload":{"material":"minecraft:iron_sword"}}"#;

#[tokio::test]
async fn an_invalid_answer_is_repaired_once_and_then_accepted() {
    let fake = FakeProvider::start([
        Reply::Answer("not json".into()),
        Reply::Answer(VALID.into()),
    ])
    .await
    .unwrap();
    let books = Books::new(ProviderKind::Local, Limits::default());
    let outcome = run(
        &client(&fake, ProviderKind::Local),
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Item, answer),
    )
    .await
    .unwrap();
    assert_eq!(outcome.value.key, "demo:blade");
    assert_eq!(outcome.steps.len(), 2);
    assert!(matches!(
        outcome.steps[0].result,
        StepResult::Rejected { .. }
    ));
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].authorization.is_none());
    // The repair round carries the rejection back to the model.
    let repair = requests[1].body["messages"].as_array().unwrap();
    assert!(
        repair.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("JSON object")
    );
    let ledger = *books.ledger.lock().unwrap();
    assert_eq!(ledger.requests, 2);
    assert_eq!(ledger.tokens_reserved, 0);
    assert_eq!(ledger.cost_used_micros, 0);
}

#[tokio::test]
async fn repeated_or_persistent_invalid_answers_stop_the_turn() {
    let fake = FakeProvider::start([
        Reply::Answer("[]".into()),
        Reply::Answer("[]".into()),
        Reply::Answer(VALID.into()),
    ])
    .await
    .unwrap();
    let books = Books::new(ProviderKind::Local, Limits::default());
    let error = run(
        &client(&fake, ProviderKind::Local),
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Item, answer),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, TurnError::Repeated(..)));
    assert_eq!(fake.requests().len(), 2);

    let limits = Limits {
        max_repairs: 0,
        ..Limits::default()
    };
    let books = Books::new(ProviderKind::Local, limits);
    let fake = FakeProvider::start([Reply::Answer(r#"{"key":"a:b","name":"x"}"#.into())])
        .await
        .unwrap();
    let error = run(
        &client(&fake, ProviderKind::Local),
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Mob, answer),
    )
    .await
    .unwrap_err();
    let TurnError::Invalid(rejection, steps) = error else {
        panic!("expected a rejection");
    };
    assert_eq!(steps.len(), 1);
    assert!(!rejection.reason.is_empty());
}

#[tokio::test]
async fn the_key_is_sent_only_as_a_header_and_never_echoed() {
    let fake = FakeProvider::start([Reply::Status(401)]).await.unwrap();
    let limits = Limits {
        cost_budget_micros: 1_000_000,
        ..Limits::default()
    };
    let books = Books::new(ProviderKind::Remote, limits);
    let provider = client(&fake, ProviderKind::Remote);
    assert!(!format!("{provider:?}").contains(MARKER));
    let error = run(
        &provider,
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Item, answer),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        TurnError::Provider(ProviderError::Rejected(401), _)
    ));
    let text = format!("{error} {error:?} {:?}", error.steps());
    assert!(!text.contains(MARKER), "{text}");
    let requests = fake.requests();
    assert_eq!(
        requests[0].authorization.as_deref(),
        Some(format!("Bearer {MARKER}").as_str())
    );
    assert!(!requests[0].body.to_string().contains(MARKER));
    // A rejected request may be charged and is never repeated.
    assert_eq!(requests.len(), 1);
    assert!(books.ledger.lock().unwrap().uncertain_micros > 0);
}

#[tokio::test]
async fn a_slow_reservation_expires_before_dispatch() {
    let fake = FakeProvider::start([Reply::Answer(VALID.into())])
        .await
        .unwrap();
    let client = client(&fake, ProviderKind::Local);
    let mut books = Books::new(ProviderKind::Local, Limits::default());
    let end = Instant::now() + Duration::from_millis(100);
    books.stall_until = Some(end);
    let result = run(&client, &books, &books.limits, prompt(), end, |_| Ok(())).await;
    assert!(matches!(result, Err(TurnError::Deadline(_))));
    assert!(fake.requests().is_empty());
    assert_eq!(*books.ledger.lock().unwrap(), Ledger::default());
}

#[tokio::test]
async fn the_cost_limit_stops_requests_before_they_are_sent() {
    let fake = FakeProvider::start([Reply::Answer(VALID.into())])
        .await
        .unwrap();
    let books = Books::new(ProviderKind::Remote, Limits::default());
    let error = run(
        &client(&fake, ProviderKind::Remote),
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Item, answer),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        TurnError::Meter(MeterError::Limit(LimitError::PaidSpendingDisabled), _)
    ));
    let limits = Limits {
        cost_budget_micros: 10,
        ..Limits::default()
    };
    let books = Books::new(ProviderKind::Remote, limits);
    let error = run(
        &client(&fake, ProviderKind::Remote),
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Item, answer),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        TurnError::Meter(MeterError::Limit(LimitError::Cost), _)
    ));
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn a_missing_usage_report_keeps_the_reservation_charged() {
    let fake = FakeProvider::start([Reply::Unmetered(VALID.into())])
        .await
        .unwrap();
    let limits = Limits {
        cost_budget_micros: 1_000_000,
        ..Limits::default()
    };
    let books = Books::new(ProviderKind::Remote, limits);
    run(
        &client(&fake, ProviderKind::Remote),
        &books,
        &books.limits,
        prompt(),
        deadline(),
        |answer| DraftProposal::parse(DraftKind::Item, answer),
    )
    .await
    .unwrap();
    let ledger = *books.ledger.lock().unwrap();
    assert!(ledger.uncertain_micros > 0);
    assert_eq!(ledger.uncertain_micros, ledger.cost_used_micros);
}

#[tokio::test]
async fn a_pinned_client_tries_every_checked_address_without_a_lookup() {
    let fake = FakeProvider::start([Reply::Answer(r#"{"ok":true}"#.into())])
        .await
        .unwrap();
    let address: std::net::SocketAddr = fake
        .endpoint()
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // The fake listens on IPv4 only, so the first address refuses, as with a
    // `localhost` that gives `::1` first.
    let refusing = std::net::SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, address.port()));
    // The name does not exist, so only the pinned addresses can answer.
    let endpoint = fake
        .endpoint()
        .replace("127.0.0.1", "models.atoll-test.internal");
    let client = OpenAiCompatible::pinned(
        ProviderSettings {
            kind: ProviderKind::Local,
            endpoint,
            model: "fake-local".into(),
        },
        None,
        Duration::from_secs(5),
        &[refusing, address],
    )
    .unwrap();
    let request = atoll_ai::ChatRequest {
        messages: vec![],
        max_tokens: 8,
        json: true,
    };
    let answer = atoll_ai::Provider::complete(&client, &request)
        .await
        .unwrap();
    assert_eq!(answer.content, r#"{"ok":true}"#);
}
