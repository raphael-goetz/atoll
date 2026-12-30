//! Games in one network. The gallery, three-step creation flow and each
//! game's linked tabs share no edit buffers or plans across network changes.
mod actions;
mod bots;
mod chain;
mod changes;
mod detail;
mod duration;
mod form;
mod model;
mod new;
mod picture;
// The game page names the command before the address, so its line for the
// other order waits for a caller.
#[allow(dead_code)]
mod play;
mod population;
mod publication;
mod refresh;
mod rename;
mod rounds;
mod rules;
mod story;
mod update;
mod versions;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::{ApiError, ErrorCode, GroupId, NetworkId, OperationDescriptor};
use atoll_ui::{
    Button, ButtonVariant, EmptyKind, EmptyState, Glyph,
    page::{CopyField, Mood, PageHead, StateText, ThingCard, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::json;

use crate::{Route, actions::Action, instances::read, live, workspace::Session};
use actions::{Confirmation, use_changes};
pub(super) use chain::provide as provide_updates;
use form::Template;
use model::{Counts, Game, Row};
use picture::{Picture, use_map};
use population::{Population, use_population};

/// Set by the first steps on Home. The Games page opens its dialog once.
#[derive(Clone, Copy)]
pub(crate) struct StartGame(pub Signal<bool>);

pub(crate) fn provide_start() {
    use_context_provider(|| StartGame(Signal::new(false)));
}

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    ["game.list", "game.get", "game.template.list"]
        .iter()
        .all(|name| catalog.iter().any(|op| op.name == *name))
}

pub(super) async fn prefetch(session: Session, game: Option<String>) {
    if !available(&session.catalog.peek()) {
        return;
    }
    if let Some(game) = game {
        if allowed(session, "game.results.list") {
            rounds::prefetch(session, game).await;
        }
    } else {
        session
            .query("game.list", json!({}))
            .warm(
                async move { read::<Vec<Row>>(&(session.client)(), "game.list", &json!({})).await },
            )
            .await;
    }
}

/// Seconds as the pages of a game show them, like "1 min 15 s".
pub(super) fn clock(seconds: u32) -> String {
    duration::Unit::Seconds.display(seconds.into())
}

pub(super) fn seconds(text: &str) -> Option<u32> {
    let seconds = duration::Unit::Seconds.parse(text).ok()?;
    seconds.try_into().ok()
}

fn allowed(session: Session, name: &str) -> bool {
    session.catalog.read().iter().any(|op| op.name == name)
}

// A waiting room's configured hostname identifies the policy entry. Only the
// proxy knows which address, including a non-default port, players can use.
#[component]
fn GameAddress(group: GroupId, private: bool) -> Element {
    let session = use_context::<Session>();
    let current = session.live.read();
    join_field(current.join.as_ref(), group, private)
}

fn join_field(join: Option<&live::JoinAddress>, group: GroupId, private: bool) -> Element {
    let Some(join) = join else {
        return rsx! {};
    };
    let Some(host) = join.for_group(group) else {
        return rsx! {};
    };
    let Some(address) = host.address.as_deref().filter(|a| !a.is_empty()) else {
        return rsx! {};
    };
    let hint = reach(address, host.local_only).map(str::to_owned);
    let label = if private {
        "Address of your private copy"
    } else {
        "Straight into this game"
    };
    rsx! {
        CopyField { label,value:address.to_string(),compact:!private,hint }
    }
}

/// Who can use an address. A public one may still be behind a firewall, so
/// nothing is promised about it.
fn reach(address: &str, local_only: bool) -> Option<&'static str> {
    if local_only {
        return Some("Only from this computer.");
    }
    let host = address.rsplit_once(':').map_or(address, |(host, _)| host);
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_private())
        .then_some("Only from your own network.")
}

/// The command works from every address of the network, so it comes first.
#[component]
fn WaysIn(game: String, group: GroupId) -> Element {
    rsx! {
        CopyField { label:"Players type this in the lobby",value:"/play {game}",compact:false }
        GameAddress { group,private:false }
    }
}

impl Route {
    pub(super) fn games(id: Option<NetworkId>, game: Option<String>) -> Self {
        match game {
            Some(key) => game_route(id, &key, "overview"),
            None => Self::Games {
                network: id.map(|n| n.to_string()),
                game: None,
            },
        }
    }

    /// One page of a game, such as its rules or versions.
    pub(super) fn game_tab(id: NetworkId, key: &str, tab: &str) -> Self {
        game_route(Some(id), key, tab)
    }
}

pub(super) fn game_route(id: Option<NetworkId>, key: &str, tab: &str) -> Route {
    let Ok(game_key) = key.parse() else {
        return Route::games(id, None);
    };
    Route::Game {
        network: id.map(|n| n.to_string()),
        game_key,
        tab: (tab != "overview").then(|| tab.to_string()),
    }
}

const TABS: [&str; 3] = ["Overview", "Rules", "Versions"];

