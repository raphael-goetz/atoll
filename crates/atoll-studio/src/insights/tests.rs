use std::rc::Rc;

use atoll_api::Limits;
use atoll_auth::{Authenticator, players::Subject};
use atoll_store::{Storage, Store};
use atoll_types::{
    AccountId, InstanceId,
    insights::{Coverage, DailyPlayers, PlayerPoint, Timing},
    players::{Destination, PlayerRef, Profile},
};
use dioxus_history::{History, MemoryHistory};

use super::*;
use crate::{
    App,
    route_tests::{interact, member, open, sample_network, serve_raw, settle},
};

fn render_activity(data: &Activity, period: Period, cases: bool) -> String {
    dioxus::ssr::render_element(rsx! {
        p { "{board::summary(data)}" }
        {board::activity(data, period)}
        {board::more(data, period, cases)}
    })
}

#[test]
fn each_chart_names_its_values_and_repeats_them_in_a_sample_table() {
    let start = "2026-02-01T00:00:00Z".parse().unwrap();
    let next = "2026-02-02T00:00:00Z".parse().unwrap();
    let mut data = Activity {
        coverage: Coverage {
            counted_since: start,
            requested_from: start,
            from: start,
            as_of: next,
        },
        online: 42,
        peak: 93,
        players: vec![
            PlayerPoint { start, peak: 93 },
            PlayerPoint {
                start: next,
                peak: 47,
            },
        ],
        unique: vec![
            DailyPlayers {
                start,
                estimated: 153,
            },
            DailyPlayers {
                start: next,
                estimated: 88,
            },
        ],
        groups: vec![],
        queue: Timing {
            samples: 19,
            median_seconds: Some(0),
            p90_seconds: Some(130),
        },
        abandoned: 7,
        unresolved: 5,
        oldest_seconds: Some(7200),
        first_reply: Timing {
            samples: 6,
            median_seconds: Some(4),
            p90_seconds: Some(61),
        },
        resolution: Timing::default(),
    };
    let html = render_activity(&data, PERIODS[1], false);
    for label in [
        "When do people play? · Daily for 7 days · players",
        "When do people play? by time in UTC",
        "02 Feb UTC · Peak players 47 players · Unique players (estimate) 88 players",
        "Time (UTC)",
        "01 Feb",
        ">93</td>",
        ">153</td>",
        ">47</td>",
        ">88</td>",
        "42 players are online, down from a peak of 93.",
        "How long do they wait?",
        "19 got in. Half immediately, nine in ten within 2 minutes 10 seconds. 7 left while waiting.",
        "How quickly does support help?",
        "First reply",
        "Conversation closed",
        "Show the numbers",
        "Median",
        "90th percentile",
        ">0s</td>",
        ">130s</td>",
        "2 hours",
        "1 minute 1 second",
        "No sample",
    ] {
        assert!(html.contains(label), "missing {label}");
    }
    assert_eq!(html.matches("<table").count(), 3);
    assert_eq!(html.matches(">0s</td>").count(), 1);
    assert!(html.contains(">19</td>") && html.contains(">6</td>"));
    assert!(!html.contains("View unresolved cases"));
    data.queue.samples = 9;
    data.queue.median_seconds = Some(90);
    data.queue.p90_seconds = Some(180);
    data.players[0].start = "2026-02-01T23:00:00Z".parse().unwrap();
    let html = render_activity(&data, PERIODS[0], true);
    for label in [
        "01 Feb 23:00",
        "02 Feb 00:00",
        "Hourly for 24 hours",
        "9 got in. Half within 1 minute 30 seconds, nine in ten within 3 minutes.",
        "About 88 players since midnight UTC",
        "View unresolved cases",
    ] {
        assert!(html.contains(label), "missing {label}");
    }
    assert!(!html.contains("Unique players (estimate)"));
    assert!(!html.contains("trends-track"));
    let limited = Coverage {
        requested_from: "2025-11-05T00:00:00Z".parse().unwrap(),
        ..data.coverage
    };
    let review = OversightReport {
        coverage: limited,
        counts: Default::default(),
    };
    let html = dioxus::ssr::render_element(board::oversight(&review, PERIODS[3]));
    assert!(html.contains("Entire network · 90 days"));
    assert!(html.contains("Counting began ") && !html.contains("Only part of the last"));
    assert!(html.contains("No appeals decided") && html.contains("Show the numbers"));
    data.players.clear();
    data.unique.clear();
    data.queue = Timing::default();
    data.first_reply = Timing::default();
    let html = render_activity(&data, PERIODS[0], false);
    assert!(html.contains("No player activity in this period"));
    assert!(html.contains("7 left while waiting"));
    assert!(!html.contains("role=\"slider\"") && !html.contains("<table"));
    assert!(!html.contains("How quickly does support help?"));
    assert!(!html.contains("midnight UTC") && !html.contains("No sample"));
    data.queue = Timing {
        samples: 1,
        median_seconds: Some(0),
        p90_seconds: Some(0),
    };
    let html = render_activity(&data, PERIODS[0], false);
    assert!(!html.contains("NaN") && !html.contains("No sample"));
    assert_eq!(html.matches(">0s</td>").count(), 2);
}

