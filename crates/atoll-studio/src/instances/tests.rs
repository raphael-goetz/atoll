//! Server-rendered checks of the group, instance, log, console and file views.
#![cfg(not(target_arch = "wasm32"))]

use atoll_client::Client;
use atoll_types::{
    GroupId, Impact, InstanceId, NetworkId, NodeId, Plan, PlanId, TemplateId, Timestamp,
    instances::{
        FileContent, FileEntry, FileKind, FileListing, LogCursor, LogLine, LogPage, LogStream,
    },
};
use atoll_ui::{ReadState, Scope};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    GroupInfo, Proposal, Replica, Review, ReviewPanel, Same,
    files::FilePanel,
    groups::GroupsPanel,
    health::{Series, readings},
    history::{History, diagnostics},
    overview::Copies,
    streams::{
        ConsoleView, Follow, Lines, Position, StreamBar, absorb, attach, data_url, export_text,
    },
    summary::GroupRow,
};
use crate::Route;

fn render(element: Element) -> String {
    dioxus::ssr::render_element(rsx! { Inspect { {element} } })
}

#[component]
fn Inspect(children: Element) -> Element {
    use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(true)));
    children
}

pub(super) fn group(id: GroupId) -> GroupInfo {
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

pub(super) fn row() -> GroupRow {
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
fn copy_names_ignore_stopped_starting_canary_and_retiring_assignments() {
    let mut row = row();
    let id = row.group.id;
    let mut retiring = replica(id, "allocated", Some(report(1)));
    retiring.retiring = true;
    let mut canary = replica(id, "ready", Some(report(0)));
    canary.canary = true;
    row.replicas.truncate(1);
    row.replicas.extend([
        replica(id, "stopped", None),
        replica(id, "starting", None),
        retiring,
        canary,
    ]);
    assert_eq!(row.name(&row.replicas[0]), "Lobbies");
    row.replicas.push(replica(id, "allocated", Some(report(2))));
    let first = row.name(&row.replicas[0]);
    let second = row.name(&row.replicas[5]);
    assert_ne!(first, second);
    row.replicas.reverse();
    assert_eq!(first, row.name(&row.replicas[5]));
    assert_eq!(second, row.name(&row.replicas[0]));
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
fn losing_network_access_clears_stale_group_diagnostics() {
    use super::groups::directory_state;
    use atoll_types::{ApiError, ErrorCode};

    for code in [ErrorCode::Forbidden, ErrorCode::Unauthorized] {
        let mut rows = crate::live::Kept::default();
        rows.update(Ok(vec![row()]));
        let at = rows.last_success;
        for error in [
            ErrorCode::Unavailable,
            ErrorCode::RateLimited,
            ErrorCode::NotFound,
        ] {
            rows.update(Err(ApiError::new(error, "Offline")));
            assert_eq!(rows.stale_since(), at);
            let html = render(
                rsx! {DirectoryFixture{network:NetworkId::generate(), rows:directory_state(&rows)}},
            );
            assert!(html.contains("Lobbies") && html.contains("Missing a report"));
        }
        rows.update(Err(ApiError::new(code, "Unavailable")));
        assert!(matches!(directory_state(&rows), ReadState::Failed { .. }));
    }
    let mut empty = crate::live::Kept::default();
    empty.update(Ok(Vec::new()));
    empty.update(Err(ApiError::new(ErrorCode::Internal, "Unavailable")));
    assert!(matches!(directory_state(&empty), ReadState::Empty));
}

fn plan() -> Plan {
    Plan {
        plan_id: PlanId::generate(),
        digest: "digest".into(),
        expires_at: Timestamp::now()
            .checked_add(std::time::Duration::from_secs(60))
            .unwrap(),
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
    use_context_provider(|| atoll_ui::page::TechnicalDetails(Signal::new(true)));
    rsx! { ReviewPanel { proposal: request.unwrap_or_else(proposal), review, connected, on_confirm: |_| {}, on_dismiss: |_| {} } }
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
    let mut position = Position::default();
    let mut window = Lines::default();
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
    assert!(position.last_success.is_some());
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
    let mut window = Lines::default();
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
    assert!(stopped.contains("This server is stopped"));
    let open = render(rsx! { ConsoleFixture { can_run: true, phase: "ready" } });
    assert!(open.contains("textarea") && !open.contains("This server is stopped"));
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
                modified: Some("2026-12-20T12:00:00Z".parse().unwrap()),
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
    let root = render(rsx! {
        FilePanel { network, group_id: group, instance_id: instance, path: "",
            listing: ReadState::Ready(FileListing { path:String::new(),..listing.clone() }), file:None, content:None }
    });
    assert!(root.contains("region/") && !root.contains("Workspace"));
    let list = html(None, None);
    assert!(!list.contains("Files in world"));
    let folder = list
        .split_once("region/")
        .unwrap()
        .1
        .split_once("</tr>")
        .unwrap()
        .0;
    assert!(!folder.contains("0 B") && !folder.contains("Unavailable"));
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
    let odd = "/groups/..%2Fx".parse::<Route>();
    assert!(matches!(odd, Ok(Route::Missing { .. })));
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

// Allocate the retry handler in a mounted scope, just as Directory does.
#[component]
fn DirectoryFixture(network: NetworkId, rows: ReadState<Vec<GroupRow>>) -> Element {
    rsx! { GroupsPanel { network, rows, on_retry: |_| {} } }
}

#[test]
fn one_server_row_excludes_old_stops_and_keeps_unknown_counts_unknown() {
    let network = NetworkId::generate();
    let html = |rows| render(rsx! { DirectoryFixture { network, rows } });
    assert!(html(ReadState::Empty).contains("Add a server"));
    assert!(
        html(ReadState::Failed {
            message: "Network gone".into()
        })
        .contains("Network gone")
    );
    let mut data = row();
    assert_eq!(data.occupancy(), "Unknown");
    let id = data.group.id;
    data.replicas[1] = replica(id, "ready", Some(report(3)));
    let mut old = replica(id, "stopped", Some(report(12)));
    old.revision = 2;
    data.replicas.push(old);
    assert_eq!(data.state().1, "Running");
    let ready = html(ReadState::Ready(vec![data.clone()]));
    assert_eq!(ready.matches("<table").count(), 1);
    assert_eq!(ready.matches("scope=\"row\"").count(), 1);
    for cue in [
        "Lobbies",
        "Lobby",
        "title=\"Running\"",
        "8 of 40",
        &Route::group(Some(network), id)
            .to_string()
            .replace('&', "&#38;"),
    ] {
        assert!(ready.contains(cue), "{cue} in {ready}");
    }
    assert!(!ready.contains("Stopped") && !ready.contains(">State<"));
    assert!(!ready.contains("Smooth") && !ready.contains("Speed"));
    let mut played = data.clone();
    played.game = Some(crate::words::ServedGame {
        key: "manor".into(),
        name: "Ghost House".into(),
        private: false,
    });
    assert_eq!(played.occupancy(), "8");
    assert_eq!(played.audience(None), "8 players");
    assert_eq!(played.audience(Some(&played.replicas[1])), "3 players");
    assert_eq!(played.tag(), Some("Game"));
    let mut names = crate::words::ServerNames::default();
    names.remember(
        id,
        crate::words::ServedGame {
            private: true,
            ..played.game.clone().unwrap()
        },
    );
    let trial = data.clone().named(&names);
    assert_eq!(trial.group.name, "Ghost House (private copy)");
    assert_eq!(trial.tag(), None);
    assert_eq!(data.audience(None), "8 of 40 players");
    let mut single = data.clone();
    single.replicas.truncate(1);
    let ordinary = html(ReadState::Ready(vec![single]));
    // One of the two copies is missing, so the state needs its words.
    assert_eq!(ordinary.matches("scope=\"col\"").count(), 3);
    assert!(ordinary.contains(">State<") && ordinary.contains("Missing a report"));
    data.replicas[0]
        .base
        .runtime
        .as_mut()
        .unwrap()
        .metrics
        .tps_milli = 14_000;
    assert_eq!(data.state().1, "Slow");
    assert!(html(ReadState::Ready(vec![data])).contains("14 of 20 ticks"));
}

#[test]
fn old_copies_fold_but_remain_addressable_and_history_is_newest_first() {
    let network = NetworkId::generate();
    let mut data = row();
    let id = data.group.id;
    data.replicas[0]
        .base
        .runtime
        .as_mut()
        .unwrap()
        .metrics
        .rss_bytes = Some(33_000_000);
    let mut old = replica(id, "stopped", None);
    old.revision = 2;
    let copy_id = old.base.id;
    data.replicas.push(old);
    let html = render(
        rsx! {Copies { network, row:data.clone(), copy:None, console:true, technical:true }},
    );
    for cue in [
        "33 MB",
        "Console",
        "1 older server, stopped",
        &copy_id.to_string(),
    ] {
        assert!(html.contains(cue), "{cue} in {html}");
    }
    let timeline = render(rsx! { History {network,row:data.clone(),copy:None} });
    assert!(
        timeline
            .contains(&Route::instance(Some(network), id, copy_id, None, None, None).to_string())
    );
    let history = render(rsx! { History {network,row:data.clone(),copy:Some(copy_id)} });
    assert!(history.contains("What happened") && !history.contains("Technical details"));
    assert!(history.find("stopped.").unwrap() < history.find("got a place").unwrap());
    let details = render(diagnostics(&data, Some(copy_id)));
    assert_eq!(details.matches("Generation 2").count(), 2);
    assert!(details.find("runtime ready").unwrap() < details.find("placement reserved").unwrap());
}

#[test]
fn missing_health_samples_leave_gaps_and_other_generations_do_not_leak() {
    let id = InstanceId::generate();
    let samples = serde_json::from_value::<Vec<super::health::HealthSample>>(json!([
        {"at":Timestamp::now(),"heartbeat":{"instances":[{"instance_id":id,"generation":1,"cpu_millis":600,"rss_bytes":999}]}},
        {"at":Timestamp::now(),"heartbeat":{"instances":[{"instance_id":id,"generation":2,"cpu_millis":250,"rss_bytes":1048576,"runtime":{"metrics":{"players":4,"tick_count":5,"tps_milli":19800}}}]}}
    ])).unwrap();
    let series = Series::new(&samples, id, 2);
    assert_eq!(series.cpu, [None, Some(0.25)]);
    assert_eq!(series.memory, [None, Some(1.)]);
    let html = render(readings(&series));
    for label in ["Processor", "Memory", "19.8 ticks per second", "Players"] {
        assert!(html.contains(label));
    }
}

#[test]
fn review_shows_signed_scale_and_disables_partial_or_disconnected_changes() {
    let html =
        |review: Review, connected: bool| render(rsx! { ReviewFixture { review, connected } });
    assert!(html(Review::Planning, true).contains("Nothing changes until you confirm"));
    let mut p = plan();
    p.impact.changes = scales()["plan"].clone();
    let shown = html(Review::Ready(Same(p.clone())), true);
    for cue in [
        "Lobbies",
        "Live",
        "Start 1 copy",
        "60 seats instead of 40",
        "Technical details",
        "Unknown monthly cost",
    ] {
        assert!(shown.contains(cue), "{cue} in {shown}");
    }
    let (visible, technical) = shown.split_once("Technical details").unwrap();
    assert!(!visible.contains(&proposal().scope.network));
    assert!(technical.contains(&proposal().scope.network));
    assert!(html(Review::Ready(Same(p.clone())), false).contains("Reconnect before confirming"));
    p.impact.changes["blocked"] = json!(["Insufficient memory"]);
    let blocked = html(Review::Ready(Same(p)), true);
    assert!(blocked.contains("No changes will apply") && blocked.contains("disabled"));
    assert!(!blocked.contains("Start 1 copy"));
    assert!(blocked.contains("Insufficient memory"));
}

#[test]
fn forecast_keeps_placement_requirements_and_reports_unknown_cost() {
    let mut projection = scales();
    projection["plan"]["incremental_monthly_cents"] = Value::Null;
    let forecast = serde_json::from_value::<super::scaling::Scaling>(projection).unwrap();
    assert!(render(forecast.render()).contains("Scheduled minimum active"));
    assert!(forecast.cost().contains("Unknown"));
    let policy = serde_json::from_value::<super::scaling::PlacementPolicy>(
        json!({"architecture":"aarch64","min_disk_bytes":1,"required_labels":["fast"]}),
    )
    .unwrap();
    let html = render(policy.render());
    for cue in ["aarch64", "1 byte", "fast"] {
        assert!(html.contains(cue));
    }
}

#[test]
fn restart_is_offered_only_when_a_copy_is_serving_outside_an_update() {
    let mut row = row();
    assert!(super::groups::restartable(&row));
    row.group.rollout = Some(
        serde_json::from_value(json!({
            "strategy":"surge","from":3,"to":4,"status":"running"
        }))
        .unwrap(),
    );
    assert!(!super::groups::restartable(&row));
    row.group.rollout = None;
    for copy in &mut row.replicas {
        copy.base.phase = crate::control::Phase::Assigned;
    }
    assert!(!super::groups::restartable(&row));
}

#[test]
fn success_links_follow_the_confirmed_network_and_receipt() {
    let network = NetworkId::generate();
    let group = GroupId::generate();
    let mut request = proposal();
    request.operation = "group.create";
    request.input = json!({"network_id":network});
    assert_eq!(
        super::outcome(&request, &json!({"id":group})).unwrap().1,
        Route::group(Some(network), group)
    );
    assert!(super::outcome(&request, &Value::Null).is_none());
    request.operation = "queue.settings.set";
    assert_eq!(
        super::outcome(&request, &Value::Null).unwrap().1,
        Route::queues(Some(network))
    );
}
