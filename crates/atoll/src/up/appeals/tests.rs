use super::*;
use atoll_moderation::{
    appeals::{Decide, Outcome as Ruling, Via},
    cases::{self, Edit},
    decisions::{Change, Confirmation, NetworkPolicy, RoleLimits, commit, configure},
};
use atoll_store::{ReadTransaction, Table};
use atoll_types::{
    AccountId, CaseId,
    moderation::{Explanation, SanctionId, SanctionKind, SanctionScope},
    players::PlayerRef,
    sanctions::Issue,
};
use axum::body::Body;

const ORIGIN: &str = "https://play.example.org";

fn request(method: Method, path: &str, body: &str) -> Request {
    axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "play.example.org")
        .header("x-real-ip", "192.0.2.10")
        .header("origin", ORIGIN)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

fn desk() -> (Arc<Desk>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    (
        Arc::new(Desk::new(
            store,
            NetworkId::generate(),
            [53; 32],
            ORIGIN.into(),
        )),
        dir,
    )
}

async fn send(desk: &Arc<Desk>, request: Request, expected: StatusCode) -> String {
    let response = only_appeals(State(desk.clone()), request).await;
    assert_eq!(response.status(), expected);
    let headers = response.headers();
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["x-frame-options"], "DENY");
    let policy = headers["content-security-policy"].to_str().unwrap();
    for rule in [
        "frame-ancestors 'none'",
        "script-src 'none'",
        "form-action 'self'",
        "base-uri 'none'",
    ] {
        assert!(policy.contains(rule));
    }
    assert!(!headers.contains_key("set-cookie"));
    assert!(!headers.contains_key("access-control-allow-origin"));
    let bytes = to_bytes(response.into_body(), 512 * 1024).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn the_owner_must_enable_both_settings_and_keep_identity_checks() {
    let parse =
        |args: &[&str]| crate::up::command().try_get_matches_from(["up"].iter().chain(args));
    let local = "127.0.0.1:8082";
    assert!(!parse(&[]).unwrap().contains_id("listen-appeals"));
    assert!(parse(&["--listen-appeals", local]).is_err());
    assert!(parse(&["--appeal-origin", ORIGIN]).is_err());
    assert!(
        parse(&[
            "--listen-appeals",
            local,
            "--appeal-origin",
            ORIGIN,
            "--offline-dev"
        ])
        .is_err()
    );
    for bad in ["0.0.0.0:8082", "[::]:8082", "127.0.0.1:0"] {
        assert!(address(bad).is_err());
    }
    for bad in [
        "http://play.example.org",
        "https://user@play.example.org",
        "https://play.example.org/path",
        "https://play.example.org?x",
        "https://play.example.org#x",
        "https://127.0.0.1",
        "https://localhost",
        "https://play.example.org/../",
    ] {
        assert!(origin(bad).is_err());
    }
    let args = parse(&["--listen-appeals", local, "--appeal-origin", ORIGIN]).unwrap();
    let (open, close) =
        crate::up::Doors::commands(&args, "127.0.0.1:25565".parse().unwrap()).unwrap();
    for line in [open, close] {
        assert!(line.contains(ORIGIN) && line.contains(local));
    }
}

#[tokio::test]
async fn the_only_page_is_a_scriptless_localized_form_that_cannot_be_framed() {
    let (desk, _dir) = desk();
    for path in [
        "/",
        "/studio",
        "/sanctions",
        "/v1/operations/network.list",
        "/appeal?code=private",
        "/appeal/",
        "/appeal/../",
    ] {
        let html = send(&desk, request(Method::GET, path, ""), StatusCode::NOT_FOUND).await;
        assert!(html.is_empty());
    }
    send(
        &desk,
        request(Method::PUT, "/appeal", ""),
        StatusCode::METHOD_NOT_ALLOWED,
    )
    .await;
    for (languages, lang, label) in [
        ("fr, de-AT, en;q=0.1", "de", "Code prüfen"),
        ("de;q=0.2, en-US;q=0.8", "en", "Check code"),
        ("de;q=0", "en", "Check code"),
    ] {
        let mut get = request(Method::GET, "/appeal", "");
        get.headers_mut()
            .insert("accept-language", HeaderValue::from_static(languages));
        let html = send(&desk, get, StatusCode::OK).await;
        assert!(html.contains(&format!("lang=\"{lang}\"")) && html.contains(label));
        assert!(html.contains("action=\"/appeal\" method=\"post\""));
        assert!(!html.contains("<script") && !html.contains("url(\"fonts/"));
        assert!(html.contains("data:font/woff2;base64,") && !html.contains("name=\"player\""));
    }
}