#[test]
fn a_retired_group_remains_selectable_without_its_name() {
    let (active, retired) = (GroupId::generate(), GroupId::generate());
    let choices = group_choices(
        &[Group {
            id: active,
            name: "Harbor".into(),
            kind: "lobby".into(),
        }],
        &[active, retired],
        Some(retired),
    );
    assert_eq!(choices.len(), 3);
    assert_eq!(choices[0].label, "Entire network");
    assert!(choices.contains(&Choice::new(active.to_string(), "Harbor")));
    assert!(choices.iter().any(|choice| choice.id == retired.to_string()
        && choice.label.starts_with("Server ")
        && !choice.label.contains(&retired.to_string())));
}

#[tokio::test]
async fn mounted_route_keeps_case_reads_explicit_and_oversight_separate_from_activity() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    open(
        &owner,
        "/insights",
        &["Choose a network to see when people play."],
    )
    .await;
    let network = sample_network(&owner, &store).await;
    open(&owner, "/insights", &["When do people play?", "lagoon"]).await;
    let supporter = member(&owner, &store, &base, network, "supporter").await;
    let groups = control::list::<Group>(
        &owner
            .clone()
            .with_scope(atoll_types::Scope::Network(network)),
        "group.list",
        json!({"network_id":network}),
    )
    .await
    .unwrap();
    let profile = Profile {
        name: "Guest41".into(),
        skin: None,
    };
    let subject = Subject {
        network,
        player: "00000000-0000-4000-8000-000000000041".parse().unwrap(),
    };
    Authenticator::new(store.clone())
        .player_login(
            subject,
            profile,
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "hub".into(),
            },
        )
        .unwrap();
    let subject = PlayerRef::generate();
    let id = store
        .write(|tx| {
            Ok(atoll_moderation::cases::open(
                tx,
                network,
                AccountId::generate(),
                subject,
                "Private statement".into(),
                &[],
                Timestamp::now(),
            )?
            .case_id)
        })
        .unwrap()
        .to_string();

    let path = format!("/insights?network={network}");
    let other = NetworkId::generate();
    assert_eq!(
        path.parse::<Route>().unwrap().with_network(Some(other)),
        Route::insights(Some(other))
    );
    let mount = |client| {
        let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(&path));
        let mut dom = VirtualDom::new(App)
            .with_root_context(history)
            .with_root_context(client);
        dom.rebuild_in_place();
        dom
    };
    let mut staff = mount(supporter);
    let html = settle(&mut staff, "staff activity", |html| {
        html.contains("Counting began") && html.contains("When do people play?")
    })
    .await;
    assert!(html.contains("Unresolved cases now"));
    assert!(!html.contains("View unresolved cases") && !html.contains("Appeal outcomes"));
    assert!(!html.contains(&id));
    drop(staff);

    let mut dom = mount(owner);
    let html = settle(&mut dom, "the owner’s dashboard", |html| {
        html.contains("View unresolved cases")
            && html.contains("Appeal outcomes")
            && html.contains("insights-group-trigger")
    })
    .await;
    assert!(
        !html.contains(&id),
        "no case is requested on opening the page"
    );
    for p in &PERIODS[1..] {
        interact(&mut dom, &format!("insights-range-option-{}", p.id), None);
        settle(&mut dom, p.label, |html| {
            html.contains("When do people play?")
                && html.contains(&format!("Entire network · {}", p.label))
                && html.contains("Counting began")
                && html.contains("View unresolved cases")
        })
        .await;
    }
    interact(&mut dom, "insights-cases", None);
    let html = settle(&mut dom, "the scoped case link", |html| html.contains(&id)).await;
    assert!(
        html.contains(&format!("/support?network={network}"))
            && html.contains(&format!("case={id}"))
    );
    for private in ["Private statement", "Guest41", &subject.to_string()] {
        assert!(!html.contains(private));
    }
    interact(&mut dom, "insights-cases", None);
    assert!(!dioxus::ssr::render(&dom).contains(&id));
    interact(&mut dom, "insights-group-trigger", None);
    let menu = settle(&mut dom, "server choices", |html| {
        html.contains("insights-group-menu-item-1")
    })
    .await;
    assert!(menu.contains(&groups[0].name) && !menu.contains(">Refresh<"));
    interact(&mut dom, "insights-group-menu-item-1", None);
    let html = settle(&mut dom, "the empty server group", |html| {
        html.contains("No player activity in this period")
            && html.contains(&format!("Players and wait times for {}", groups[0].name))
    })
    .await;
    assert!(html.contains("View unresolved cases") && html.contains("Appeal outcomes"));
    server.abort();
}

