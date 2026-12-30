//! The four stations describe the saved game. A new draft never moves the
//! open version backwards and a published version need not be open.
use atoll_types::{ErrorCode, NetworkId};
use atoll_ui::{
    Button, ButtonVariant, ContextMenu, Glyph, MenuItem, TextField, TextKind,
    page::{
        Ago, BackLink, Details, Mood, PageHead, PageTab, PageTabs, StateText, Trouble, Waiting,
    },
};
use dioxus::prelude::*;
use serde_json::json;

use super::{
    actions::{Actions, Change, Confirmation, Feedback, TestProgress},
    allowed,
    chain::{Goal, Hands, PUBLISH, missing, use_viewing},
    form::{self, Problem, Template},
    game_route,
    model::{Counts, Game},
    picture::{Picture, use_map},
    population::use_population,
    read_message,
    rounds::Rounds,
    rules::{Edit, Marks, NeedsLook, Rules, use_marks},
    story::Outcome,
    template_name,
    update::{Dialog, Stopped, UpdateDialog, headline, steps, use_dialog},
    use_changes, use_refresh, use_templates,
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
    super::refresh::use_notices();
    let chains = use_viewing(&game_key);
    let mut actions = use_changes(game_key.clone());
    // The chain works outside this page. Read the game again after each of
    // its steps, and replace the editor once it saved the open rules.
    let seen = use_memo({
        let key = game_key.clone();
        move || chains.get(&key).map(|run| (run.step.station(), run.saves))
    });
    let mut before = use_signal(|| *seen.peek());
    use_effect(move || {
        let now = seen();
        let then = *before.peek();
        if now == then {
            return;
        }
        before.set(now);
        let saves = |state: Option<(usize, u32)>| state.map_or(0, |(_, saves)| saves);
        if saves(now) > saves(then) {
            actions.stale.set(true);
            actions.saved += 1;
        } else {
            actions.changed += 1;
        }
    });
    let refresh = use_refresh();
    let (mut templates, templates_delay) = use_templates();
    let mut people = use_population(refresh);
    let servers = use_memo(move || allowed(session, "instance.list"));
    let input = json!({"key":game_key});
    let mut verified = use_signal(|| None);
    let (mut loaded, _) = super::refresh::use_display(
        "this game",
        move || session.query("game.get", json!({"key":game_key})),
        move || {
            let input = input.clone();
            async move {
                (actions.changed)();
                let version = (actions.saved)();
                refresh();
                servers();
                let result = read::<Game>(&(session.client)(), "game.get", &input).await;
                if let Ok(game) = &result {
                    actions.name.set(game.name.clone());
                    // A failed refresh after Save cannot replace the form with
                    // old rules. A remembered overview has no editor generation.
                    verified.set(Some(version));
                }
                actions.stale.set(result.is_err());
                result
            }
        },
    );
    let status = loaded.read();
    let view = status.as_ref().and_then(|r| r.as_ref().ok());
    let templates_read = templates.read();
    rsx! {
        div { class:"games",
            super::refresh::RefreshNotice {}
            if let Some(Err(error))=&*status {
                    PageHead { title:"Game unavailable",back:back(session.network) }
                    Trouble { title:if error.code==ErrorCode::NotFound { "This game is missing" } else { "Couldn’t open this game" },
                        body:if matches!(error.code,ErrorCode::Conflict|ErrorCode::Internal|ErrorCode::InvalidInput) {
                            "The game files or template may need repair. Check the game in Content or ask an administrator to restore its files.".to_string()
                        } else {read_message(error)},code:error.code.as_str(),
                        on_retry:move |_| loaded.restart() }
                    Link { to:Route::kraken(session.network), "Check Content" }
            }
            match (view,&*templates_read) {
                (None,_) if matches!(&*status,Some(Err(_))) => rsx! {},
                (_,Some(Err(error))) => rsx! {
                    PageHead { title:"Game",back:back(session.network) }
                    Trouble { title:"Couldn’t load the game templates",body:read_message(error),on_retry:move |_| templates.restart() }
                },
                (Some(game),Some(Ok(choices))) => {
                    let counts=people.read().as_ref().and_then(|r| r.as_ref().ok()).map_or(Counts::default(),|p|p.counts(game));
                    let version = verified().filter(|_| !templates.pending() && templates_delay().is_none());
                    rsx! {
                        GamePage { game:game.clone(),template:game.template(choices).cloned(),
                            tab, counts, refresh, version, counted:matches!(&*people.read(),Some(Ok(_))) }
                    }
                },
                _ => rsx! { PageHead { title:"Game",back:back(session.network),summary:rsx! {} } Waiting { what:"the game" } },
            }
            if let Some(Err(error))=&*people.read() {
                Trouble { title:"Couldn’t count the players",body:read_message(error),on_retry:move |_| people.restart() }
            }
            Confirmation {}
        }
    }
}

