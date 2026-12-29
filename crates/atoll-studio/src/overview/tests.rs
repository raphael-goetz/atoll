use super::*;
use atoll_types::{AccountId, GroupId, NetworkId, TicketId};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn parse<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap_or_else(|error| panic!("Invalid Home fixture: {error}"))
}

fn home(data: &Facts, network: NetworkId) -> Home {
    Home::new(
        data,
        &Access::default(),
        Some(network),
        None,
        Timestamp::now(),
    )
}

/// More than a day old, so its missing backup matters.
fn old_network() -> NetworkId {
    "01ARZ3NDEKTSV4RRFFQ69G5FAV"
        .parse()
        .or_else(|_| "net_01ARZ3NDEKTSV4RRFFQ69G5FAV".parse())
        .unwrap()
}

fn server(group: GroupId, rate: u32) -> Value {
    json!({
        "group_id":group, "phase":"allocated", "intent":"run",
        "runtime":{"phase":"serving","connections":3,"metrics":{"tick_count":30,"tps_milli":rate}}
    })
}

fn network_with_lobby(group: GroupId) -> Facts {
    Facts {
        groups: Some(parse(
            json!([{"id":group,"name":"Night road","kind":"lobby","target":1}]),
        )),
        instances: Some(parse(json!([server(group, 19_997)]))),
        complete: true,
        ..Default::default()
    }
}

#[test]
fn the_answer_depends_on_confirmed_health_and_the_most_urgent_work() {
    let group = GroupId::generate();
    let network = NetworkId::generate();
    let mut facts = network_with_lobby(group);
    assert_eq!(home(&facts, network).title(), "All is well.");
    facts.instances = Some(parse(json!([server(group, 19_000)])));
    assert_eq!(home(&facts, network).title(), "Night road is a little slow");
    facts.instances = Some(parse(json!([server(group, 14_999)])));
    let page = home(&facts, network);
    assert_eq!(page.title(), "Night road is slow");
    let head = heading(&facts, &page, false);
    let html = dioxus::ssr::render_element(rsx! {
        {head}
        Needs { items: page.needs }
    });
    assert_eq!(html.matches("Night road is slow").count(), 1);
    assert!(html.contains("Players may notice a delay.") && html.contains("Check server"));
    facts.backup = Some(parse(json!({"suspended":true,"unsatisfied":[]})));
    assert_eq!(home(&facts, network).title(), "2 things need you");
    let ticket = TicketId::generate();
    facts.support = Some(parse(
        json!([{"id":ticket,"player":"unknown","waiting_since":Timestamp::now(),"unanswered":2}]),
    ));
    facts.reviews = Some(parse(
        json!([{"draft_id":"draft","name":"Rules","environment":"live"}]),
    ));
    let page = home(&facts, network);
    assert_eq!(
        page.needs
            .iter()
            .map(|need| need.button)
            .collect::<Vec<_>>(),
        ["View support", "Review backups", "Check server", "Review"]
    );
    let html = dioxus::ssr::render_element(rsx! { Needs { items: page.needs } });
    assert!(html.contains("A player is waiting") && html.contains("2 unanswered messages"));
    let backups = Route::NetworkSettings {
        network: Some(network.to_string()),
        open: None,
    };
    assert!(html.contains("/support?network=") && html.contains(&backups.to_string()));
    assert!(html.contains(&format!("case={ticket}")));
    assert!(!html.contains("unknown"));
    assert_eq!(html.matches("href=").count(), 4);
}

