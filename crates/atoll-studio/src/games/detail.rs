//! The four stations describe the saved game. A new draft never moves the
//! open version backwards and a published version need not be open.
use atoll_types::{ErrorCode, NetworkId};
use atoll_ui::{
    Button, ButtonVariant, ContextMenu, Glyph, MenuItem, TextField, TextKind,
    page::{Ago, BackLink, Details, PageHead, PageTab, PageTabs, StateText, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::json;

use super::{
    actions::{Actions, Change, Confirmation, Feedback, TestProgress},
    allowed,
    form::{self, Problem, Template},
    game_route,
    model::{Counts, Game},
    picture::{Picture, use_map},
    population::use_population,
    read_message,
    rounds::Rounds,
    rules::{Edit, Rules},
    story::Outcome,
    template_name, use_changes, use_refresh, use_templates,
    versions::{History, Versions, use_history},
};
use crate::{Route, actions::Action, instances::read, workspace::Session};

fn back(network: Option<NetworkId>) -> BackLink {
    BackLink {
        label: "Games".into(),
        href: Route::games(network, None).to_string(),
    }
}

#[component]
pub(super) fn Detail(game_key: String, tab: String) -> Element {
    let session = use_context::<Session>();
    let mut actions = use_changes(game_key.clone());
    let refresh = use_refresh();
    let mut templates = use_templates();
    let mut people = use_population(refresh);
    // Keep an open editor mounted through a transient loss of connection.
    // Never retain an old view after a refusal or a missing game.
    let mut shown = use_signal(|| None::<(u64, Game)>);
    let input = json!({"key":game_key});
    let mut loaded = use_resource(move || {
        let input = input.clone();
        async move {
            (actions.changed)();
            let version = (actions.saved)();
            refresh();
            match read::<Game>(&(session.client)(), "game.get", &input).await {
                Ok(game) => {
                    if shown
                        .peek()
                        .as_ref()
                        .is_none_or(|(saved, previous)| *saved != version || *previous != game)
                    {
                        shown.set(Some((version, game)));
                    }
                    actions.stale.set(false);
                    Ok(())
                }
                Err(error) => {
                    actions.stale.set(true);
                    if !matches!(
                        error.code,
                        ErrorCode::Unavailable | ErrorCode::RateLimited | ErrorCode::Internal
                    ) {
                        shown.set(None);
                    }
                    if error.code == ErrorCode::Unauthorized {
                        session.expired.call(());
                    }
                    Err(error)
                }
            }
        }
    });
    let view = shown.read();
    let status = loaded.read();
    let templates_read = templates.read();
    rsx! {
        div { class:"games",
            if let Some(Err(error))=&*status {
                if view.is_none() {
                    PageHead { title:"Game unavailable",back:back(session.network) }
                    Trouble { title:if error.code==ErrorCode::NotFound { "This game is missing" } else { "Couldn’t open this game" },
                        body:if matches!(error.code,ErrorCode::Conflict|ErrorCode::Internal|ErrorCode::InvalidInput) {
                            "The game files or template may need repair. Check the game in Content or ask an administrator to restore its files.".to_string()
                        } else {read_message(error)},code:error.code.as_str(),
                        on_retry:move |_| loaded.restart() }
                    Link { to:Route::kraken(session.network), "Check Content" }
                } else {
                    Trouble { title:"Couldn’t refresh the game",body:"Your changes are still here. Reload the game to continue editing.",on_retry:move |_| loaded.restart() }
                }
            }
            match (&*view,&*templates_read) {
                (None,_) if matches!(&*status,Some(Err(_))) => rsx! {},
                (_,Some(Err(error))) => rsx! {
                    PageHead { title:"Game",back:back(session.network) }
                    Trouble { title:"Couldn’t load the game templates",body:read_message(error),on_retry:move |_| templates.restart() }
                },
                (Some((version,game)),Some(Ok(templates))) => {
                    let counts=people.read().as_ref().and_then(|r| r.as_ref().ok()).map_or(Counts::default(),|p|p.counts(game));
                    rsx! {
                        GamePage { key:"{version}",game:game.clone(),template:game.template(templates).cloned(),
                            tab, counts,refresh }
                    }
                },
                _ => rsx! { PageHead { title:"Game",back:back(session.network) } Waiting { what:"the game" } },
            }
            if let Some(Err(error))=&*people.read() {
                Trouble { title:"Couldn’t count the players",body:read_message(error),on_retry:move |_| people.restart() }
            }
            Confirmation {}
        }
    }
}

fn tabs(network: Option<NetworkId>, key: &str, has_rules: bool) -> Vec<PageTab> {
    super::TABS
        .into_iter()
        .filter(|&label| label != "Rules" || has_rules)
        .map(|label| PageTab {
            label: label.into(),
            href: game_route(network, key, &label.to_lowercase()).to_string(),
            waiting: 0,
        })
        .collect()
}

#[component]
fn GamePage(
    game: Game,
    template: Option<Template>,
    tab: String,
    counts: Counts,
    refresh: Signal<u64>,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let history = use_history(&game, actions.changed);
    let minimum = form::minimum(&game.values);
    let room = Room {
        minimum,
        maximum: form::places(&game.values).clamp(u64::from(minimum), 16) as u32,
        needed: use_signal(|| (actions.minimum)().unwrap_or(minimum).to_string()),
    };
    let mut edit = use_signal(|| Edit::from_game(&game));
    use_effect(use_reactive((&game,), move |(game,)| {
        if edit.peek().base != game && !edit.peek().dirty() {
            edit.set(Edit::from_game(&game));
        }
    }));
    let versions = history
        .read()
        .as_ref()
        .and_then(|h| h.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    // Older links land on the corresponding section of Overview.
    let focus_map = tab.eq_ignore_ascii_case("map");
    let show_all = tab.eq_ignore_ascii_case("rounds");
    let available = tabs(session.network, &game.key, template.is_some());
    let tab = available
        .iter()
        .find(|t| t.label.eq_ignore_ascii_case(&tab))
        .map_or_else(|| "overview".into(), |t| t.label.to_lowercase());
    let current = game_route(session.network, &game.key, &tab).to_string();
    let rules = game_route(session.network, &game.key, "rules").to_string();
    let test_game = use_callback(move |()| actions.start.call(Change::Test));
    let mut commands = Vec::new();
    if template.is_some() && allowed(session, "game.scaffold") {
        commands.push(Action::link(
            format!("Change rules for {}", game.name),
            "Games",
            Glyph::Settings,
            &rules,
        ));
    }
    if template.is_some()
        && allowed(session, "game.test")
        && !actions.busy()
        && !edit.read().dirty()
    {
        commands.push(Action::callback(
            format!("Test {} with bots", game.name),
            "Games",
            Glyph::Play,
            test_game,
        ));
    }
    crate::actions::use_actions(commands);
    let (mood, text) = game.state(counts, allowed(session, "instance.list"));
    let progress = show_stations(&game, &tab);
    let summary = rsx! {
        StateText { mood,text }
        if !progress {
            if let Some(note) = version_note(&game,&versions) {
                span { class:"games-version-note"," · {note}" }
            }
        }
    };
    let buttons = rsx! { GameActions { game:game.clone(), editable:template.is_some(),
    history:versions.clone(), dirty:edit.read().dirty(),room } };
    rsx! {
        PageHead { title:game.name.clone(),back:back(session.network),summary,actions:buttons }
        if template.is_none() {
            section { class:"games-error",role:"alert",
                p { "The {template_name(&game.template)} template is no longer installed. Ask an administrator to restore it before editing this game." }
                Link { to:Route::games(session.network,None),"Choose another game" }
            }
        }
        if progress {
            Stations { game:game.clone(), history:versions, counts, editable:template.is_some(),room }
        }
        PageTabs { label:"Game",current,tabs:available }
        if !progress && actions.job.read().is_some() {
            TestProgress { game_key:game.key.clone() }
        }
        Feedback {}
        if !game.problems.is_empty() && tab=="overview" {
            Problems { game:game.clone() }
        }
        if edit.read().dirty() && tab!="rules" {
            p { class:"games-note", "You have unsaved rules. " Link { to:game_route(session.network,&game.key,"rules"), "Return to them" } }
        }
        match tab.as_str() {
            "rules" => rsx! {
                if let Some(template)=template { Rules { edit, template, latest:game.clone() } }
            },
            "versions" => rsx! { Versions { game:game.clone(),history,ready_since:counts.ready_since } },
            _ => rsx! { Overview { game:game.clone(),focus_map,show_all,refresh } },
        }
    }
}

#[component]
fn Overview(game: Game, focus_map: bool, show_all: bool, refresh: Signal<u64>) -> Element {
    let session = use_context::<Session>();
    let current = game.current_report();
    let before_update = game.pass_before_update().is_some();
    let previous = current.is_none() && !before_update && game.candidate.is_some();
    let body = rsx! {
        div { class:"games-overview",
            if allowed(session,"game.results.list") {
                Rounds { game_key:game.key.clone(),ghost_house:game.template=="ghost-house",
                    has_private:game.development.is_some() || !game.builds.is_empty(),show_all,refresh }
            } else {
                p { class:"games-note", "Ask an administrator for access to player results." }
            }
            aside { class:"games-entry",
                GameMap { game:game.clone(),focus_map }
                if let Some(host)=game.host() {
                    atoll_ui::page::CopyField { label:"Players join at",value:host.to_string(),compact:false }
                    if host.ends_with(".localhost") {
                        p { class:"games-note", "On the host computer only. Elsewhere, use a lobby gate if available." }
                    }
                }
            }
        }
    };
    // A report owns its story request and the open state of a failure.
    // Replace both when a later test finishes while Overview is visible.
    rsx! {
        if let Some(report) = current.or_else(|| game.reports.first()) {
            Outcome { key:"{report.id}",game_key:game.key.clone(),template:game.template.clone(),
                report:report.clone(),previous,before_update, {body} }
        } else { {body} }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Next {
    Test,
    Publish,
    Open,
    Done,
}

fn show_stations(game: &Game, tab: &str) -> bool {
    tab == "overview" && (game.host().is_none() || game.draft_id.is_some())
}

fn version_note(game: &Game, history: &History) -> Option<String> {
    let version = history.version(game.live.as_ref()?.release_id.as_ref());
    let passed = game.draft_id.is_none()
        && !game.needs_opening()
        && (game.current_report().is_some_and(|r| r.passed())
            || game.pass_before_update().is_some());
    match (version, passed) {
        (Some(v), true) => Some(format!("Version {}, tested by bots", v.number)),
        (Some(v), false) => Some(format!("Version {}", v.number)),
        (None, true) => Some("Tested by bots".into()),
        (None, false) => None,
    }
}

fn switching(game: &Game) -> bool {
    matches!(
        game.live.as_ref().map(|d| d.state.as_str()),
        Some("rolling_out" | "rolling_back")
    )
}

#[derive(Clone, Copy, PartialEq)]
struct Room {
    minimum: u32,
    maximum: u32,
    needed: Signal<String>,
}

impl Room {
    fn selected(self) -> Option<u32> {
        (self.needed)()
            .parse::<u32>()
            .ok()
            .filter(|n| (self.minimum..=self.maximum).contains(n))
    }
}

fn next(game: &Game) -> Next {
    if game.host().is_some() && game.draft_id.is_none() && !game.needs_opening() {
        Next::Done
    } else if !game.releasable && game.pass_before_update().is_none() {
        Next::Test
    } else if game.draft_id.is_some() {
        Next::Publish
    } else if game.needs_opening() {
        Next::Open
    } else {
        Next::Done
    }
}

#[component]
fn GameActions(game: Game, history: History, editable: bool, dirty: bool, room: Room) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let nav = use_navigator();
    let next = next(&game);
    let disabled = actions.busy();
    let can_test = editable && allowed(session, "game.test");
    let can_launch = allowed(session, "game.launch") && game.needs_opening() && !switching(&game);
    let recheck = game.pass_before_update().is_some();
    let selected = room.selected();
    let mut items = Vec::new();
    if game.host().is_some()
        && allowed(session, "queue.settings.get")
        && allowed(session, "queue.settings.set")
    {
        items.push(
            MenuItem::new("close", "Close for players").disabled(disabled || switching(&game)),
        );
    }
    if can_test && next != Next::Test && !(next == Next::Open && recheck && can_launch) {
        items.push(MenuItem::new("test", "Test again").disabled(disabled || dirty));
    }
    if editable && allowed(session, "game.deploy") {
        items.push(MenuItem::new("try", "Try it yourself").disabled(disabled || dirty));
    }
    if can_launch && next != Next::Open {
        items.push(MenuItem::new("open", "Open the published version").disabled(disabled));
    }
    if game.live.is_some() {
        items.push(MenuItem::new("server", "View server"));
    }
    let publish = history
        .next
        .map_or_else(|| "Publish".into(), |n| format!("Publish version {n}"));
    rsx! {
        if !dirty && actions.job.read().is_none() {
            match next {
                Next::Test if can_test && game.problems.is_empty() => rsx! {
                    Button { id:"game-test",label:"Test with bots",variant:ButtonVariant::Game,disabled,
                        on_press:move |_| actions.start.call(Change::Test) }
                },
                Next::Publish if history.in_review => rsx! {
                    Button { label:"Open review", href:content(session.network,&game,None).to_string(),shell_link:true }
                },
                Next::Publish if allowed(session,"game.publish") => rsx! {
                    Button { id:"game-publish",label:publish,variant:ButtonVariant::Game,disabled,
                        on_press:move |_| actions.start.call(Change::Publish) }
                },
                Next::Open if can_launch && (!recheck || can_test) => rsx! {
                    Button { id:"game-launch",label:"Open to players",variant:ButtonVariant::Game,
                        disabled:disabled || (!recheck && selected.is_none()),
                        on_press:move |_| actions.start.call(if recheck { Change::TestBeforeOpening } else {
                            Change::Launch { release:None, minimum:selected }
                        }) }
                },
                _ => rsx! {},
            }
        }
        if !items.is_empty() {
            ContextMenu { id:"game-more",label:"More actions",icon:atoll_ui::Glyph::More,subject:game.name.clone(),items,
                on_select:move |value:String| match value.as_str() {
                    "close" => if let Some(live) = &game.live && let Some(host) = &live.host {
                        actions.start.call(Change::Close {group:live.group_id,host:host.clone()});
                    },
                    "test" => actions.start.call(Change::Test),
                    "try" => actions.start.call(Change::Deploy),
                    "open" => actions.start.call(Change::Launch {release:None, minimum:None}),
                    "server" => if let Some(live)=&game.live {
                        nav.push(Route::group(session.network,live.group_id));
                    },
                    _ => {}
                }
            }
        }
    }
}

#[component]
fn Stations(
    game: Game,
    history: History,
    counts: Counts,
    editable: bool,
    mut room: Room,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let next = next(&game);
    let report = game.current_report();
    let earlier = game.pass_before_update();
    let published = history.version(game.release_id.as_ref());
    let name = template_name(&game.template);
    let running = switching(&game);
    let can_test = editable && allowed(session, "game.test");
    let can_launch = allowed(session, "game.launch");
    rsx! {
        ol { class:"games-stations",aria_label:"Game progress",
            li { "data-done":"true",
                strong { "Made" }
                p { "From “{name}”" if let Some(at)=&history.made { " · " Ago { at:at.clone() } } }
            }
            li { "data-done":"{game.releasable || earlier.is_some()}",
                strong { "Tested by bots" }
                if actions.job.read().is_some() { TestProgress {game_key:game.key.clone()} }
                else if let Some(report)=report {
                    p { "{report.result()} · " Ago { at:report.finished_at.clone() } }
                } else if let Some(pass)=earlier {
                    p { "Passed " Ago { at:pass.finished_at.clone() } ", before the last Atoll update" }
                } else if !game.problems.is_empty() {
                    p { "Repair the game files first." }
                } else if let Some(reason)=&game.blocked_by {
                    p { "{reason}" }
                } else { p { "Waiting for a test" } }
                if next==Next::Test && editable && !can_test && actions.job.read().is_none() {
                    p { "Ask someone with permission to run the test." }
                }
            }
            li { "data-done":"{game.release_id.is_some() && game.draft_id.is_none()}",
                strong { "Published" }
                if let Some(version)=published {
                    p { "Version {version.number}"
                        if let Some(at)=&version.prepared { " · Prepared " Ago { at:at.clone() } }
                    }
                } else if game.release_id.is_some() { p { "A version is available" } }
                else { p { "Not published yet" } }
                if history.in_review {
                    p { "Waiting for approval" }
                } else if next==Next::Publish && !allowed(session,"game.publish") {
                    p { "Ask a publisher to review this version." }
                }
            }
            li { "data-done":"{game.host().is_some()}",
                strong { "Open to players" }
                if running { p { "Switching versions" } }
                else if game.host().is_some() {
                    p {
                        if let Some(at)=counts.ready_since { "Server ready " Ago { at:at.to_string() } }
                        else { "The room is open" }
                    }
                } else if !allowed(session,"instance.list") { p { "Ask for access to servers to see who can join." } }
                else { p { "Closed" } }
                if next==Next::Open && can_launch && !running {
                    if earlier.is_some() {
                        if !can_test { p { "Ask someone to test this game on the updated server first." } }
                        else if actions.job.read().is_none() { p { "First, bots need to check this game on the updated server." } }
                    } else {
                        Details { label:"Room settings",
                            TextField { id:"game-open-minimum",label:"Players needed",kind:TextKind::Number,value:(room.needed)(),
                                error:room.selected().is_none().then(||format!("Choose {} to {} players.",room.minimum,room.maximum)),
                                on_edit:move |value| room.needed.set(value) }
                        }
                    }
                } else if next==Next::Open && !can_launch {
                    p { "Ask an administrator to open this game." }
                }
            }
        }
    }
}

fn content(network: Option<NetworkId>, game: &Game, issue: Option<&Problem>) -> Route {
    let entry = issue.and_then(|problem| {
        game.entries
            .iter()
            .find(|entry| Some(&entry.key) == problem.entry.as_ref())
    });
    Route::Kraken {
        network: network.map(|id| id.to_string()),
        environment: None,
        screen: Some(if entry.is_some() { "entry" } else { "review" }.into()),
        schema: entry.map(|e| e.schema.clone()),
        version: entry.map(|_| "1".into()),
        entry: entry.map(|e| e.id.clone()),
        draft: game.draft_id.clone(),
    }
}

fn map_problem(issue: &Problem) -> bool {
    issue.entry.as_ref().is_some_and(|s| s.ends_with("/map"))
        || [
            "map",
            "spawn",
            "marker",
            "region",
            "objective",
            "checkpoint",
        ]
        .iter()
        .any(|part| issue.path.contains(part) || issue.message.to_lowercase().contains(part))
}

#[component]
fn Problems(game: Game) -> Element {
    let session = use_context::<Session>();
    rsx! {
        section { class:"games-error",role:"alert",
            for problem in &game.problems {
                p {
                    if problem.path.contains("spawn") { "Check where players start. " }
                    else if map_problem(problem) { "Check the map markers. " }
                    "{form::title(problem.message.trim_end_matches('.'))}. "
                    if problem.entry.is_some() {
                        Link { to:content(session.network,&game,Some(problem)),"Fix in Content" }
                    } else if map_problem(problem) && allowed(session,"game.scaffold") {
                        Link { to:game_route(session.network,&game.key,"rules"),"Check the rules" }
                    }
                }
            }
            Details { label:"Error details",
                for problem in &game.problems { p { "{problem.path} · {problem.message}" } }
            }
        }
    }
}

#[component]
fn GameMap(game: Game, focus_map: bool) -> Element {
    let session = use_context::<Session>();
    let mut pin = use_map(&game);
    let pin_read = pin.read();
    let ready = pin_read.is_some();
    use_effect(use_reactive((&focus_map, &ready), move |(focus, ready)| {
        if focus && ready {
            crate::maps::focus("game-map");
        }
    }));
    rsx! {
        div { id:"game-map",tabindex:-1,
            match &*pin_read {
                Some(Ok(Some(pin))) => rsx! {
                    Link { class:"games-map-link",to:pin.route(session.network),aria_label:"Open map",title:"Open map",
                        Picture { pin:pin.clone(),template:(!focus_map).then(||game.template.clone()) }
                    }
                },
                Some(Ok(None)) if focus_map => rsx! { p { class:"games-note","Ask for access to Maps to view this game’s map." } },
                Some(Ok(None)) => rsx! { Picture { template:game.template.clone() } },
                Some(Err(error)) => rsx! {
                    Trouble { title:"Couldn’t load the map",body:read_message(error),on_retry:move |_| pin.restart() }
                    Link { to:Route::maps(session.network), "Look in Maps" }
                },
                None => rsx! { Waiting { what:"the map" } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::game;

    #[test]
    fn a_runtime_update_preserves_the_story_of_an_unchanged_open_game_only() {
        let mut game = game();
        game.draft_id = None;
        game.release_id = Some("published".into());
        game.live = Some(
            serde_json::from_value(json!({
                "group_id":atoll_types::GroupId::generate(), "environment":"prod",
                "revision":1,"state":"playing","release_id":"published","host":"hill.localhost"
            }))
            .unwrap(),
        );
        let candidate = game.candidate.as_mut().unwrap();
        candidate["runtime"] = json!("before");
        candidate["runtime_version"] = json!("one");
        let pass = json!({"level":"build","passed":true,"detail":"ok"});
        game.reports.push(
            serde_json::from_value(json!({
                "id":"result","candidate":candidate,"suite":"template","finished_at":"yesterday",
                "levels":vec![pass; 5],"problems":[]
            }))
            .unwrap(),
        );
        candidate["runtime"] = json!("after");
        candidate["runtime_version"] = json!("two");
        assert!(game.current_report().is_none());
        assert!(game.pass_before_update().is_some());
        assert_eq!(next(&game), Next::Done);
        assert!(!show_stations(&game, "overview"));
        let history = History {
            versions: vec![super::super::versions::Version {
                id: "published".into(),
                number: 1,
                changed: "map".into(),
                prepared: None,
            }],
            ..History::default()
        };
        assert_eq!(
            version_note(&game, &history).as_deref(),
            Some("Version 1, tested by bots")
        );
        assert!(!game.releasable);

        game.live.as_mut().unwrap().host = None;
        assert_eq!(next(&game), Next::Open);
        assert!(show_stations(&game, "overview"));
        assert!(!show_stations(&game, "rules"));
        game.reports[0].levels[0].passed = false;
        assert!(game.pass_before_update().is_none());
        assert_eq!(next(&game), Next::Test);
        game.reports[0].levels[0].passed = true;
        game.draft_id = Some("edit".into());
        assert!(game.pass_before_update().is_none());
        assert_eq!(next(&game), Next::Test);
        game.draft_id = None;
        game.candidate.as_mut().unwrap()["seed"] = json!(2);
        assert!(game.pass_before_update().is_none());
        assert_eq!(next(&game), Next::Test);
    }

    #[test]
    fn a_new_draft_and_the_open_release_have_independent_next_steps() {
        let mut game = game();
        assert_eq!(next(&game), Next::Test);
        game.releasable = true;
        assert_eq!(next(&game), Next::Publish);
        game.draft_id = None;
        game.release_id = Some("later".into());
        assert_eq!(next(&game), Next::Open);
        game.live=Some(serde_json::from_value(json!({"group_id":atoll_types::GroupId::generate(),
            "revision":1,"state":"ready","environment":"prod","release_id":"earlier","host":"hill.localhost"})).unwrap());
        assert_eq!(next(&game), Next::Open);
        game.live.as_mut().unwrap().release_id = game.release_id.clone();
        assert_eq!(next(&game), Next::Done);
        game.draft_id = Some("another".into());
        game.releasable = false;
        assert_eq!(next(&game), Next::Test);
        assert!(show_stations(&game, "overview"));
        assert!(!show_stations(&game, "versions"));
        assert!(game.host().is_some());
        assert!(
            game.state(Counts::default(), true)
                .1
                .starts_with("Changed, not published")
        );
    }
}
