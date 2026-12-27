//! Games in one network. The gallery, three-step creation flow and each
//! game's linked tabs share no edit buffers or plans across network changes.
mod actions;
mod detail;
mod form;
mod model;
mod new;
mod picture;
mod population;
mod rounds;
mod rules;
mod story;
mod versions;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

use atoll_types::{ApiError, ErrorCode, NetworkId, OperationDescriptor};
use atoll_ui::{
    Button, ButtonVariant, ControlSize, EmptyKind, EmptyState, Glyph,
    page::{Mood, PageHead, StateText, ThingCard, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::json;

use crate::{Route, actions::Action, instances::read, live, workspace::Session};
use actions::{Confirmation, use_changes};
use form::Template;
use model::{Counts, Game, Row};
use picture::{Picture, use_map};
use population::{Population, use_population};

pub(super) fn available(catalog: &[OperationDescriptor]) -> bool {
    ["game.list", "game.get", "game.template.list"]
        .iter()
        .all(|name| catalog.iter().any(|op| op.name == *name))
}

fn allowed(session: Session, name: &str) -> bool {
    session.catalog.read().iter().any(|op| op.name == name)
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
}

fn game_route(id: Option<NetworkId>, key: &str, tab: &str) -> Route {
    let Ok(game_key) = key.parse() else {
        return Route::games(id, None);
    };
    Route::Game {
        network: id.map(|n| n.to_string()),
        game_key,
        tab: (tab != "overview").then(|| tab.to_string()),
    }
}

// Only the tab index is a preference. Never store a game, network, or route.
const TABS: [&str; 5] = ["Overview", "Rules", "Map", "Rounds", "Versions"];

fn last_tab() -> String {
    atoll_ui::preferences::read("tabs", "game")
        .and_then(|index| TABS.get(index))
        .unwrap_or(&TABS[0])
        .to_ascii_lowercase()
}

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

fn use_templates() -> Resource<Result<Vec<Template>, ApiError>> {
    let session = use_context::<Session>();
    use_resource(move || async move {
        let mut templates: Vec<Template> =
            read(&(session.client)(), "game.template.list", &json!({})).await?;
        templates.sort_by_key(|t| t.template != "ghost-house");
        Ok(templates)
    })
}

fn use_refresh() -> Signal<u64> {
    let mut refresh = use_signal(|| 0_u64);
    use_future(move || async move {
        loop {
            live::interval().await;
            refresh += 1;
        }
    });
    refresh
}

fn read_message(error: &ApiError) -> String {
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
    let refresh = use_refresh();
    let actions = use_changes(String::new());
    let mut creating = use_signal(|| false);
    let mut templates = use_templates();
    let mut limit = use_signal(|| 9usize);
    let mut rows = use_resource(move || async move {
        refresh();
        read::<Vec<Row>>(&(session.client)(), "game.list", &json!({})).await
    });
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
    let ready =
        matches!(&*visible, Some(Ok(_))) && matches!(&*choices, Some(Ok(list)) if !list.is_empty());
    let button = can_make.then(|| {
        rsx! {
            Button { id:"game-new", label:"New game", variant:ButtonVariant::Game,
                icon:Glyph::Plus, disabled:!ready || creating(), on_press:start }
        }
    });
    rsx! {
        div { class:"games",
            PageHead { title:"Games",actions:button }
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
                                        GameCard { key:"{row.key}",row:row.clone(),title,refresh,people,removed,alternate:siblings%2==1 }
                                    }
                                }
                            }
                        }
                        if list.len() > limit() {
                            Button { label:"Show more games",variant:ButtonVariant::Quiet,on_press:move |_| limit += 9 }
                        }
                    }
                    if creating() {
                        if let Some(Ok(templates))=&*choices {
                            if !templates.is_empty() {
                                new::Wizard { templates:templates.clone(),taken:list.iter().map(|g|g.key.clone()).collect::<Vec<_>>(),
                                    on_cancel:move |_| creating.set(false) }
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
    refresh: Signal<u64>,
    people: Resource<Result<Population, ApiError>>,
    removed: bool,
    alternate: bool,
) -> Element {
    let session = use_context::<Session>();
    let input = json!({"key":row.key});
    let mut loaded = use_resource(move || {
        let input = input.clone();
        async move {
            refresh();
            read::<Game>(&(session.client)(), "game.get", &input).await
        }
    });
    let detail = loaded.read();
    let game = detail.as_ref().and_then(|r| r.as_ref().ok());
    let failed = matches!(&*detail, Some(Err(_)));
    let (mood, text) = if removed {
        (Mood::Bad, "Template removed".into())
    } else if failed {
        (Mood::Bad, "Can’t read the game files".into())
    } else if let Some(game) = game {
        let counts = people
            .read()
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(Counts::default(), |p| p.counts(game));
        game.state(counts, allowed(session, "instance.list"))
    } else {
        match (row.tested, row.published) {
            (Some(false), _) => (Mood::Attention, "Last test failed".into()),
            (_, true) => (Mood::Idle, "Published".into()),
            (Some(true), false) => (Mood::Good, "Last test passed".into()),
            _ => (Mood::Idle, "Checking game…".into()),
        }
    };
    let test = game
        .and_then(Game::current_report)
        .is_some_and(|r| !r.passed());
    let tab = if test || failed || removed {
        "overview".to_string()
    } else {
        last_tab()
    };
    let href = game_route(session.network, &row.key, &tab).to_string();
    let picture = match game {
        Some(game) => rsx! { CardPicture { game:game.clone(),alternate } },
        None => rsx! { Picture { template:row.template.clone(),alternate } },
    };
    let state = rsx! { StateText { mood,text } };
    let actions = rsx! {
        Button { label:if test { "Show the test" } else { "Open game" }, href:href.clone(),shell_link:true,size:ControlSize::Small }
        if failed {
            Button { label:"Try again",variant:ButtonVariant::Quiet,size:ControlSize::Small,on_press:move |_| loaded.restart() }
        }
        if let Some(host)=game.and_then(Game::host) {
            CopyAddress { address:host.to_string() }
        }
    };
    rsx! {
        ThingCard { title,href,picture,state,actions }
    }
}

#[component]
fn CardPicture(game: Game, alternate: bool) -> Element {
    let pin = use_map(&game);
    let map = pin
        .read()
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .cloned()
        .flatten();
    rsx! { Picture { template:game.template,pin:map,alternate } }
}

#[component]
fn CopyAddress(address: String) -> Element {
    let mut feedback = use_signal(|| None::<bool>);
    let copy = {
        let address = address.clone();
        move |_| {
            let address = address.clone();
            spawn(async move {
                let copied = copy_address(&address).await;
                feedback.set(Some(copied));
                if copied {
                    live::wait(2200).await;
                    feedback.set(None);
                }
            });
        }
    };
    rsx! {
        Button { label:"Copy address",variant:ButtonVariant::Quiet,size:ControlSize::Small,on_press:copy }
        span { role:"status",class:"games-note",
            if let Some(ok)=feedback() {
                if ok { "Copied" } else { "Select to copy " code { "{address}" } }
            }
        }
    }
}

async fn copy_address(_address: &str) -> bool {
    #[cfg(target_arch = "wasm32")]
    if let Some(win) = web_sys::window() {
        let clipboard = win.navigator().clipboard();
        if !web_sys::wasm_bindgen::JsValue::from(clipboard.clone()).is_undefined() {
            return wasm_bindgen_futures::JsFuture::from(clipboard.write_text(_address))
                .await
                .is_ok();
        }
    }
    false
}