#[test]
fn stale_draining_and_canary_copies_do_not_open_a_lobby() {
    let group = GroupId::generate();
    let network = NetworkId::generate();
    let mut facts = network_with_lobby(group);
    let mut canary = server(group, 20_000);
    canary["canary"] = json!(true);
    let mut old = server(group, 20_000);
    old["phase"] = json!("draining");
    let mut stale = server(group, 20_000);
    stale["runtime"] = Value::Null;
    facts.instances = Some(parse(json!([old, canary, stale])));
    let page = home(&facts, network);
    assert!(page.open.is_empty());
    assert_eq!(page.title(), "Night road isn’t responding");
    facts.instances = Some(parse(
        json!([{"group_id":group,"intent":"run","phase":"assigned"}]),
    ));
    assert_eq!(
        home(&facts, network).title(),
        "Atoll is starting your servers"
    );
    facts.instances = Some(vec![]);
    facts.blocked.insert(group);
    assert_eq!(home(&facts, network).title(), "Night road can’t start");
    facts.instances = None;
    let page = home(&facts, network);
    assert_eq!(page.title(), "Home");
    assert!(page.games.is_none() && page.open.is_empty());
    assert!(dioxus::ssr::render_element(figures(&facts, &page, Some(network))).is_empty());
}

#[test]
fn a_live_game_uses_its_own_host_map_round_and_waiting_players() {
    let network = NetworkId::generate();
    let id = GroupId::generate();
    let mut instance = server(id, 20_000);
    instance["runtime"]["arena"] = json!({"matches":[{"state":"running","resets":3}]});
    instance["runtime"]["map"] = json!("revision");
    let mut game: data::Game = parse(
        json!({"key":"manor","name":"Ghost House","template":"ghost-house","published":true,"tested":true}),
    );
    game.detail = Some(parse(
        json!({"live":{"group_id":id,"state":"running","release_id":"same"},
        "release_id":"same","releasable":true}),
    ));
    let mut facts = Facts {
        groups: Some(parse(
            json!([{"id":id,"name":"play-manor","kind":"game","target":1}]),
        )),
        instances: Some(parse(json!([instance]))),
        games: Some(vec![game]),
        queues: Some(parse(
            json!({"tickets":[{"room":id,"detached":false,"connecting":false},
            {"room":id,"detached":true,"connecting":false}],"failures":{}}),
        )),
        maps: Some(parse(
            json!([{"id":"house","branches":{"main":"revision"}}]),
        )),
        ..Default::default()
    };
    let join = parse(json!({"address":"localhost","local_only":true,"hosts":[
        {"address":"manor.localhost:25566","group_id":id,"local_only":true,"selection":"group","room":true}
    ]}));
    // The deployment has no waiting room. The explicit host is the only
    // reason players can still enter this running server.
    let closed = home(&facts, network);
    assert!(closed.open.is_empty());
    assert_eq!(closed.games, Some(0));
    let page = Home::new(
        &facts,
        &Access::default(),
        Some(network),
        Some(&join),
        Timestamp::now(),
    );
    assert_eq!(page.games, Some(1));
    assert!(page.needs.is_empty());
    let place = &page.open[0];
    assert_eq!(place.name, "Ghost House");
    assert_eq!(place.picture, Some(("house".into(), "revision".into())));
    assert_eq!(place.address.as_deref(), Some("manor.localhost:25566"));
    assert_eq!(place.detail, "3 are playing, 1 waiting");
    assert_eq!(place.round.as_deref(), Some("Round 4"));
    let html = dioxus::ssr::render_element(rsx! { OpenPlaces { items: page.open } });
    assert!(html.contains("Round 4") && html.contains("3 are playing, 1 waiting"));
    assert!(html.contains("Isometric preview"));
    assert_eq!(html.matches("<canvas").count(), 1);
    // Native rendering has no bitmap. The shared canvas stays hidden until
    // the browser has a complete picture, leaving only the fallback visible.
    assert!(html.contains("home-game") && html.contains("hidden"));
    assert!(!html.contains("Only from this computer") && !html.contains("Copy address"));
    assert!(html.contains("/games/manor?network="));
    for (minimum, detail) in [
        (1, "3 are playing, 1 waiting"),
        (2, "3 are playing, 1 waiting for one more player"),
        (4, "3 are playing, 1 waiting for 3 more players"),
    ] {
        facts.rules = Some(parse(json!({"revision":1,"policy":{"capacity":100,
            "rooms":[{"group":id,"host":"manor.localhost","minimum":minimum,"capacity":8}]}})));
        let page = Home::new(
            &facts,
            &Access::default(),
            Some(network),
            Some(&join),
            Timestamp::now(),
        );
        assert_eq!(page.open[0].detail, detail);
    }
}