#[tokio::test]
async fn require_one_trusted_peer_and_our_exact_origin_before_accepting_a_body() {
    let (desk, _dir) = desk();
    let post = || request(Method::POST, "/appeal", "code=wrong");
    for (key, value) in [
        ("origin", "null"),
        ("origin", "https://other.example.org"),
        ("host", "other.example.org"),
        ("sec-fetch-site", "cross-site"),
    ] {
        let mut bad = post();
        bad.headers_mut()
            .insert(key, HeaderValue::from_static(value));
        send(&desk, bad, StatusCode::FORBIDDEN).await;
    }
    let mut missing = post();
    missing.headers_mut().remove("origin");
    send(&desk, missing, StatusCode::FORBIDDEN).await;
    let mut duplicate = post();
    duplicate
        .headers_mut()
        .append("origin", HeaderValue::from_static(ORIGIN));
    send(&desk, duplicate, StatusCode::FORBIDDEN).await;
    let mut addresses = post();
    addresses.headers_mut().remove("x-real-ip");
    send(&desk, addresses, StatusCode::BAD_REQUEST).await;
    let mut addresses = post();
    addresses
        .headers_mut()
        .append("x-real-ip", HeaderValue::from_static("192.0.2.11"));
    send(&desk, addresses, StatusCode::BAD_REQUEST).await;
    let mut raw = post();
    raw.headers_mut()
        .insert("content-type", HeaderValue::from_static("text/plain"));
    send(&desk, raw, StatusCode::UNSUPPORTED_MEDIA_TYPE).await;
    let huge = request(Method::POST, "/appeal", &"x".repeat(MAX_BODY + 1));
    send(&desk, huge, StatusCode::PAYLOAD_TOO_LARGE).await;
}

#[test]
fn a_single_address_cannot_exhaust_the_shared_window_or_evade_it_with_ipv6() {
    let mut limits = Limits::default();
    let now = Instant::now();
    for n in 0..10 {
        assert!(limits.take(format!("2001:db8::{n}").parse().unwrap(), true, now));
    }
    assert!(!limits.take("2001:db8::ff".parse().unwrap(), true, now));
    let host = "192.0.2.1".parse().unwrap();
    for n in 1..=11 {
        let ip = format!("192.0.2.{n}").parse().unwrap();
        for _ in 0..10 {
            assert!(limits.take(ip, true, now));
        }
    }
    assert!(!limits.take("192.0.2.12".parse().unwrap(), true, now));
    assert_eq!(limits.posts.len(), 120);
    assert!(limits.take(host, false, now));
    assert!(limits.take(host, true, now + WINDOW));
    assert_eq!(limits.posts.len(), 1);
    assert!(limits.reads.is_empty());
}