#[component]
pub(super) fn GamesScreen(game: Option<String>) -> Element {
    let session = use_context::<Session>();
    let route = use_route::<Route>();
    let Some(network) = session.network else {
        return rsx! { EmptyState { title:"Choose a network", kind:EmptyKind::FirstUse,
        guidance:"Select a network to make a game for it.",
        action:rsx! { Button { label:"Choose network", on_press:session.switch_network } } } };
    };
    if !available(&session.catalog.read()) {
        return rsx! { EmptyState { title:"Games",kind:EmptyKind::MissingAccess,
        guidance:"Ask an administrator for access to games and content." } };
    }
    let tab = match route {
        Route::Game { tab, .. } => tab.unwrap_or_default(),
        _ => String::new(),
    };
    rsx! {
        if let Some(game) = game {
            detail::Detail { key:"{network}/{game}",game_key:game.clone(),tab }
        } else {
            Gallery { key:"{network}" }
        }
    }
}

async fn templates(session: Session) -> Result<Vec<Template>, ApiError> {
    let mut templates: Vec<Template> =
        read(&(session.client)(), "game.template.list", &json!({})).await?;
    templates.sort_by_key(|t| place(&t.template));
    Ok(templates)
}

fn use_templates() -> live::reads::Read<Vec<Template>> {
    let session = use_context::<Session>();
    refresh::use_display(
        "the game templates",
        move || session.query("game.template.list", json!({})),
        move || templates(session),
    )
}

