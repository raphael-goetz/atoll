//! Server-rendered checks of the group, instance, log, console and file views.
#![cfg(not(target_arch = "wasm32"))]

use atoll_client::Client;
use atoll_types::{
    GroupId, Impact, InstanceId, NetworkId, NodeId, Plan, PlanId, TemplateId, Timestamp,
    instances::{
        FileContent, FileEntry, FileKind, FileListing, LogCursor, LogLine, LogPage, LogStream,
    },
};
use atoll_ui::{LogWindow, ReadState, Scope};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    GroupInfo, Proposal, Replica, Review, ReviewPanel, Same,
    detail::{InstancePanel, Series, View},
    files::FilePanel,
    groups::{Detail, GroupPanel, GroupRow, GroupsPanel},
    streams::{ConsoleView, Follow, Position, StreamBar, absorb, attach, data_url, export_text},
};
use crate::Route;

fn render(element: Element) -> String {
    dioxus::ssr::render_element(element)
}

fn group(id: GroupId) -> GroupInfo {
    serde_json::from_value(json!({
        "id": id, "name": "Lobbies", "environment": "prod", "kind": "lobby",
        "template_id": TemplateId::generate(), "revision": 3, "capacity": {"players": 20},
        "policy": {"fixed": {"replicas": 2}}, "manual": null,
    }))
    .unwrap()
}

fn replica(group: GroupId, phase: &str, runtime: Option<Value>) -> Replica {
    let node = NodeId::generate();
    serde_json::from_value(json!({
        "id": InstanceId::generate(), "group_id": group, "node_id": node, "generation": 2,
        "restarts": 1, "port": 25566, "intent": "run", "template_id": TemplateId::generate(),
        "revision": 3, "phase": phase, "runtime": runtime,
        "runtime_at": runtime.as_ref().map(|_| "2026-12-20T12:00:00Z"),
        "transitions": [
            {"generation": 2, "node_id": node, "phase": "assigned", "at": "2026-12-20T11:59:00Z", "reason": "placement_reserved"},
            {"generation": 2, "node_id": node, "phase": phase, "at": "2026-12-20T11:59:30Z", "reason": "runtime_ready"},
        ],
    }))
    .unwrap()
}

fn report(connections: u32) -> Value {
    json!({"phase": "ready", "connections": connections, "metrics": {"tps_milli": 20000, "tick_count": 40}})
}

fn row() -> GroupRow {
    let id = GroupId::generate();
    GroupRow::new(
        group(id),
        vec![
            replica(id, "ready", Some(report(5))),
            replica(id, "ready", None),
        ],
        Timestamp::now(),
    )
}

#[test]
fn only_a_current_ready_report_counts_as_healthy() {
    let row = row();
    assert_eq!(row.replicas[0].status(), atoll_ui::Status::Healthy);
    assert_ne!(row.replicas[1].status(), atoll_ui::Status::Healthy);
    assert_eq!(row.desired, 2);
    // Idle seats count only replicas with a current ready report.
    assert_eq!(row.idle_seats(), Some(15));
    assert_ne!(row.status(), atoll_ui::Status::Healthy);
    let id = GroupId::generate();
    let healthy = GroupRow::new(
        group(id),
        vec![
            replica(id, "ready", Some(report(5))),
            replica(id, "allocated", Some(report(20))),
        ],
        Timestamp::now(),
    );
    assert_eq!(healthy.idle_seats(), Some(15));
    assert_eq!(healthy.status(), atoll_ui::Status::Healthy);
}