#[test]
fn first_steps_require_observations_and_do_not_hide_urgent_work() {
    let network = NetworkId::generate();
    let mut facts = network_with_lobby(GroupId::generate());
    facts.can_invite = true;
    facts.games = Some(vec![]);
    facts.accounts = Some(parse(
        json!([{"id":AccountId::generate(),"display_name":"Owner",
        "state":"active","assignments":[{"scope":null}]}]),
    ));
    // Event handlers must be allocated inside the rendering runtime.
    #[component]
    fn Setup(items: Vec<steps::Step>) -> Element {
        rsx! { steps::FirstSteps { items, on_close: |_| {} } }
    }
    let mut page = home(&facts, network);
    let items = steps::checklist(&facts, &page, network).unwrap();
    // One blue button on the next step. Opening a game waits for a game.
    let next = items.clone();
    let html = dioxus::ssr::render_element(rsx! { Setup { items: next } });
    assert_eq!(html.matches("ui-game-frame").count(), 1);
    let make = html.split_once("ui-game-frame").unwrap().1;
    assert!(make.contains(">Make a game<"), "{html}");
    assert!(!html.contains("View game") && html.contains("aria-label=\"Close first steps\""));
    assert_eq!(
        items.iter().map(|step| step.done).collect::<Vec<_>>(),
        [true, true, false, false, false]
    );
    let lobby = page.open.iter_mut().find(|p| p.lobby).unwrap();
    lobby.address = Some("localhost".into());
    lobby.local_only = true;
    page.lobby_visited = false;
    let items = steps::checklist(&facts, &page, network).unwrap();
    assert_eq!(items.len(), 6);
    assert!(!items[2].done);
    let html = dioxus::ssr::render_element(rsx! { Setup { items } });
    assert!(html.contains("Copy address"));
    let friends = html.split_once("Let friends join").unwrap().1;
    assert!(friends.contains("So far the address works only on this computer."));
    assert!(
        friends.contains("Show me how") && friends.contains("href=\"/settings/joining?network=")
    );
    assert!(!html.contains("Only from this computer"));
    page.open.iter_mut().find(|p| p.lobby).unwrap().local_only = false;
    assert!(steps::checklist(&facts, &page, network).unwrap()[2].done);
    // Players join through something else. No step could ever be done here.
    page.open.iter_mut().find(|p| p.lobby).unwrap().address = None;
    let items = steps::checklist(&facts, &page, network).unwrap();
    assert_eq!(items.len(), 5);
    page.lobby_visited = true;
    facts.games = Some(parse(
        json!([{"key":"race","name":"Race","published":true}]),
    ));
    page.games = Some(1);
    facts.accounts.as_mut().unwrap().push(parse(
        json!({"id":AccountId::generate(),"display_name":"Helper",
        "state":"active","assignments":[{"scope":{"network":network}}]}),
    ));
    assert!(
        steps::checklist(&facts, &page, network)
            .unwrap()
            .iter()
            .all(|step| step.done)
    );
    facts.support = Some(parse(
        json!([{"id":TicketId::generate(),"player":"guest","waiting_since":Timestamp::now(),"unanswered":1}]),
    ));
    assert!(steps::checklist(&facts, &home(&facts, network), network).is_none());
}

#[test]
fn people_without_the_history_see_five_received_changes_and_can_open_the_rest() {
    let mut snapshot = Snapshot::default();
    for cursor in 1..=7 {
        snapshot.events.insert(
            cursor,
            if cursor == 1 {
                "role.create".into()
            } else {
                "game.publish".into()
            },
        );
        snapshot.occurred.insert(cursor, Timestamp::now());
    }
    let page =
        |snapshot: &Snapshot| dioxus::ssr::render_element(latest(&Facts::default(), snapshot));
    let html = page(&snapshot);
    assert!(html.contains("<h2>Latest changes</h2>") && html.contains("Show all"));
    assert_eq!(html.matches("Someone published a game").count(), 5);
    assert!(!html.contains("role.create") && !html.contains("Cursor"));
    for cursor in 3..=7 {
        snapshot.events.insert(cursor, "auth.login".into());
    }
    let html = page(&snapshot);
    assert_eq!(html.matches("class=\"home-change\"").count(), 2);
    assert!(html.contains("Someone created a role") && !html.contains("Show all"));
    assert!(!page(&Snapshot::default()).contains("Latest changes"));
}

