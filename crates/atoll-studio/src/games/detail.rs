//! The four stations describe the saved game. A new draft never moves the
//! open version backwards and a published version need not be open.
use atoll_types::{ApiError, ErrorCode, NetworkId};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, Glyph, TextField, TextKind,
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
    let (mood, mut text) = game.state(counts, allowed(session, "instance.list"));
    if let Some(version) = versions.version(game.live.as_ref().and_then(|d| d.release_id.as_ref()))
    {
        text.push_str(&format!(" · Version {}", version.number));
    }
    let summary = rsx! { StateText { mood,text } };
    let buttons = rsx! {
        if let Some(live) = &game.live {
            if let Some(host)=&live.host {
                if allowed(session,"queue.settings.get") && allowed(session,"queue.settings.set") {
                    Button { id:"game-close",label:"Close for players",disabled:actions.busy(),
                        on_press:{
                            let group=live.group_id;
                            let host=host.clone();
                            move |_| actions.start.call(Change::Close{group,host:host.clone()})
                        }
                    }
                }
            }
        }
        if tab!="rules" && template.is_some() && allowed(session,"game.scaffold") {
            Button { label:"Change rules",href:rules.clone(),shell_link:true }
        }
    };
    rsx! {
        PageHead { title:game.name.clone(),back:back(session.network),summary,actions:buttons }
        if template.is_none() {
            section { class:"games-error",role:"alert",
                p { "The {template_name(&game.template)} template is no longer installed. Ask an administrator to restore it before editing this game." }
                Link { to:Route::games(session.network,None),"Choose another game" }
            }
        }
        if tab=="overview" {
            Stations { game:game.clone(), history:versions, counts, editable:template.is_some() }
        }
        PageTabs { label:"Game",current,tabs:available }
        if tab!="overview" && actions.job.read().is_some() {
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
                        p { class:"games-note", "This address works on the host computer only." }
                    }
                }
            }
        }
    };
    match current.or_else(|| game.reports.first()) {
        Some(report) => rsx! {
            Outcome { key:"{report.id}",game_key:game.key.clone(),template:game.template.clone(),
                report:report.clone(),previous,before_update, {body} }
        },
        None => body,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Next {
    Test,
    Publish,
    Open,
    Done,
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
fn Stations(game: Game, history: History, counts: Counts, editable: bool) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let next = next(&game);
    let disabled = actions.busy();
    let variant = ButtonVariant::Game;
    let report = game.current_report();
    let earlier = game.pass_before_update();
    let publish = history
        .next
        .map_or_else(|| "Publish".into(), |n| format!("Publish version {n}"));
    let published = history.version(game.release_id.as_ref());
    let name = template_name(&game.template);
    let running = matches!(
        game.live.as_ref().map(|d| d.state.as_str()),
        Some("rolling_out" | "rolling_back")
    );
    let minimum = form::minimum(&game.values);
    let maximum = form::places(&game.values).clamp(u64::from(minimum), 16) as u32;
    let mut needed = use_signal(|| (actions.minimum)().unwrap_or(minimum).to_string());
    let selected = needed()
        .parse::<u32>()
        .ok()
        .filter(|n| (minimum..=maximum).contains(n));
    let can_test = editable && allowed(session, "game.test");
    let can_launch = game.release_id.is_some() && allowed(session, "game.launch");
    // An old pass is useful history, but game.launch checks the current
    // runtime. Review a new test first and keep opening a separate decision.
    let recheck = can_launch && !running && next == Next::Open && earlier.is_some();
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
                if next==Next::Test && actions.job.read().is_none() {
                    if can_test {
                        Button { id:"game-test",label:"Test with bots",variant,disabled,on_press:move |_| actions.start.call(Change::Test) }
                    } else if editable { p { "Ask someone with permission to run the test." } }
                } else if can_test && !recheck && actions.job.read().is_none() && !game.reports.is_empty() {
                    Button { id:"game-retest",label:"Test again",variant:ButtonVariant::Quiet,size:ControlSize::Small,
                        disabled,on_press:move |_| actions.start.call(Change::Test) }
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
                    Link { to:content(session.network, &game, None), "Open review" }
                } else if next==Next::Publish {
                    if allowed(session,"game.publish") {
                        Button { id:"game-publish",label:publish,variant,disabled,on_press:move |_| actions.start.call(Change::Publish) }
                    } else { p { "Ask a publisher to review this version." } }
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
                if can_launch && game.needs_opening() && !running {
                    if recheck {
                        if !can_test { p { "Ask someone to test this game on the updated server first." } }
                        else if actions.job.read().is_none() { p { "First, bots need to check this game on the updated server." } }
                    } else if next==Next::Open {
                        Details { label:"Room settings",
                            TextField { id:"game-open-minimum",label:"Players needed",kind:TextKind::Number,value:needed(),
                                error:selected.is_none().then(||format!("Choose {minimum} to {maximum} players.")),
                                on_edit:move |value| needed.set(value) }
                        }
                    }
                    if !recheck || (can_test && actions.job.read().is_none()) {
                        Button { id:"game-launch",label:"Open to players",
                            variant:if next==Next::Open { variant } else { ButtonVariant::Quiet },
                            disabled:disabled || (!recheck && next==Next::Open && selected.is_none()),
                            on_press:move |_| actions.start.call(if recheck { Change::TestBeforeOpening } else {
                                Change::Launch { release:None, minimum:if next==Next::Open { selected } else { None } }
                            }) }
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
        assert!(!game.releasable);

        game.live.as_mut().unwrap().host = None;
        assert_eq!(next(&game), Next::Open);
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
        assert!(game.host().is_some());
        assert!(
            game.state(Counts::default(), true)
                .1
                .starts_with("Changed, not published")
        );
    }
}