#[test]
fn group_list_renders_loading_empty_failure_and_rows() {
    let network = NetworkId::generate();
    let html = |rows| render(rsx! { GroupsPanel { network, rows, can_create: true } });
    assert!(html(ReadState::Loading).contains("aria-busy=\"true\""));
    let empty = html(ReadState::Empty);
    assert!(empty.contains("No server groups yet") && empty.contains("Create group"));
    assert!(
        html(ReadState::Failed {
            message: "Network gone".into()
        })
        .contains("Network gone")
    );
    let data = row();
    let href = Route::group(Some(network), data.group.id).to_string();
    let ready = html(ReadState::Ready(vec![data]));
    for cue in [
        "Lobbies",
        "Revision 3",
        "2 / 2",
        "Running servers",
        "Idle seats",
        href.as_str(),
    ] {
        assert!(ready.contains(cue), "{cue} in {ready}");
    }
}

#[component]
fn GroupFixture(network: NetworkId, detail: ReadState<Detail>, allowed: bool) -> Element {
    rsx! {
        GroupPanel { network, detail, can_scale: allowed, can_drain: allowed,
            can_stop: allowed, on_scale: |_| {}, on_action: |_| {} }
    }
}

#[test]
fn losing_network_access_clears_stale_group_diagnostics() {
    use super::groups::refresh_failed;
    use atoll_types::{ApiError, ErrorCode};

    let rows = ReadState::Ready(vec![row()]);
    let outage = ApiError::new(ErrorCode::Unavailable, "Offline");
    let stale = refresh_failed(rows, "now", &outage);
    assert!(matches!(stale, ReadState::Stale { .. }));
    for code in [ErrorCode::Forbidden, ErrorCode::NotFound] {
        let denied = ApiError::new(code, "Unavailable");
        assert!(matches!(
            refresh_failed(stale.clone(), "now", &denied),
            ReadState::Failed { .. }
        ));
    }
}

#[test]
fn server_groups_show_the_hosts_release_warning_in_the_list_and_detail() {
    let network = NetworkId::generate();
    let mut row = row();
    let reason = "Placement blocked: this network has 768 MiB of memory left.";
    row.group.content = Some(
        serde_json::from_value(json!({
            "follow": "dev", "blocked": {"message": reason, "retrying": true}
        }))
        .unwrap(),
    );
    let list = render(rsx! {
        GroupsPanel { network, rows: ReadState::Ready(vec![row.clone()]), can_create: false }
    });
    let detail = Detail {
        row,
        template: None,
        scaling: None,
    };
    let panel = render(rsx! {
        GroupFixture { network, detail: ReadState::Ready(detail), allowed: false }
    });
    for html in [list, panel] {
        assert!(html.contains(reason));
        assert!(html.contains("Lobbies cannot load the release yet. The host will retry."));
    }
}