#[test]
fn expiring_tokens_are_filtered_by_time_scope_and_revocation() {
    use std::time::Duration;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let soon = now.checked_add(Duration::from_secs(86_400)).unwrap();
    let later = now.checked_add(Duration::from_secs(8 * 86_400)).unwrap();
    let facts = Facts {
        tokens: Some(parse(json!([
            {"label":"Recorder","expires_at":soon,"scope":{"network":network}},
            {"label":"Another network","expires_at":soon,"scope":{"network":NetworkId::generate()}},
            {"label":"Later","expires_at":later},
            {"label":"Revoked","expires_at":soon,"revoked_at":now}
        ]))),
        ..Default::default()
    };
    let page = Home::new(&facts, &Access::default(), Some(network), None, now);
    assert_eq!(page.needs.len(), 1);
    assert_eq!(page.needs[0].title, "Recorder expires within a day");
    assert_eq!(
        page.needs[0].href,
        Route::TeamSettings {
            network: Some(network.to_string())
        }
        .to_string()
    );
}

#[test]
fn a_new_passing_draft_can_be_reviewed_while_the_old_version_is_open() {
    let network = NetworkId::generate();
    let group = GroupId::generate();
    let mut game: data::Game =
        parse(json!({"key":"race","name":"Race","published":true,"tested":true}));
    game.detail = Some(parse(
        json!({"draft_id":"draft","release_id":"old","releasable":true,
        "live":{"group_id":group,"release_id":"old","state":"ready"}}),
    ));
    let mut facts = Facts {
        games: Some(vec![game]),
        ..Default::default()
    };
    let page = home(&facts, network);
    assert_eq!(page.needs[0].button, "Look at it");
    assert!(page.needs[0].href.contains("/games/race"));
    facts.games.as_mut().unwrap()[0]
        .detail
        .as_mut()
        .unwrap()
        .releasable = false;
    assert!(home(&facts, network).needs.is_empty());
}

#[test]
fn a_new_player_count_overrides_the_previous_sleeping_state() {
    let id = GroupId::generate();
    let mut game: data::Game =
        parse(json!({"key":"race","name":"Race","published":true,"tested":true}));
    game.detail = Some(parse(json!({"releasable":true,"release_id":"race",
        "live":{"group_id":id,"release_id":"race","host":"race.localhost","state":"waiting"}
    })));
    let mut facts = network_with_lobby(id);
    facts.groups.as_mut().unwrap()[0].kind = "arena".into();
    facts.games = Some(vec![game]);
    let page = home(&facts, NetworkId::generate());
    assert_eq!(page.open[0].detail, "3 are playing");
}

#[test]
fn only_a_routable_waiting_room_is_open_without_a_running_copy() {
    let network = NetworkId::generate();
    let id = GroupId::generate();
    let mut game: data::Game =
        parse(json!({"key":"race","name":"Race","published":true,"tested":true}));
    game.detail = Some(parse(json!({"releasable":true,
        "release_id":"race","candidate":{"world":"course"},
        "live":{"group_id":id,"release_id":"race","host":"race.localhost","state":"waiting"}})));
    let facts = Facts {
        groups: Some(parse(
            json!([{"id":id,"name":"race","kind":"arena","target":0}]),
        )),
        instances: Some(vec![]),
        maps: Some(parse(json!([{"id":"track","branches":{"main":"course"}}]))),
        games: Some(vec![game]),
        ..Default::default()
    };
    let mut join: live::JoinAddress = parse(json!({"address":"localhost","local_only":true,
        "hosts":[{"group_id":id,"selection":"game","address":"race.localhost","local_only":true,"room":true}]}));
    let open = |join: &live::JoinAddress| {
        Home::new(
            &facts,
            &Access::default(),
            Some(network),
            Some(join),
            Timestamp::now(),
        )
        .open
    };
    assert!(open(&join)[0].detail.contains("Starts when players join"));
    assert_eq!(
        open(&join)[0].picture,
        Some(("track".into(), "course".into()))
    );
    join.hosts[0].selection = "deny".into();
    assert!(open(&join).is_empty());
}