#[tokio::test]
async fn misses_and_name_probes_share_one_response_and_time_floor_without_writes() {
    let (desk, _dir) = desk();
    let mut previous = None;
    for body in [
        "code=not-a-code",
        "code=XXXX-XXXX-XXXX",
        "name=Someone",
        "code=XXXX-XXXX-XXXA&round=1&statement=spam",
        "code=one&code=two",
    ] {
        let start = Instant::now();
        let html = send(
            &desk,
            request(Method::POST, "/appeal", body),
            StatusCode::OK,
        )
        .await;
        assert!(start.elapsed() >= FLOOR);
        assert!(html.contains("This code didn’t work"));
        if let Some(first) = &previous {
            assert_eq!(first, &html);
        }
        previous = Some(html);
    }
    desk.store
        .read(|tx| {
            assert_eq!(tx.outbox_tail()?, 0);
            for table in [
                "moderation.ban_codes",
                "moderation.appeals",
                "auth.audit_rows",
            ] {
                assert_eq!(tx.schema_version(table)?, None);
            }
            Ok(())
        })
        .unwrap();
    for _ in 5..10 {
        let mut forged = request(Method::POST, "/appeal", "code=wrong");
        forged
            .headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("198.51.100.1"));
        send(&desk, forged, StatusCode::OK).await;
    }
    send(
        &desk,
        request(Method::POST, "/appeal", "code=wrong"),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
}

#[tokio::test]
async fn the_code_reaches_one_ban_one_inbox_entry_and_only_the_public_answer() {
    let (desk, _dir) = desk();
    let (owner, reviewer) = (AccountId::generate(), AccountId::generate());
    let network = desk.network;
    let player = PlayerRef::generate();
    let now = Timestamp::now();
    let mut issue = Issue {
        subject: player,
        expected_revision: 0,
        case_id: CaseId::generate(),
        reason: "Secret rationale".into(),
        explanation: Explanation::plain("Broken <sign>"),
        kind: SanctionKind::Ban,
        address: None,
        scope: SanctionScope::Network,
        starts_at: now,
        expires_at: now.checked_add(Duration::from_secs(3600)),
    };
    issue
        .explanation
        .translations
        .insert("de".into(), "Schild kaputt".into());
    let confirm = |account| Confirmation {
        requester: account,
        reviewer: account,
        permanent: false,
    };
    let id = desk
        .store
        .write(|tx| {
            let policy = NetworkPolicy {
                staff: [owner, reviewer]
                    .map(|id| (id, RoleLimits::network(2, 86400)))
                    .into(),
                bindings: Default::default(),
            };
            configure(tx, network, &policy, 0)?;
            let first = commit(tx, network, confirm(owner), Change::Issue(&issue), now)?;
            issue.case_id = CaseId::generate();
            issue.expected_revision = first.revision;
            issue.explanation = Explanation::plain("Other sanction");
            commit(tx, network, confirm(owner), Change::Issue(&issue), now)?;
            Ok(first.id)
        })
        .unwrap();
    let note = desk.issuer.issue(player, id, now).unwrap().unwrap();
    let (_, code) = note.split_once("Code: ").unwrap();
    desk.store
        .read(|tx| {
            let tickets: Table<(NetworkId, SanctionId), serde_json::Value> =
                Table::new("moderation.ban_codes", 1);
            let lookup: Table<(NetworkId, String), SanctionId> =
                Table::new("moderation.ban_code_hashes", 1);
            let ticket = tx.get(tickets, &(network, id))?.unwrap().value;
            assert!(!ticket.to_string().contains(code));
            let entries = tx.scan(lookup)?;
            assert_eq!(entries.len(), 1);
            let ((scope, digest), record) = &entries[0];
            assert_eq!((*scope, record.value), (network, id));
            assert_eq!(digest.len(), 64);
            assert_eq!(Some(digest.as_str()), ticket["digest"].as_str());
            Ok(())
        })
        .unwrap();
    let post = |more: &str| request(Method::POST, "/appeal", &format!("code={code}{more}"));
    let mut de = post("");
    de.headers_mut()
        .insert("accept-language", HeaderValue::from_static("de-DE"));
    let html = send(&desk, de, StatusCode::OK).await;
    assert!(html.contains("Schild kaputt") && html.contains("Einspruch senden"));
    let html = send(&desk, post(""), StatusCode::OK).await;
    assert!(html.contains("Broken &lt;sign&gt;") && html.contains("Send appeal"));
    assert!(html.contains("UTC") && html.contains("name=\"round\" value=\"1\""));
    for secret in [
        owner.to_string(),
        player.to_string(),
        id.to_string(),
        "Other sanction".into(),
        "Secret rationale".into(),
    ] {
        assert!(!html.contains(&secret));
    }
    let bad = post("&round=1&statement=%3C%2Ftextarea%3E%00");
    let error = send(&desk, bad, StatusCode::OK).await;
    assert!(error.contains("wasn’t sent") && error.contains("&lt;/textarea&gt;"));
    for _ in 0..2 {
        let html = send(
            &desk,
            post("&round=1&statement=Please+review"),
            StatusCode::OK,
        )
        .await;
        assert!(html.contains("Waiting for an answer") && !html.contains("Please review"));
    }
    desk.store
        .write(|tx| {
            let filed = appeals::list(tx, network, true, 10)?;
            assert_eq!(filed.len(), 1);
            let appeal = &filed[0];
            assert_eq!(appeal.via, Via::Code);
            assert_eq!(appeal.statement, "Please review");
            assert_eq!(appeal.sanction, id);
            let rows: Table<u64, AuditRow> = Table::new("auth.audit_rows", 1);
            let audit = tx.scan(rows)?;
            assert_eq!(audit.len(), 1);
            let audit = serde_json::to_string(&audit[0].1.value).unwrap();
            assert!(!audit.contains(code) && !audit.contains("Please review"));
            assert!(audit.contains("moderation.appeal.file"));
            let case = cases::get(tx, network, appeal.case_id)?;
            let claim = cases::edit(
                tx,
                network,
                case.id,
                case.revision,
                reviewer,
                Edit::Claim,
                Timestamp::now(),
            )?;
            let decision = Decide {
                id: appeal.id,
                expected_revision: claim.revision,
                outcome: Ruling::Lift,
                response: "Welcome <back>".into(),
                reason: "Private explanation".into(),
            };
            appeals::decide(tx, network, confirm(reviewer), &decision, Timestamp::now())?;
            Ok(())
        })
        .unwrap();
    let html = send(&desk, post(""), StatusCode::OK).await;
    assert!(html.contains("Appeal accepted") && html.contains("Welcome &lt;back&gt;"));
    for private in [
        code,
        "Private explanation",
        "Broken",
        "Other sanction",
        "<form",
        "Please review",
    ] {
        assert!(!html.contains(private));
    }
}