#[test]
fn group_detail_shows_template_capacity_cost_and_row_actions() {
    let network = NetworkId::generate();
    let detail = Detail {
        row: row(),
        template: Some("lobby-template".into()),
        scaling: Some(serde_json::from_value(scales()).unwrap()),
    };
    let html =
        render(rsx! { GroupFixture { network, detail: ReadState::Ready(detail), allowed: true } });
    for cue in [
        "lobby-template · revision 3",
        "Fixed · 2 replicas",
        "Idle capacity",
        "€0.00/month",
        "Warm pool",
        "5 occupied · 1 reserved · 2 queued",
        "Capacity by state",
        "Scale",
        "Actions for ",
        "1 Ready",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    let stale = render(rsx! {
        GroupFixture { network, detail: ReadState::Failed { message: "Unknown group".into() }, allowed: false }
    });
    assert!(stale.contains("Unknown group") && !stale.contains(">Scale<"));
}

fn plan() -> Plan {
    Plan {
        plan_id: PlanId::generate(),
        digest: "digest".into(),
        expires_at: Timestamp::now(),
        impact: Impact {
            resources: vec![InstanceId::generate().to_string()],
            warnings: vec!["Node budget exhausted, one start is blocked".into()],
            cost: Some("Unknown monthly cost (missing host price)".into()),
            ..Impact::default()
        },
    }
}

fn proposal() -> Proposal {
    Proposal {
        title: "Scale Lobbies to 3".into(),
        operation: "group.scale",
        input: json!({}),
        scope: Scope {
            network: "net_01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
            environment: "prod".into(),
            target: "Lobbies".into(),
        },
        destructive: false,
    }
}

#[component]
fn ReviewFixture(review: Review, connected: bool, request: Option<Proposal>) -> Element {
    rsx! { ReviewPanel { proposal: request.unwrap_or_else(proposal), review, connected, on_confirm: |_| {}, on_dismiss: |_| {} } }
}

#[test]
fn review_shows_scope_plan_and_blocked_steps_before_confirming() {
    let html =
        |review: Review, connected: bool| render(rsx! { ReviewFixture { review, connected } });
    let planning = html(Review::Planning, true);
    assert!(planning.contains("Nothing changes until you confirm"));
    let ready = html(Review::Ready(Same(plan())), true);
    for cue in [
        "ui-key-value-compact",
        "<dd>net_01ARZ3NDEKTSV4RRFFQ69G5FAV</dd>",
        "prod",
        "Lobbies",
        "Blocked or deferred",
        "one start is blocked",
        "Unknown monthly cost",
        "Affected instances",
    ] {
        assert!(ready.contains(cue), "{cue}");
    }
    assert!(html(Review::Ready(Same(plan())), false).contains("Reconnect before confirming"));
    let failed = html(
        Review::Failed {
            plan: None,
            message: "Too many requests".into(),
        },
        true,
    );
    assert!(failed.contains("Change not applied") && failed.contains("Too many requests"));
}

#[component]
fn InstanceFixture(network: NetworkId, group_id: GroupId, state: ReadState<View>) -> Element {
    let allowed = matches!(state, ReadState::Ready(_));
    rsx! {
        InstancePanel { network, group_id, state, can_drain: allowed, can_stop: allowed,
            on_drain: |_| {}, on_stop: |_| {} }
    }
}

#[test]
fn instance_page_lists_reasons_newest_first_and_health_samples() {
    let network = NetworkId::generate();
    let id = GroupId::generate();
    let replica = replica(id, "ready", Some(report(3)));
    let series = Series {
        cpu: vec![Some(0.25), None, Some(0.5)],
        memory: vec![Some(128.0), Some(130.0), Some(131.0)],
        tps: vec![Some(20.0), Some(19.5), Some(20.0)],
        players: vec![Some(2.0), Some(3.0), Some(3.0)],
    };
    let view = View {
        group: "Lobbies".into(),
        environment: "prod".into(),
        replica,
        series,
    };
    let html =
        render(rsx! { InstanceFixture { network, group_id: id, state: ReadState::Ready(view) } });
    for cue in [
        "runtime ready",
        "placement reserved",
        "Generation 2 on node",
        "0.50",
        "cores",
        "131",
        "Tick rate",
        "Drain",
        "Stop",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    let timeline = html.split_once("Transitions with reasons").unwrap().1;
    assert!(timeline.find("runtime ready").unwrap() < timeline.find("placement reserved").unwrap());
    let missing = render(rsx! {
        InstanceFixture { network, group_id: id, state: ReadState::Failed { message: "Not found".into() } }
    });
    assert!(missing.contains("Instance unavailable") && missing.contains("Open group"));
}

fn page(lines: &[(&str, LogStream)], gap: bool) -> LogPage {
    LogPage {
        generation: 2,
        lines: lines
            .iter()
            .enumerate()
            .map(|(i, (text, stream))| LogLine {
                stream: *stream,
                offset: i as u64 * 10,
                level: atoll_types::instances::LogLevel::parse_line(text),
                text: (*text).into(),
            })
            .collect(),
        next: LogCursor {
            stdout: 40,
            stderr: 7,
        },
        gap,
        more: false,
        redacted: true,
    }
}

#[component]
fn BarFixture(position: Position) -> Element {
    rsx! { StreamBar { id: "logs", position, on_toggle: |_| {} } }
}

#[test]
fn following_advances_the_cursor_and_keeps_gaps_visible() {
    let scope = Scope {
        network: "Island".into(),
        environment: "prod".into(),
        target: "Lobbies · 4F2A9C".into(),
    };
    let mut position = Position::default();
    let mut window = LogWindow::new(scope);
    absorb(
        &mut position,
        &mut window,
        &page(&[("INFO ready", LogStream::Stdout)], false),
    );
    assert_eq!(
        position.cursor,
        Some(LogCursor {
            stdout: 40,
            stderr: 7
        })
    );
    assert_eq!(position.received, 1);
    absorb(
        &mut position,
        &mut window,
        &page(
            &[
                ("WARN slow", LogStream::Stdout),
                ("boom", LogStream::Stderr),
            ],
            true,
        ),
    );
    // One gap record and two lines.
    assert_eq!(position.received, 4);
    assert!(position.gap && position.redacted);
    let paused = Position {
        follow: Follow::Paused,
        ..position.clone()
    };
    let html = render(rsx! { BarFixture { position: paused } });
    for cue in [
        "aria-live=\"polite\"",
        "Paused. Your position is kept after 4 lines",
        "Earlier output expired",
        "Resume stream",
        "masked",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    let following = render(rsx! {
        BarFixture { position: Position { follow: Follow::Following, ..Position::default() } }
    });
    assert!(following.contains("Following new output") && following.contains("Pause stream"));
}

#[test]
fn downloads_are_bounded_and_encoded() {
    let url = data_url("a b/ü\n");
    assert_eq!(url, "data:text/plain;charset=utf-8,a%20b%2F%C3%BC%0A");
    let mut window = LogWindow::new(Scope {
        network: String::new(),
        environment: String::new(),
        target: String::new(),
    });
    let mut position = Position::default();
    absorb(
        &mut position,
        &mut window,
        &page(
            &[
                ("INFO one", LogStream::Stdout),
                ("INFO two", LogStream::Stdout),
            ],
            false,
        ),
    );
    let records: Vec<_> = (1..=2)
        .map(|id| {
            std::rc::Rc::new(atoll_ui::LogRecord {
                id,
                unix_seconds: 0,
                time: String::new(),
                timestamp: String::new(),
                body: atoll_ui::LogBody::Line {
                    level: atoll_ui::LogLevel::Info,
                    source: atoll_ui::Transcript::redacted([atoll_ui::Fragment::Visible("stdout")]),
                    message: atoll_ui::Transcript::redacted([atoll_ui::Fragment::Visible(
                        &"x".repeat(300 * 1024),
                    )]),
                },
            })
        })
        .collect();
    // Two 300 KiB lines exceed the 512 KiB bound, so only the newest is kept.
    let (text, count) = export_text(&records);
    assert_eq!(count, 1);
    assert!(text.len() < 512 * 1024);
}

#[test]
fn console_output_attaches_to_the_newest_command() {
    let mut session = atoll_ui::ConsoleSession {
        id: 1,
        scope: Scope {
            network: String::new(),
            environment: String::new(),
            target: String::new(),
        },
        group: "Lobbies".into(),
        draft: String::new(),
        history: vec![],
    };
    attach(
        &mut session,
        &page(&[("ignored", LogStream::Stdout)], false),
    );
    session.history.push(atoll_ui::CommandEntry {
        id: 1,
        timestamp: String::new(),
        command: atoll_ui::Transcript::redacted([atoll_ui::Fragment::Visible("list")]),
        output: vec![],
        state: atoll_ui::CommandState::Completed,
    });
    attach(
        &mut session,
        &page(
            &[
                ("There are 0 players", LogStream::Stdout),
                ("err", LogStream::Stderr),
            ],
            false,
        ),
    );
    assert_eq!(session.history[0].output.len(), 1);
    assert_eq!(session.history[0].output[0].as_str(), "There are 0 players");
}

#[component]
fn ConsoleFixture(can_run: bool, phase: String) -> Element {
    let client = use_signal(|| Client::new("http://127.0.0.1:9").unwrap());
    let group = GroupId::generate();
    let runtime = (phase == "ready").then(|| report(0));
    rsx! {
        ConsoleView { client, network: NetworkId::generate(), group_id: group,
            replica: replica(group, &phase, runtime), group: "Lobbies",
            scope: Scope { network: "Island".into(), environment: "prod".into(), target: "Lobbies · 4F2A9C".into() },
            can_run, connected: true }
    }
}

#[test]
fn console_requires_permission_and_a_running_instance() {
    let locked = render(rsx! { ConsoleFixture { can_run: false, phase: "ready" } });
    assert!(locked.contains("Running commands requires console access"));
    let stopped = render(rsx! { ConsoleFixture { can_run: true, phase: "stopped" } });
    assert!(stopped.contains("Instance not running"));
    let open = render(rsx! { ConsoleFixture { can_run: true, phase: "ready" } });
    assert!(open.contains("textarea") && !open.contains("Instance not running"));
}

#[test]
fn file_browser_lists_entries_and_never_shows_binary_content() {
    let network = NetworkId::generate();
    let group = GroupId::generate();
    let instance = InstanceId::generate();
    let listing = FileListing {
        path: "world".into(),
        entries: vec![
            FileEntry {
                name: "region".into(),
                kind: FileKind::Directory,
                size: 0,
                modified: None,
            },
            FileEntry {
                name: "level.dat".into(),
                kind: FileKind::File,
                size: 2048,
                modified: Some("2026-12-20T12:00:00Z".parse().unwrap()),
            },
            FileEntry {
                name: "escape".into(),
                kind: FileKind::Link,
                size: 0,
                modified: None,
            },
        ],
        truncated: true,
    };
    let html = |file: Option<String>, content: Option<ReadState<FileContent>>| {
        let listing = listing.clone();
        render(rsx! {
            FilePanel { network, group_id: group, instance_id: instance, path: "world", listing: ReadState::Ready(listing), file, content }
        })
    };
    let list = html(None, None);
    let dir = Route::instance(
        Some(network),
        group,
        instance,
        Some("files"),
        Some("world/region".into()),
        None,
    )
    .to_string()
    .replace('&', "&#38;");
    for cue in [
        "Workspace",
        "region/",
        "level.dat",
        "2.0 KiB",
        "Link, not followed",
        "Listing shortened",
        "aria-current=\"page\"",
        dir.as_str(),
    ] {
        assert!(list.contains(cue), "{cue} in {list}");
    }
    let binary = html(
        Some("world/level.dat".into()),
        Some(ReadState::Ready(FileContent {
            path: "world/level.dat".into(),
            size: 2048,
            binary: true,
            ..FileContent::default()
        })),
    );
    assert!(binary.contains("Binary file") && binary.contains("not shown"));
    let text = html(
        Some("world/server.toml".into()),
        Some(ReadState::Ready(FileContent {
            path: "world/server.toml".into(),
            size: 400 * 1024,
            truncated: true,
            redacted: true,
            text: Some("password = [redacted]".into()),
            ..FileContent::default()
        })),
    );
    for cue in ["Preview shortened", "Values masked", "redacted]"] {
        assert!(text.contains(cue), "{cue}");
    }
}

#[test]
fn instance_routes_round_trip_with_views_and_paths() {
    let network = NetworkId::generate();
    let group = GroupId::generate();
    let instance = InstanceId::generate();
    for route in [
        Route::groups(Some(network)),
        Route::group(Some(network), group),
        Route::instance(Some(network), group, instance, Some("logs"), None, None),
        Route::instance(
            Some(network),
            group,
            instance,
            Some("files"),
            Some("world/region".into()),
            Some("world/region/r.0.0.mca".into()),
        ),
    ] {
        let parsed = route.to_string().parse::<Route>().unwrap();
        assert_eq!(parsed, route);
        assert_eq!(parsed.network(), Ok(Some(network)));
    }
    assert!("/groups/..%2Fx".parse::<Route>().is_err());
}

fn scales() -> Value {
    json!({
        "forecast": {
            "unit":"players", "occupied":5, "reserved":1, "queued":2, "warm_ready":0,
            "warm_target":1, "starting":1, "reasons":["Scheduled minimum active"]
        },
        "plan": {
            "target":3, "before":{"replicas":2, "capacity":{"players":40,"matches":0}},
            "after":{"replicas":3,"capacity":{"players":60,"matches":0}},
            "actions":[{"action":"start","id":InstanceId::generate(),"generation":7}],
            "blocked":[],"incremental_monthly_cents":0
        }
    })
}

#[test]
fn feasible_scaling_review_shows_the_frozen_diff() {
    let mut reviewed = plan();
    let data = scales();
    reviewed.impact.changes = data["plan"].clone();
    reviewed.impact.changes["forecast"] = data["forecast"].clone();
    assert!(!super::scaling::blocked(&reviewed.impact));
    let html =
        render(rsx! { ReviewFixture{ review:Review::Ready(Same(reviewed)), connected:true } });
    for cue in [
        "2 → 3 replicas",
        "40 → 60",
        "generation 7",
        "Scheduled minimum active",
        "Current → proposed",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    assert!(!html.contains("Capacity · matches"));
}

#[test]
fn blocked_five_replica_request_never_presents_one_feasible_start_as_applicable() {
    let mut reviewed = plan();
    reviewed.impact.changes = json!({
        "target":5, "before":{"replicas":0,"capacity":{"players":0}},
        "after":{"replicas":1,"capacity":{"players":20}},
        "actions":[{"action":"start","id":InstanceId::generate(),"generation":7}],
        "blocked":["Network CPU budget exceeded during startup"],
        "placement":["Host selected to consolidate with 2 cached pins"]
    });
    let mut proposal = proposal();
    proposal.title = "Scale Lobbies to 5".into();
    proposal.input = json!({"replicas":5});
    assert!(super::scaling::blocked(&reviewed.impact));
    let html = render(rsx! {
        ReviewFixture {request:proposal, review:Review::Ready(Same(reviewed)),connected:true}
    });
    for cue in [
        "Scale Lobbies to 5",
        "Requested replicas</dt><dd>5",
        "Current replicas</dt><dd>0",
        "Changes to apply</dt><dd>0",
        "No changes will apply",
        "disabled",
        "Partial simulation only",
        "Simulated replicas</dt><dd>1",
        "Simulated capacity · players</dt><dd>20",
        "First simulated start",
        "generation 7",
    ] {
        assert!(html.contains(cue), "{cue}");
    }
    for cue in [
        "Current → proposed",
        "0 → 1 replica",
        "0 → 20",
        "First proposed start",
        "Affected instances",
    ] {
        assert!(!html.contains(cue), "{cue}");
    }
}

#[test]
fn fixed_group_and_review_use_a_singular_replica_count() {
    let network = NetworkId::generate();
    let mut group = row();
    group.group.policy = crate::control::Policy::Fixed { replicas: 1 };
    group.desired = 1;
    let detail = Detail {
        row: group,
        template: None,
        scaling: None,
    };
    let html =
        render(rsx! { GroupFixture { network, detail: ReadState::Ready(detail), allowed: true } });
    assert!(html.contains("Fixed · 1 replica</dd>"));

    let mut reviewed = plan();
    reviewed.impact.changes = scales()["plan"].clone();
    reviewed.impact.changes["after"]["replicas"] = json!(1);
    reviewed.impact.changes["target"] = json!(1);
    let html =
        render(rsx! { ReviewFixture{ review:Review::Ready(Same(reviewed)), connected:true } });
    assert!(html.contains("2 → 1 replica</dd>"));
}

#[test]
fn only_ready_buffers_need_an_expiring_scale_request() {
    let now = Timestamp::now();
    let network = NetworkId::generate();
    let mut info = group(GroupId::generate());
    let request = super::groups::scale_input(network, &info, 0, 1, now);
    assert_eq!(
        request,
        json!({"network_id":network,"group_id":info.id,"replicas":0})
    );
    info.policy = crate::control::Policy::ReadyBuffer { ready: 1, max: 8 };
    info.target = Some(6);
    let request = super::groups::scale_input(network, &info, 4, 1, now);
    assert_eq!(
        request["expires_at"],
        json!(now.checked_add(std::time::Duration::from_secs(3600)))
    );
    let row = GroupRow::new(info, Vec::new(), now);
    assert_eq!(row.desired, 6);
}

#[test]
fn placement_constraints_are_separate_from_the_optional_forecast() {
    let network = NetworkId::generate();
    let mut group = row();
    group.group.placement = Some(
        serde_json::from_value(json!({
            "architecture":"aarch64", "required_labels":["private","ssd"],
            "min_disk_bytes":1_048_576,"min_network_mbps":1_000,"distinct_domain":"rack"
        }))
        .unwrap(),
    );
    let mut detail = Detail {
        row: group,
        template: None,
        scaling: None,
    };
    let html = |detail| {
        render(rsx! { GroupFixture {network,detail:ReadState::Ready(detail),allowed:false} })
    };
    let restricted = html(detail.clone());
    for label in [
        "Placement requirements",
        "Current report required",
        "aarch64",
        "private, ssd",
        "1,048,576 bytes",
        "1,000 Mbps",
        "Distinct rack per replica",
    ] {
        assert!(restricted.contains(label), "{label}");
    }
    assert!(!restricted.contains("First proposed start") && !restricted.contains(">Scale<"));

    let mut data = scales();
    let host = NodeId::generate();
    data["plan"]["placement"] = json!([
        format!("{host} selected to consolidate with 2 cached pins"),
        "Alternative ranked lower due to higher pressure"
    ]);
    detail.scaling = Some(serde_json::from_value(data).unwrap());
    let projected = html(detail);
    for label in [
        "First proposed start",
        &host.to_string(),
        "1 other node",
        "higher pressure",
    ] {
        assert!(projected.contains(label), "{label}");
    }
    assert!(!projected.contains(">Scale<"));
}

#[test]
fn blocked_placement_review_keeps_the_frozen_decision_and_lists_each_limit_once() {
    let mut reviewed = plan();
    reviewed.impact.changes = scales()["plan"].clone();
    let host = NodeId::generate();
    reviewed.impact.changes["placement"] = json!([
        format!("{host} selected to spread with 0 cached pins"),
        "Alternative limited by architecture",
        "Alternative ranked lower due to looser resource fit"
    ]);
    let render_review =
        |plan| render(rsx! { ReviewFixture {review:Review::Ready(Same(plan)),connected:true} });
    let ready = render_review(reviewed.clone());
    assert!(ready.contains("2 other nodes") && !ready.contains("Scaling blocked"));
    assert!(!ready.contains("disabled=true"));
    let limits = vec![
        "Placement blocked: this network has no CPU left. Stop a server.".to_owned(),
        "Node limited by occupied failure domain".into(),
    ];
    reviewed.impact.changes["blocked"] = json!(limits);
    reviewed.impact.warnings.extend(limits.clone());
    let blocked = render_review(reviewed);
    assert!(blocked.contains("Stop a server. No changes will apply."));
    for label in [
        &host.to_string(),
        "2 other nodes",
        "looser resource fit",
        "1 more blocking reason",
        "Scaling blocked",
        "No changes will apply",
        "one start is blocked",
        "disabled",
    ] {
        assert!(blocked.contains(label), "{label}");
    }
    for limit in limits {
        assert_eq!(blocked.matches(&limit).count(), 1);
    }
    assert!(!blocked.contains("Placement requirements"));
}