#[tokio::test]
async fn insights_loads_all_open_cases_across_api_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, _, _) = serve_raw(
        &store,
        Limits {
            page_size: 25,
            ..Limits::default()
        },
    )
    .await;
    let network = sample_network(&owner, &store).await;
    store
        .write(|tx| {
            let staff = AccountId::generate();
            for _ in 0..101 {
                atoll_moderation::cases::open(
                    tx,
                    network,
                    staff,
                    PlayerRef::generate(),
                    "Private report".into(),
                    &[],
                    Timestamp::now(),
                )?;
            }
            Ok(())
        })
        .unwrap();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/insights?network={network}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(owner);
    dom.rebuild_in_place();
    settle(&mut dom, "the case disclosure", |html| {
        html.contains("View unresolved cases")
    })
    .await;
    interact(&mut dom, "insights-cases", None);
    let html = settle(&mut dom, "all 101 cases in the paged table", |html| {
        html.contains("1–25 of 101")
    })
    .await;
    assert!(!html.contains("Private report"));
    server.abort();
}

#[tokio::test]
async fn insights_case_reader_without_assist_gets_the_audited_timeline_only() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let (owner, server, base, _) = serve_raw(&store, Limits::default()).await;
    let network = sample_network(&owner, &store).await;
    crate::route_tests::change(&owner, "role.create", json!({
        "name":"reviewer", "capabilities":["system.read", "network.read", "moderation.read", "insights.read"]
    })).await;
    let reader = member(&owner, &store, &base, network, "reviewer").await;
    let id = store
        .write(|tx| {
            Ok(atoll_moderation::cases::open(
                tx,
                network,
                AccountId::generate(),
                PlayerRef::generate(),
                "Case statement".into(),
                &["Private evidence".into()],
                Timestamp::now(),
            )?
            .case_id)
        })
        .unwrap();
    let history: Rc<dyn History> = Rc::new(MemoryHistory::with_initial_path(format!(
        "/support?network={network}&case={id}"
    )));
    let mut dom = VirtualDom::new(App)
        .with_root_context(history)
        .with_root_context(reader);
    dom.rebuild_in_place();
    let html = settle(&mut dom, "the case timeline without assist", |html| {
        html.contains("Case statement")
    })
    .await;
    assert!(
        html.contains("Case timeline")
            && html.contains("Preserved evidence requires separate access")
    );
    assert!(
        !html.contains("Private evidence") && !html.contains("AI moderation assist unavailable")
    );
    server.abort();
}