/// The first template is already picked for a new game. That is Parkour, since
/// one person can play it. The example comes after everything else.
fn place(template: &str) -> u8 {
    match template {
        "parkour" => 0,
        "capture" => 1,
        "ring" => 2,
        "ghost-house" => 4,
        _ => 3,
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) struct TestClock(pub Signal<u64>);

fn use_refresh() -> Signal<u64> {
    let mut refresh = use_signal(|| 0_u64);
    use_future(move || async move {
        loop {
            live::interval().await;
            refresh += 1;
        }
    });
    #[cfg(test)]
    if let Some(clock) = try_consume_context::<TestClock>() {
        return clock.0;
    }
    refresh
}

// Each visible refresh is fifteen seconds. A memo prevents the other three
// pulses, or changes elsewhere in the page, from restarting slow reads.
fn use_minute(refresh: Signal<u64>) -> Memo<u64> {
    use_memo(move || refresh() / 4)
}

fn read_message(error: &ApiError) -> String {
    // Kraken refuses the draft of another author with these words. A missing
    // right would have hidden the button.
    if error.code == ErrorCode::Forbidden && error.message == "Kraken access denied" {
        return "These changes were saved by somebody else. They have to go on, or send them for review in Content.".into();
    }
    if error.code == ErrorCode::Conflict {
        match error.message.as_str() {
            "Drain outstanding queue tickets before changing destinations" => {
                return "No one was disconnected. Wait for the queue to clear and all rounds to finish, then try again.".into();
            }
            "Wait for the arena rollout before editing its room" => {
                return "The server is switching versions. Try again when it finishes.".into();
            }
            "No passing test matches this release on the current server build" => {
                return "This version needs a passing test on the current Atoll server. Check the game in Overview before opening it.".into();
            }
            "The newest test did not start exactly this build" => {
                return "Test this version with bots before you try it yourself.".into();
            }
            _ => {}
        }
    }
    match error.code {
        ErrorCode::Conflict | ErrorCode::InvalidInput => error.message.clone(),
        _ => crate::words::error(error.code).into(),
    }
}

fn template_name(template: &str) -> String {
    match template {
        "ghost-house" => "Ghost House".into(),
        name => form::title(&name.replace('-', " ")),
    }
}

#[component]
fn Gallery() -> Element {
    let session = use_context::<Session>();
    refresh::use_notices();
    let refresh = use_refresh();
    // The list and shared population stay live. Fetch an unchanged card's
    // heavier definition once a minute, or immediately if its row changes.
    let minute = use_minute(refresh);
    let actions = use_changes(String::new());
    let mut creating = use_signal(|| false);
    let (mut templates, templates_delay) = use_templates();
    let mut limit = use_signal(|| 9usize);
    let mut checked_names = use_signal(|| false);
    let (mut rows, rows_delay) = refresh::use_display(
        "the games list",
        move || session.query("game.list", json!({})),
        move || {
            refresh();
            async move {
                let result = read::<Vec<Row>>(&(session.client)(), "game.list", &json!({})).await;
                checked_names.set(result.is_ok());
                result
            }
        },
    );
    let mut people = use_population(refresh);
    let can_make = allowed(session, "game.scaffold");
    let start = use_callback(move |()| {
        if allowed(session, "game.scaffold") && !actions.busy() {
            creating.set(true);
        }
    });
    let mut palette = vec![];
    if can_make {
        palette.push(Action::callback(
            "New game",
            "Create from a template",
            Glyph::Plus,
            start,
        ));
    }
    crate::actions::use_actions(palette);
    let visible = rows.read();
    let choices = templates.read();
    let ready = !rows.pending()
        && !templates.pending()
        && rows_delay().is_none()
        && templates_delay().is_none()
        && matches!(&*visible, Some(Ok(_)))
        && matches!(&*choices, Some(Ok(list)) if !list.is_empty());
    // Once opened, a background poll must never replace a half-filled wizard.
    let mut opened = use_signal(|| false);
    let StartGame(mut asked) = use_context();
    use_effect(use_reactive((&ready,), move |(ready,)| {
        if ready && (asked() || creating()) {
            if !checked_names() {
                rows.restart();
                return;
            }
            if asked() {
                asked.set(false);
                start.call(());
            }
            opened.set(true);
        }
    }));
    let button = can_make.then(|| {
        rsx! {
            Button { id:"game-new", label:"New game", variant:ButtonVariant::Game,
                icon:Glyph::Plus, on_press:start }
        }
    });
    rsx! {
        div { class:"games",
            PageHead { title:"Games",actions:button }
            refresh::RefreshNotice {}
            if let Some(Err(error)) = &*choices {
                Trouble { title:"Couldn’t load game templates",body:read_message(error),on_retry:move |_| templates.restart() }
            } else if matches!(&*choices,Some(Ok(list)) if list.is_empty()) {
                p { "No game templates are installed. Ask an administrator to restore them." }
            }
            if let Some(Err(error)) = &*people.read() {
                Trouble { title:"Player counts are unavailable",body:read_message(error),on_retry:move |_| people.restart() }
            }
            match &*visible {
                None => rsx! { Waiting { what:"games" } },
                Some(Err(error)) => rsx! { Trouble { title:"Couldn’t load games",body:read_message(error),on_retry:move |_| rows.restart() } },
                Some(Ok(list)) => rsx! {
                    if list.is_empty() {
                        p { class:"games-note",
                            if can_make { "Choose New game to make your first game from a template." }
                            else { "Games will appear here when someone makes one." }
                        }
                    } else {
                        div { class:"games-gallery",
                            for (i,row) in list.iter().take(limit()).enumerate() {
                                {
                                    let siblings = list[..i].iter().filter(|r| r.template == row.template).count();
                                    let duplicates = list[..i].iter().filter(|r| r.name == row.name).count();
                                    let title = if duplicates==0 { row.name.clone() } else { format!("{} · {}",row.name,duplicates+1) };
                                    let removed = matches!(&*choices,Some(Ok(templates)) if !templates.iter().any(|t| t.template==row.template));
                                    rsx! {
                                        GameCard { key:"{row.key}",row:row.clone(),title,minute,people,removed,alternate:siblings%2==1 }
                                    }
                                }
                            }
                        }
                        if list.len() > limit() {
                            Button { label:"Show more games",variant:ButtonVariant::Quiet,on_press:move |_| limit += 9 }
                        }
                    }
                    if creating() && opened() {
                        if let Some(Ok(templates))=&*choices {
                            if !templates.is_empty() {
                                new::Wizard { templates:templates.clone(),taken:list.iter().map(|g|g.key.clone()).collect::<Vec<_>>(),
                                    on_cancel:move |_| { creating.set(false); opened.set(false); } }
                            }
                        }
                    }
                },
            }
            Confirmation {}
        }
    }
}

#[component]
fn GameCard(
    row: Row,
    title: String,
    minute: Memo<u64>,
    people: Resource<Result<std::rc::Rc<Population>, ApiError>>,
    removed: bool,
    alternate: bool,
) -> Element {
    let session = use_context::<Session>();
    let servers = use_memo(move || allowed(session, "instance.list"));
    let key = row.key.clone();
    let (loaded, _) = refresh::use_display(
        "a game",
        move || session.query("game.get", json!({"key":key})),
        use_reactive((&row,), move |(row,)| async move {
            minute();
            servers();
            read::<Game>(&(session.client)(), "game.get", &json!({"key":row.key})).await
        }),
    );
    let detail = loaded.read();
    let game = detail.as_ref().and_then(|r| r.as_ref().ok());
    let failed = matches!(&*detail, Some(Err(_)));
    let status = if removed {
        Some((Mood::Bad, "Template removed".into()))
    } else if failed {
        Some((Mood::Bad, "Can’t read the game files".into()))
    } else if let Some(game) = game
        && matches!(&*people.read(), Some(Ok(_)))
    {
        let counts = people
            .read()
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(Counts::default(), |p| p.counts(game));
        Some(game.state(counts, servers(), None))
    } else {
        None
    };
    let href = Route::games(session.network, Some(row.key.clone())).to_string();
    let picture = match game {
        Some(game) => rsx! { CardPicture { game:game.clone(),alternate } },
        None => rsx! { span { class:"games-picture", aria_hidden:"true" } },
    };
    let state = rsx! { div { class:"games-card-state",
        if let Some((mood,text)) = status { StateText { mood,text } }
    } };
    rsx! {
        ThingCard { title,href,picture,state,top_level:true }
    }
}

#[component]
fn CardPicture(game: Game, alternate: bool) -> Element {
    let pin = use_map(&game);
    match &*pin.read() {
        Some(Ok(map)) if map.is_some() || game.entry("map").is_none() => {
            rsx! { Picture { template:game.template,pin:map.clone(),alternate } }
        }
        _ => rsx! { span { class:"games-picture", aria_hidden:"true" } },
    }
}