#[test]
fn the_answer_explains_whether_the_player_can_send_more() {
    fn show(status: &Status, german: bool) -> String {
        page::render(
            german,
            Screen::Ban {
                code: "XXXX-XXXX-XXXX",
                status,
                invalid: None,
            },
        )
    }

    let mut status = Status {
        network: "play.example.org".into(),
        reason: "Broken blocks".into(),
        expires_at: None,
        active: true,
        can_file: false,
        round: 2,
        pending: false,
        answer: Some((Ruling::Uphold, "We checked the time.".into())),
    };
    let declined = show(&status, false);
    assert!(declined.contains("Appeal declined") && declined.contains("We checked the time."));
    assert!(declined.contains("No end date") && !declined.contains("<textarea"));
    assert!(show(&status, true).contains("Einspruch abgelehnt"));

    let end = Timestamp::now()
        .checked_add(Duration::from_secs(3600))
        .unwrap();
    status.expires_at = Some(end);
    status.answer = Some((Ruling::Reduce { expires_at: end }, "Wann genau?".into()));
    status.can_file = true;
    let invited = show(&status, true);
    assert!(invited.contains("Einspruch angenommen") && invited.contains("Wann genau?"));
    assert!(invited.contains("verkürzt") && invited.contains(&end.to_string()));
    assert!(invited.contains("Du kannst erneut Einspruch einlegen."));
    assert!(invited.contains("name=\"round\" value=\"2\"") && invited.contains("<textarea"));

    // After retention removes the reply, checking again must not look
    // like a pending case or an invitation.
    status.can_file = false;
    status.answer = None;
    let closed = show(&status, false);
    assert!(closed.contains("You can’t send another appeal with this code."));
    assert!(!closed.contains("<form") && !closed.contains("Waiting for an answer"));
}