#[test]
fn repeated_automatic_restarts_stop_needing_attention_after_recovery() {
    let group = GroupId::generate();
    let network = NetworkId::generate();
    let mut facts = network_with_lobby(group);
    let mut copy = server(group, 20_000);
    copy["restarts"] = json!(2);
    facts.instances = Some(parse(json!([copy])));
    assert!(home(&facts, network).needs.is_empty());
    copy["phase"] = json!("starting");
    copy["runtime"] = Value::Null;
    facts.instances = Some(parse(json!([copy])));
    assert_eq!(home(&facts, network).title(), "Night road keeps restarting");
}

#[test]
fn suspended_backups_need_configuration_but_a_failed_run_can_be_retried_in_settings() {
    let network = NetworkId::generate();
    let mut facts = Facts {
        can_configure: true,
        backup: Some(parse(
            json!({"config":{"enabled":true}, "suspended":true,"unsatisfied":[]}),
        )),
        ..Default::default()
    };
    let settings = Route::NetworkSettings {
        network: Some(network.to_string()),
        open: None,
    }
    .to_string();
    assert_eq!(home(&facts, network).needs[0].href, settings);
    facts.backup = Some(parse(json!({"config":{"enabled":true},"suspended":false,
        "unsatisfied":["No successful backup"],"last_failure":{}})));
    assert_eq!(home(&facts, network).needs[0].href, settings);
}

#[test]
fn an_unusable_game_key_leads_to_the_scoped_games_list() {
    let network = NetworkId::generate();
    let game: data::Game = parse(json!({"key":"two/parts","name":"Race","published":true}));
    assert_eq!(game.route(network), Route::games(Some(network), None));
}

#[test]
fn each_unresolved_report_leads_to_its_own_case_oldest_first() {
    let network = NetworkId::generate();
    let older = atoll_types::CaseId::generate();
    let newer = atoll_types::CaseId::generate();
    let facts = Facts {
        reports: Some(parse(json!([
            {"id":newer, "opened":"2026-03-01T10:01:00Z", "claimed":false},
            {"id":older, "opened":"2026-03-01T10:00:00Z", "claimed":true}
        ]))),
        ..Default::default()
    };
    let page = home(&facts, network);
    assert_eq!(page.needs.len(), 2);
    for (item, case) in page.needs.iter().zip([older, newer]) {
        assert_eq!(
            item.href,
            Route::Support {
                network: Some(network.to_string()),
                case: Some(case.to_string())
            }
            .to_string()
        );
    }
    assert!(page.needs[0].detail.contains("A moderator"));
    assert!(page.needs[1].detail.contains("Nobody"));
}

fn quiet_activity(as_of: &str) -> atoll_types::insights::Activity {
    let start = "2026-03-01T00:00:00Z";
    let hours = (0..6)
        .map(|hour| {
            json!({
                "start":format!("2026-03-01T{hour:02}:00:00Z"),"peak":0
            })
        })
        .collect::<Vec<_>>();
    parse(json!({
        "counted_since":start, "requested_from":start, "from":start, "as_of":as_of,
        "online":0, "peak":0, "players":hours, "unique":[{"start":start,"estimated":0}],
        "groups":[], "queue":{"samples":0}, "abandoned":0, "unresolved":0,
        "first_reply":{"samples":0}, "resolution":{"samples":0}
    }))
}