fn tabs(network: Option<NetworkId>, game: &Game, editable: bool) -> Vec<PageTab> {
    let has_rules = editable || game.earlier_ghost_house();
    super::TABS
        .into_iter()
        .filter(|&label| label != "Rules" || has_rules)
        .map(|label| PageTab {
            label: label.into(),
            href: game_route(network, &game.key, &label.to_lowercase()).to_string(),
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
    version: Option<u64>,
    counted: bool,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let (history, delay) = use_history(&game, actions.changed);
    let versions = history
        .read()
        .as_ref()
        .and_then(|h| h.as_ref().ok())
        .cloned()
        .unwrap_or_default();
    let available = tabs(session.network, &game, template.is_some());
    let focus_map = tab.eq_ignore_ascii_case("map");
    let show_all = tab.eq_ignore_ascii_case("rounds");
    let tab = available
        .iter()
        .find(|t| t.label.eq_ignore_ascii_case(&tab))
        .map_or_else(|| "overview".into(), |t| t.label.to_lowercase());
    let listed = matches!(&*history.read(), Some(Ok(_)));
    let known = counted && listed;
    let fresh = version.is_some()
        && listed
        && !history.pending()
        && delay().is_none()
        && !(actions.stale)();
    let checking = tab == "versions" && !fresh;
    rsx! {
        for generation in [version.unwrap_or_default()] {
            Controls { key:"{generation}", game:game.clone(), template:template.clone(),
                tab:tab.clone(), counts, versions:versions.clone(), known, verified:version.is_some(), checking }
        }
        if tab=="versions" {
            Versions { game:game.clone(),history,ready_since:counts.ready_since, fresh }
        } else if tab=="overview" {
            Overview { game,focus_map,show_all,refresh }
        }
    }
}

/// Mount the editable state only after this visit's game and templates have
/// arrived. Polling keeps this component (and unsaved edits) mounted.
#[component]
fn Controls(
    game: Game,
    template: Option<Template>,
    tab: String,
    counts: Counts,
    versions: History,
    known: bool,
    checking: bool,
    verified: bool,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let earlier = game.earlier_ghost_house();
    let template = template.filter(|_| !earlier);
    let (minimum, maximum) = Room::limits(&game);
    let mut pressed = use_signal(|| Main::Nothing);
    // Keep the header and links mounted across verification. Only allocate
    // the form and its editable count after both host reads have succeeded.
    let mut fields = use_hook(|| CopyValue::new(None));
    if verified && fields.read().is_none() {
        fields.set(Some((
            Signal::new(Edit::from_game(&game)),
            Signal::new(
                actions
                    .minimum
                    .peek()
                    .unwrap_or(minimum)
                    .clamp(minimum, maximum)
                    .to_string(),
            ),
        )));
    }
    let (edit, needed) = fields.read().unzip();
    let room = needed.map(|needed| Room {
        minimum,
        maximum,
        needed,
    });
    use_effect(use_reactive((&game, &edit), move |(game, edit)| {
        if let Some(mut edit) = edit
            && edit.peek().base != game
            && !edit.peek().dirty()
        {
            edit.set(Edit::from_game(&game));
        }
    }));
    let available = tabs(session.network, &game, template.is_some());
    let current = game_route(session.network, &game.key, &tab).to_string();
    let rules_route = game_route(session.network, &game.key, "rules");
    let rules = rules_route.to_string();
    let chains = use_context::<super::chain::Chains>();
    let marks = use_marks(edit, template.clone());
    let dialog = use_dialog(template.clone(), edit);
    let nav = use_navigator();
    let look = use_callback({
        let rules = rules_route.clone();
        let on_rules = tab == "rules";
        move |()| {
            let Some(edit) = edit else { return };
            marks.look(&edit.peek().form);
            if !on_rules {
                nav.push(rules.clone());
            }
        }
    });
    let run = chains.get(&game.key);
    let running = run.as_ref().is_some_and(|run| run.step.active());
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
        && edit.is_some_and(|edit| !edit.read().dirty())
    {
        commands.push(Action::callback(
            format!("Test {} with bots", game.name),
            "Games",
            Glyph::Play,
            test_game,
        ));
    }
    crate::actions::use_actions(commands);
    let dirty = edit.is_some_and(|edit| edit.read().dirty());
    // The frame can disappear while the update is still saving the rules.
    // The save receipt replaces the editor with its saved generation.
    crate::kraken::use_edits(dirty, false);
    let (mood, text) = if dirty && game.host().is_some() && game.draft_id.is_none() {
        unsaved(&game, counts)
    } else {
        game.state(counts, allowed(session, "instance.list"), Some(&versions))
    };
    let progress = running || (!earlier && show_stations(&game, &tab));
    let arrived = !dirty && game.draft_id.is_none() && !game.needs_opening();
    // One dot in a line is enough.
    let note = (!progress && !text.contains(" · "))
        .then(|| version_note(&game, &versions))
        .flatten();
    let summary = headline(run.as_ref(), arrived, &game, Some(chains)).unwrap_or_else(|| {
        rsx! {
            if known {
                StateText { mood,text }
                if let Some(note) = note { span { class:"games-version-note"," · {note}" } }
            }
        }
    });
    let next = main_button(&game, versions.in_review, dirty);
    // The head says how far the update is. Its button comes back afterwards.
    let main = if running { Main::Nothing } else { next };
    let start = use_callback(move |()| {
        let Some(room) = room else {
            pressed.set(main);
            return;
        };
        match main {
            Main::Test => actions.start.call(Change::Test),
            Main::Open => {
                if let Some(n) = room.selected() {
                    dialog.open.call((Goal::Open, (n, room.maximum)));
                }
            }
            Main::Update => dialog
                .open
                .call((Goal::Update, (room.minimum, room.maximum))),
            _ => {}
        }
    });
    use_effect(use_reactive(
        (&known, &main, &checking, &room),
        move |(known, main, checking, room)| {
            if room.is_none() || !known || checking || pressed() == Main::Nothing {
                return;
            }
            let wanted = pressed();
            pressed.set(Main::Nothing);
            if main == wanted && !actions.busy() {
                start.call(());
            }
        },
    ));
    let buttons = rsx! { GameActions { game:game.clone(), template:template.clone(),
    history:versions.clone(), dirty, room, main, marks, dialog, checking,
    outdated:dirty && edit.is_some_and(|e| e.read().outdated(&game)), on_look:look, on_main:start } };
    rsx! {
        PageHead { title:game.name.clone(),back:back(session.network),summary,actions:buttons }
        if template.is_none() && !earlier {
            section { class:"games-error",role:"alert",
                p { "The {template_name(&game.template)} template is no longer installed. Ask an administrator to restore it before editing this game." }
                atoll_ui::page::PageLink { href:Route::games(session.network,None).to_string(),"Choose another game" }
            }
        }
        if progress {
            Stations { game:game.clone(), history:versions, counts, editable:template.is_some(),room,main,
                running:run.as_ref().filter(|run| run.step.active()).map(|run| run.step.station()) }
        }
        Stopped { game:game.clone(),chains }
        UpdateDialog { chains,dialog }
        crate::kraken::LeavePrompt { pending:dirty && running,can_save:false,action:"",on_save:|()| {} }
        PageTabs { label:"Game",current,tabs:available }
        if !progress && actions.job.read().is_some() {
            TestProgress { game_key:game.key.clone() }
        }
        Feedback { fields:tab=="rules" }
        if game.has_problems() && tab=="overview" {
            Problems { game:game.clone() }
        }
        if dirty && tab!="rules" && !running {
            p { class:"games-note", "You have unsaved rules. " Link { to:game_route(session.network,&game.key,"rules"), "Return to them" } }
        }
        if tab=="rules" && earlier {
            p { class:"games-note", "This game was made with an earlier Ghost House, and you can make a new one." }
        } else if tab=="rules" && let Some(template)=template {
            if let Some(edit)=edit {
                Rules { edit, template, latest:game.clone(), marks, open:next==Main::Update, checking:dialog.checking() }
            } else {
                Waiting { what:"the saved rules" }
            }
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
                Rounds { game_key:game.key.clone(),
                    has_private:game.development.is_some() || !game.builds.is_empty(),show_all,refresh }
            } else {
                p { class:"games-note", "Ask an administrator for access to player results." }
            }
            aside { class:"games-entry",
                GameMap { game:game.clone(),focus_map }
                if let Some(live)=game.live.as_ref().filter(|room| room.host.is_some()) {
                    super::WaysIn { game:game.key.clone(),group:live.group_id }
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

/// The one blue button in the head of a game.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Main {
    /// Nothing to do, or the button is somewhere else on the page.
    Nothing,
    Test,
    Review,
    Open,
    Update,
}

/// Every state of a game has one next step. `docs/guide/make-a-game.md` tells
/// the same way in words.
fn main_button(game: &Game, in_review: bool, dirty: bool) -> Main {
    let open = game.host().is_some();
    if game.earlier_ghost_house() || switching(game) {
        Main::Nothing
    } else if dirty {
        // A closed game is saved first. Its save bar has the blue button.
        if open { Main::Update } else { Main::Nothing }
    } else if !game.problems.is_empty() || game.candidate.is_none() {
        Main::Nothing
    } else if in_review && game.draft_id.is_some() {
        Main::Review
    } else if open {
        if game.draft_id.is_some() || game.needs_opening() {
            Main::Update
        } else {
            Main::Nothing
        }
    } else if game.releasable || game.pass_before_update().is_some() {
        Main::Open
    } else {
        Main::Test
    }
}

/// An open game whose changes are only in the editor.
fn unsaved(game: &Game, counts: Counts) -> (Mood, String) {
    let mut changed = game.clone();
    // The words are the same as for a saved change.
    changed.draft_id = Some(String::new());
    changed.reports.clear();
    changed.state(counts, true, None)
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
    fn limits(game: &Game) -> (u32, u32) {
        let minimum =
            form::minimum(&game.values).max(game.source_map.as_ref().map_or(1, |s| s.minimum));
        let maximum = form::places(&game.values).clamp(u64::from(minimum), 16) as u32;
        (minimum, maximum)
    }

    fn selected(self) -> Option<u32> {
        (self.needed)()
            .parse::<u32>()
            .ok()
            .filter(|n| (self.minimum..=self.maximum).contains(n))
    }
}

#[component]
fn GameActions(
    game: Game,
    history: History,
    checking: bool,
    template: Option<Template>,
    dirty: bool,
    /// Somebody else saved the game while its rules are being edited here.
    outdated: bool,
    room: Option<Room>,
    main: Main,
    marks: Marks,
    dialog: Dialog,
    on_look: EventHandler<()>,
    on_main: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let nav = use_navigator();
    let shell = use_context::<atoll_ui::ShellNavigation>();
    let disabled = checking || actions.busy();
    let editable = template.is_some();
    let can_test = editable && allowed(session, "game.test");
    let earlier = game.earlier_ghost_house();
    let can_launch = !earlier && allowed(session, "game.launch");
    let draft = game.draft_id.is_some();
    // Whoever can take the first step may start. The dialog says where the
    // rest needs somebody else.
    let can_start = editable
        && steps(&game, dirty)
            .first()
            .is_some_and(|operation| allowed(session, operation));
    let invalid_count = room.is_some_and(|room| room.selected().is_none());
    let mut items = Vec::new();
    if can_test && main != Main::Test {
        items.push(MenuItem::new("test", "Test with bots").disabled(disabled || dirty));
    }
    if !earlier && draft && game.releasable && !history.in_review && allowed(session, PUBLISH) {
        items.push(MenuItem::new("publish", "Publish only").disabled(disabled || dirty));
    }
    if editable && allowed(session, "game.deploy") {
        items.push(MenuItem::new("try", "Try it yourself").disabled(disabled || dirty));
    }
    if can_launch && draft && game.needs_opening() && !switching(&game) {
        items.push(MenuItem::new("open", "Open the published version").disabled(disabled));
    }
    if can_launch && history.versions.len() > 1 {
        items.push(MenuItem::new("versions", "Open an earlier version"));
    }
    if game.live.is_some() {
        items.push(MenuItem::new("server", "View server"));
    }
    if game.host().is_some()
        && allowed(session, "queue.settings.get")
        && allowed(session, "queue.settings.set")
    {
        items.push(
            MenuItem::new("close", "Close for players").disabled(checking || actions.occupied()),
        );
    }
    if template.is_some() && allowed(session, "game.scaffold") {
        // A name is saved with the rules, so unsaved ones come first.
        items.push(MenuItem::new("rename", "Rename").disabled(disabled || dirty));
    }
    let mut renaming = use_signal(|| false);
    let waits = marks.count() > 0;
    let pending = dialog.pending();
    let versions = game_route(session.network, &game.key, "versions");
    rsx! {
        if actions.job.read().is_none() {
            match main {
                Main::Test if can_test => rsx! {
                    Button { id:"game-test",label:"Test with bots",variant:ButtonVariant::Game,disabled,
                        pending:actions.working(),on_press:on_main }
                },
                Main::Review => rsx! {
                    Button { label:"Open review", href:content(session.network,&game,None).to_string(),shell_link:true }
                },
                Main::Open if can_start => rsx! {
                    Button { id:"game-open",label:"Open to players",variant:ButtonVariant::Game,pending,
                        disabled:disabled || invalid_count, on_press:on_main }
                },
                Main::Update if can_start => rsx! {
                    NeedsLook { marks,on_look }
                    Button { id:"game-update-start",label:"Update for players",variant:ButtonVariant::Game,pending,
                        disabled:disabled || waits || outdated,
                        on_press:on_main }
                },
                _ => rsx! {},
            }
        }
        if renaming() && let Some(template) = template {
            super::rename::RenameDialog { game:game.clone(),template,open:renaming }
        }
        if room.is_some() && !items.is_empty() {
            ContextMenu { id:"game-more",label:"More actions",icon:atoll_ui::Glyph::More,subject:game.name.clone(),items,
                on_select:move |value:String| match value.as_str() {
                    "close" => if let Some(live) = &game.live && let Some(host) = &live.host {
                        actions.start.call(Change::Close {group:live.group_id,host:host.clone()});
                    },
                    "rename" => renaming.set(true),
                    "test" => actions.start.call(Change::Test),
                    "publish" => actions.start.call(Change::Publish),
                    "try" => actions.start.call(Change::Deploy),
                    "open" => actions.start.call(Change::Launch {release:None, minimum:None}),
                    "versions" => { nav.push(versions.clone()); }
                    "server" => if let Some(live)=&game.live {
                        shell.0.call(Route::group(session.network,live.group_id).to_string());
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
    room: Option<Room>,
    main: Main,
    /// The station that the running update has reached.
    running: Option<usize>,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let report = game.current_report();
    let earlier = game.pass_before_update();
    let published = history.version(game.release_id.as_ref());
    let name = template_name(&game.template);
    let moving = switching(&game);
    let first = steps(&game, false).first().copied();
    let stuck = first.filter(|operation| !allowed(session, operation));
    let hands = if history.approved {
        Hands::Approved
    } else if game.draft_own == Some(false) {
        Hands::Foreign
    } else {
        Hands::Own
    };
    // The head says what the update does. The bar only shows where it is.
    let done = |station: usize, usual: bool| running.map_or(usual, |now| station < now);
    let here = |station: usize| running == Some(station);
    rsx! {
        ol { class:"games-stations",aria_label:"Game progress",
            li { "data-done":"true","data-now":"{here(0)}",aria_current:here(0).then_some("step"),
                strong { "Made" }
                p { "From “{name}”" if let Some(at)=&history.made { " · " Ago { at:at.clone() } } }
            }
            li { "data-done":"{done(1,game.releasable || earlier.is_some())}","data-now":"{here(1)}",
                aria_current:here(1).then_some("step"),
                strong { "Tested by bots" }
                if running.is_some() {}
                else if actions.job.read().is_some() { TestProgress {game_key:game.key.clone()} }
                else if let Some(report)=report {
                    p { "{report.result()} · " Ago { at:report.finished_at.clone() } }
                } else if let Some(pass)=earlier {
                    p { "Passed " Ago { at:pass.finished_at.clone() } ", before the last Atoll update" }
                } else if !game.problems.is_empty() {
                    p { "Repair the game files first." }
                } else if let Some(reason)=&game.blocked_by {
                    p { "{reason}" }
                } else { p { "Waiting for a test" } }
            }
            li { "data-done":"{done(2,game.release_id.is_some() && game.draft_id.is_none())}","data-now":"{here(2)}",
                aria_current:here(2).then_some("step"),
                strong { "Published" }
                if let Some(version)=published {
                    if let Some(at)=&version.prepared {
                        p { title:"Version {version.number} prepared", Ago { at:at.clone() } }
                    } else { p { "Version {version.number}" } }
                } else if game.release_id.is_some() { p { "A version is available" } }
                else { p { "Not published yet" } }
                if history.in_review { p { "Waiting for approval" } }
            }
            li { "data-done":"{done(3,game.host().is_some())}","data-now":"{here(3)}",
                aria_current:here(3).then_some("step"),
                strong { "Open to players" }
                if moving { p { "Switching versions" } }
                else if game.host().is_some() {
                    p {
                        if let Some(at)=counts.ready_since { "Server ready " Ago { at:at.to_string() } }
                        else { "The room is open" }
                    }
                } else if !allowed(session,"instance.list") { p { "Ask for access to servers to see who can join." } }
                else { p { "Closed" } }
                if main==Main::Open && running.is_none() && let Some(mut room) = room {
                    Details { label:"Room settings",
                        TextField { id:"game-open-minimum",label:"Players needed",kind:TextKind::Number,value:(room.needed)(),
                            error:room.selected().is_none().then(||format!("Choose {} to {} players.",room.minimum,room.maximum)),
                            on_edit:move |value| room.needed.set(value) }
                    }
                }
            }
        }
        if editable && running.is_none() && matches!(main,Main::Test|Main::Open|Main::Update) {
            if let Some(operation)=stuck { p { class:"games-note", "{missing(operation,hands)}" } }
        }
    }
}

pub(super) fn content(network: Option<NetworkId>, game: &Game, issue: Option<&Problem>) -> Route {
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
                        atoll_ui::page::PageLink { href:content(session.network,&game,Some(problem)).to_string(),"Fix in Content" }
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
            if !game.earlier_ghost_house() && game.source_map.as_ref().is_some_and(|s| s.newer) && allowed(session,"game.scaffold") {
                p { class:"games-note", "There’s a newer version of this map. "
                    Link { to:game_route(session.network,&game.key,"rules"), "Choose it in Rules" }
                }
            }
            match &*pin_read {
                Some(Ok(Some(pin))) => rsx! {
                    atoll_ui::page::PageLink { class:"games-map-link",href:pin.route(session.network).to_string(),title:"Open map",
                        Picture { pin:pin.clone(),template:(!focus_map).then(||game.template.clone()) }
                    }
                },
                Some(Ok(None)) if focus_map => rsx! { p { class:"games-note","Ask for access to Maps to view this game’s map." } },
                Some(Ok(None)) if game.entry("map").is_some() => rsx! { span { class:"games-picture", aria_hidden:"true" } },
                Some(Ok(None)) => rsx! { Picture { template:game.template.clone() } },
                Some(Err(error)) => rsx! {
                    Trouble { title:"Couldn’t load the map",body:read_message(error),on_retry:move |_| pin.restart() }
                    atoll_ui::page::PageLink { href:Route::maps(session.network).to_string(), "Look in Maps" }
                },
                None => rsx! { span { class:"games-picture", role:"status",
                    span { class:"ui-sr-only", "Loading the map" }
                } },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::{
        Report,
        tests::{game, open},
    };

    #[test]
    fn waiting_for_rules_cannot_turn_an_earlier_house_into_a_new_game() {
        let mut game = game();
        game.template = "ghost-house".into();
        game.values = json!({"players":8, "numbers":{"hunt_minutes":6}});
        // A remembered candidate can still look ready while the page refreshes.
        assert!(tabs(None, &game, false).iter().any(|t| t.label == "Rules"));
        assert_eq!(main_button(&game, false, false), Main::Nothing);
        game.releasable = true;
        assert_eq!(main_button(&game, false, false), Main::Nothing);
        game.live = open("first", "first").live;
        assert_eq!(main_button(&game, false, true), Main::Nothing);
    }

    #[test]
    fn opening_respects_the_saved_map_and_the_ghost_setting() {
        let mut game = game();
        game.template = "ghost-house".into();
        game.values = json!({"players":8, "numbers":{"house":0}});
        assert_eq!(Room::limits(&game), (2, 8));
        game.source_map = Some(
            serde_json::from_value(json!({
                "map":"wing","branch":"main","revision":"first","minimum":4,"newer":true
            }))
            .unwrap(),
        );
        assert_eq!(Room::limits(&game), (4, 8));
        game.values["numbers"]["house"] = json!(1);
        assert_eq!(Room::limits(&game), (4, 8));
    }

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
        assert_eq!(main_button(&game, false, false), Main::Nothing);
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
        assert_eq!(main_button(&game, false, false), Main::Open);
        assert!(show_stations(&game, "overview"));
        assert!(!show_stations(&game, "rules"));
        game.reports[0].levels[0].passed = false;
        assert!(game.pass_before_update().is_none());
        assert_eq!(main_button(&game, false, false), Main::Test);
        game.reports[0].levels[0].passed = true;
        game.draft_id = Some("edit".into());
        assert!(game.pass_before_update().is_none());
        assert_eq!(main_button(&game, false, false), Main::Test);
        game.draft_id = None;
        game.candidate.as_mut().unwrap()["seed"] = json!(2);
        assert!(game.pass_before_update().is_none());
        assert_eq!(main_button(&game, false, false), Main::Test);
    }

    /// The words and the button for each state of a game. The report of this
    /// change and `docs/guide/make-a-game.md` follow the same table.
    #[test]
    fn every_state_has_true_words_and_one_next_step() {
        let known = |id: &str, number| super::super::versions::Version {
            id: id.into(),
            number,
            changed: "rules".into(),
            prepared: None,
        };
        let history = History {
            versions: vec![known("six", 6), known("five", 5)],
            ..History::default()
        };
        let review = History {
            in_review: true,
            ..history.clone()
        };
        let report = |game: &Game, passed: bool| -> Report {
            let level = json!({"level":"playability","passed":passed,"detail":"No winner"});
            serde_json::from_value(json!({
                "id":"result","candidate":game.candidate,"suite":"template","finished_at":"now",
                "levels":vec![level; if passed { 5 } else { 1 }],"problems":[]
            }))
            .unwrap()
        };
        let state = |game: &Game, history: &History, button: Main, words: &str| {
            let counts = Counts {
                playing: Some(0),
                ..Counts::default()
            };
            assert_eq!(game.state(counts, true, Some(history)).1, words);
            assert_eq!(
                main_button(game, history.in_review, false),
                button,
                "{words}"
            );
        };
        // Never open.
        let mut new = game();
        state(&new, &history, Main::Test, "Not open yet, needs a test");
        new.reports = vec![report(&new, false)];
        state(&new, &history, Main::Test, "Not open yet: 1 test failed");
        new.reports = vec![report(&new, true)];
        new.releasable = true;
        state(&new, &history, Main::Open, "Tests passed, ready to open");
        state(
            &new,
            &review,
            Main::Review,
            "Not open yet, waiting for approval",
        );
        new.draft_id = None;
        new.release_id = Some("six".into());
        state(&new, &history, Main::Open, "Published, not open yet");
        new.candidate = None;
        state(&new, &history, Main::Nothing, "Game files need repair");
        // Open, and players have the latest version.
        let same = open("five", "five");
        state(&same, &history, Main::Nothing, "Open, nobody playing");
        // Changed, but not published.
        let mut changed = same.clone();
        changed.draft_id = Some("draft".into());
        let words = "Open · You have changes players don’t see yet";
        state(&changed, &history, Main::Update, words);
        assert_eq!(unsaved(&same, Counts::default()).1, words);
        assert_eq!(main_button(&same, false, true), Main::Update);
        state(
            &changed,
            &review,
            Main::Review,
            "Open · Your changes are waiting for approval",
        );
        changed.reports = vec![report(&changed, false)];
        state(
            &changed,
            &history,
            Main::Update,
            "Open · The bots found a problem in your changes",
        );
        changed.candidate = None;
        state(
            &changed,
            &history,
            Main::Nothing,
            "Open · Your changes need repair",
        );
        // Published, but players still have the version before.
        let mut ready = open("six", "five");
        let words = "Open · Version 6 is ready, players still have version 5";
        state(&ready, &history, Main::Update, words);
        assert_eq!(
            ready.state(Counts::default(), true, None).1,
            "Open · A newer version is ready, players still have the one before"
        );
        ready.live.as_mut().unwrap().state = "rolling_out".into();
        state(
            &ready,
            &history,
            Main::Nothing,
            "Open · A new version is starting",
        );
        ready.live.as_mut().unwrap().state = "rolling_back".into();
        state(
            &ready,
            &history,
            Main::Nothing,
            "Open · Going back to the earlier version",
        );
        ready.live.as_mut().unwrap().state = "halted".into();
        state(
            &ready,
            &history,
            Main::Update,
            "Open · The update stopped, players still have version 5",
        );
        // Closed again.
        let mut closed = same.clone();
        closed.live.as_mut().unwrap().host = None;
        closed.releasable = true;
        state(&closed, &history, Main::Open, "Closed for players");
        assert_eq!(main_button(&closed, false, true), Main::Nothing);
        closed.draft_id = Some("draft".into());
        closed.releasable = false;
        state(&closed, &history, Main::Test, "Not open yet, needs a test");
        // People come before everything else.
        let busy = Counts {
            playing: Some(3),
            waiting: Some(2),
            ready_since: None,
        };
        let text = open("six", "five").state(busy, true, Some(&history)).1;
        assert!(text.starts_with("Open, 3 are playing, 2 waiting · Version 6"));
    }
}