#[test]
fn a_quiet_healthy_home_keeps_the_lobby_and_games_in_reach() {
    let network = NetworkId::generate();
    let lobby = GroupId::generate();
    let arena = GroupId::generate();
    let mut facts = network_with_lobby(lobby);
    let idle = |group| {
        let mut copy = server(group, 20_000);
        copy["runtime"]["connections"] = json!(0);
        copy
    };
    facts.instances = Some(parse(json!([idle(arena), idle(lobby)])));
    facts.groups.as_mut().unwrap().insert(
        0,
        parse(json!({
            "id":arena, "name":"play-manor", "kind":"game", "target":1,
        })),
    );
    let mut game: data::Game = parse(json!({
        "key":"manor", "name":"Ghost House", "template":"ghost-house", "published":true
    }));
    game.detail = Some(parse(json!({
        "live":{"group_id":arena, "state":"ready", "release_id":"same", "host":"manor.localhost"},
        "releasable":true, "release_id":"same"
    })));
    facts.games = Some(vec![game]);
    facts.activity = Some(quiet_activity("2026-03-01T04:30:00Z"));
    let page = home(&facts, network);
    let head = heading(&facts, &page, false);
    let body = readings(
        &facts,
        page,
        Some(network),
        &Access::default(),
        &Snapshot::default(),
    );
    let html = dioxus::ssr::render_element(rsx! { {head} {body} });
    for label in [
        "All is well.",
        "players online",
        "game open",
        "players today",
        "Open right now",
        "home-lobby",
        "home-game",
    ] {
        assert!(html.contains(label), "missing {label}");
    }
    assert!(!html.contains("Nobody is online.") && !html.contains("ui-page-summary"));
    assert!(html.contains(">0<"));
    assert!(html.find("Night road").unwrap() < html.find("Ghost House").unwrap());
    assert!(html.contains(&Route::group(Some(network), lobby).to_string()));
    assert!(html.contains("/games/manor?network="));
    assert_eq!(html.matches("href=").count(), 5);
    for unwanted in [
        "Needs you",
        "home-needs",
        "play-manor",
        "0 playing",
        "last 24 hours",
        "Copy address",
        "<button",
        "Only from this computer",
    ] {
        assert!(!html.contains(unwanted), "unexpected {unwanted}");
    }
}

#[test]
fn the_three_readings_link_to_their_pages_and_only_six_hours_earn_a_captioned_line() {
    let network = NetworkId::generate();
    let mut facts = network_with_lobby(GroupId::generate());
    facts.activity = Some(quiet_activity("2026-03-01T05:59:59Z"));
    facts.activity.as_mut().unwrap().players[3].peak = 2;
    let readings = |facts: &Facts| {
        dioxus::ssr::render_element(figures(facts, &home(facts, network), Some(network)))
    };
    let young = readings(&facts).replace("&#38;", "&").replace("&amp;", "&");
    for route in [
        Route::players(Some(network)),
        Route::games(Some(network), None),
        Route::insights(Some(network)),
    ] {
        assert!(
            young.contains(&format!("href=\"{route}\"")),
            "missing {route} in {young}"
        );
    }
    assert!(!young.contains("last 24 hours") && !young.contains("Trend, oldest first"));
    facts.activity = Some(quiet_activity("2026-03-01T06:00:00Z"));
    let flat = readings(&facts);
    assert!(!flat.contains("last 24 hours") && !flat.contains("Trend, oldest first"));
    facts.activity.as_mut().unwrap().players[3].peak = 2;
    let mature = readings(&facts);
    let (others, today) = mature.split_once("players today").unwrap();
    assert!(!others.contains("Trend, oldest first"));
    assert!(today.contains("Trend, oldest first") && today.contains("last 24 hours"));
}

#[test]
fn palette_names_an_answer_only_when_the_operator_can_reply() {
    let network = NetworkId::generate();
    let mut access = Access::default();
    let facts = Facts {
        directory: Some(parse(
            json!({"total":1,"players":[{"reference":"guest","name":"Guest42"}]}),
        )),
        support: Some(parse(
            json!([{"id":TicketId::generate(),"player":"guest","waiting_since":Timestamp::now(),"unanswered":1}]),
        )),
        ..Default::default()
    };
    let command = |access: &Access| {
        Home::new(&facts, access, Some(network), None, Timestamp::now())
            .needs
            .remove(0)
            .command
    };
    assert_eq!(command(&access), "Read Guest42’s message");
    access.actions.insert("support.reply".into());
    assert_eq!(command(&access), "Answer Guest42");
}

#[test]
fn the_reason_is_plain_text_and_an_unknown_player_never_exposes_a_reference() {
    let network = NetworkId::generate();
    let case = atoll_types::CaseId::generate();
    let mut facts = Facts {
        reports: Some(parse(
            json!([{"id":case,"opened":Timestamp::now(),"claimed":false}]),
        )),
        ..Default::default()
    };
    facts.report_details.insert(
        case,
        reports::Summary {
            subject: atoll_types::players::PlayerRef::generate(),
            name: Some("Guest42".into()),
            reason: "Advertising in chat <b>again</b>".into(),
        },
    );
    let items = home(&facts, network).needs;
    assert_eq!(items[0].command, "Look at the report about Guest42");
    let html = dioxus::ssr::render_element(rsx! { Needs { items } });
    assert!(html.contains("Guest42 was reported") && html.contains("Advertising in chat"));
    assert!(!html.contains("<b>again</b>") && !html.contains("<h2"));
    assert!(html.contains(&format!("case={case}")));
    facts.report_details.clear();
    assert_eq!(home(&facts, network).needs[0].command, "Look at the report");
    assert_eq!(
        home(&facts, network).needs[0].title,
        "A player was reported"
    );
}

// The number in the menu is the length of this same list.
#[test]
fn a_missing_backup_waits_for_an_open_game_or_the_second_day() {
    let network = NetworkId::generate();
    let game = GroupId::generate();
    let mut facts = Facts {
        backup: Some(parse(
            json!({"config":null,"suspended":false,"unsatisfied":["Backups are not configured"]}),
        )),
        ..Default::default()
    };
    assert!(home(&facts, network).needs.is_empty());
    let tomorrow = Timestamp::now()
        .checked_add(std::time::Duration::from_secs(86_400))
        .unwrap();
    let later = Home::new(&facts, &Access::default(), Some(network), None, tomorrow);
    assert_eq!(later.needs.len(), 1);
    facts.groups = Some(parse(
        json!([{"id":game,"name":"Race","kind":"game","target":1}]),
    ));
    facts.instances = Some(parse(json!([server(game, 20_000)])));
    let open = home(&facts, network);
    assert_eq!((open.games, open.needs.len()), (Some(1), 1));
    facts.backup.as_mut().unwrap().suspended = true;
    facts.groups = None;
    assert_eq!(home(&facts, network).needs.len(), 1);
}

#[test]
fn an_unconfigured_backup_prompts_only_an_authorized_owner_to_set_it_up() {
    let network = old_network();
    let mut facts = Facts {
        backup: Some(parse(
            json!({"config":null,"suspended":false,"unsatisfied":["Backups are not configured"]}),
        )),
        ..Default::default()
    };
    let reader = home(&facts, network);
    assert_eq!(reader.needs[0].button, "Review backups");
    let destination = Route::NetworkSettings {
        network: Some(network.to_string()),
        open: None,
    }
    .to_string();
    assert_eq!(reader.needs[0].href, destination);
    facts.can_configure = true;
    let owner = home(&facts, network);
    let warning = &owner.needs[0];
    assert_eq!(warning.title, "There is no backup of your network yet");
    assert_eq!(warning.detail, "One damaged disk and everything is gone");
    assert_eq!(warning.button, "Set up backups");
    assert_eq!(warning.command, "Set up backups");
    let dialog = Route::NetworkSettings {
        network: Some(network.to_string()),
        open: Some("backups".into()),
    }
    .to_string();
    assert!(dialog.ends_with("&open=backups"));
    assert_eq!(warning.href, dialog);
    facts.backup = Some(parse(
        json!({"config":{"enabled":false},"suspended":false,"unsatisfied":[]}),
    ));
    let disabled = home(&facts, network);
    assert_eq!(disabled.needs[0].title, "Backups are off");
    assert_eq!(disabled.needs[0].button, "Turn backups on");
    assert_eq!(disabled.needs[0].href, dialog);
}
