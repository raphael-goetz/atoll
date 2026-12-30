//! Check the places on each visible branch. Send the revision we checked,
//! even if somebody saves another version while the creator edits the rules.
use std::collections::BTreeMap;

use atoll_types::{
    ApiError, ErrorCode,
    game::{MAX_PLACES, check_places},
};
use atoll_ui::{
    Button, ButtonVariant, Glyph, Icon,
    page::{Choice, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{allowed, form::Template, picture::Picture, read_message};
use crate::{control, instances::read, map_picture::MapPicture, workspace::Session};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(super) struct Revision {
    map: String,
    branch: String,
    revision: String,
}

impl Revision {
    fn same_branch(&self, other: &Self) -> bool {
        self.map == other.map && self.branch == other.branch
    }
}

#[derive(Clone, Deserialize, PartialEq)]
pub(super) struct Source {
    #[serde(flatten)]
    pub pin: Revision,
    pub newer: bool,
    #[serde(default)]
    pub minimum: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Selection {
    Template,
    /// Waiting for a usable choice. Keep the reason beside the list.
    Pick(String),
    Saved(Revision),
}

#[derive(Deserialize)]
struct Map {
    id: String,
    name: String,
    branches: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Head {
    revision: String,
    metadata: Value,
    game_problem: Option<String>,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
pub(super) struct Players {
    pub min: u32,
    pub max: u32,
}

pub(super) type Pick = (Selection, String, Option<Players>);

/// Keep focus on the native button. Handle Enter once even if the key
/// repeats while cards are loading. Space keeps its native key-up action.
#[component]
fn MapChoice(
    title: String,
    detail: String,
    picture: Element,
    selected: bool,
    on_select: EventHandler<()>,
) -> Element {
    rsx! {
        div { display:"contents",
            onkeydown:move |event| {
                if event.key() == Key::Enter && event.default_action_enabled()
                    && event.modifiers().is_empty() && !event.is_composing()
                {
                    event.prevent_default();
                    event.stop_propagation();
                    if !event.is_auto_repeating() {
                        on_select.call(());
                    }
                }
            },
            Choice { title, detail, picture, selected, on_select }
        }
    }
}

#[component]
pub(super) fn ChooseMap(
    template: Template,
    selected: Selection,
    source: Option<Source>,
    on_change: EventHandler<Pick>,
) -> Element {
    let session = use_context::<Session>();
    if template.places.is_empty()
        || !allowed(session, "map.list")
        || !allowed(session, "map.metadata")
    {
        return rsx! {};
    }
    let own = selected != Selection::Template;
    let newer = source.as_ref().is_some_and(|s| s.newer);
    rsx! {
        section { id:"game-map", tabindex:-1, class:"games-section", aria_labelledby:"game-map-heading",
            h2 { id:"game-map-heading", "Which map?" }
            div { class:"games-choices games-map-choices",
                MapChoice { title:"Template map", detail:"Atoll builds the map for you.", selected:!own,
                    picture:rsx! { Picture { template:template.template.clone() } },
                    on_select:move |_| on_change.call((Selection::Template,String::new(),None)) }
                MapChoice { title:"One of my maps", detail:"Use a copy of a saved version.", selected:own,
                    picture:rsx! { span { Icon { glyph:Glyph::Map,size:24 } } },
                    on_select:move |_| if !own {
                        on_change.call((Selection::Pick("Choose a map below.".into()),String::new(),None));
                    } }
            }
            if own {
                Branches { key:"{newer}", template, selected, source, on_change }
            }
        }
    }
}

#[component]
fn Branches(
    template: Template,
    selected: Selection,
    source: Option<Source>,
    on_change: EventHandler<Pick>,
) -> Element {
    let session = use_context::<Session>();
    // Only the visible cards need metadata and thumbnails. Put the game's
    // own branch first even if it would otherwise be on another page.
    let mut limit = use_signal(|| 6usize);
    let mut catalog = use_resource(move || async move {
        let maps: Vec<Map> = control::list(&(session.client)(), "map.list", json!({})).await?;
        let mut branches = Vec::new();
        for map in maps {
            for (branch, revision) in map.branches {
                let pin = Revision {
                    map: map.id.clone(),
                    branch,
                    revision,
                };
                let title = if pin.branch == "main" {
                    map.name.clone()
                } else {
                    format!("{} · {}", map.name, pin.branch)
                };
                branches.push((title, pin));
            }
        }
        Ok::<_, ApiError>(branches)
    });
    let pinned = source.as_ref().map(|s| &s.pin);
    // A saved game may keep its old world. A pending choice must still be a
    // visible branch head, even when the card moved off the first page.
    let pending = match &selected {
        Selection::Saved(pin) if Some(pin) != pinned => Some(pin.clone()),
        _ => None,
    };
    use_effect(use_reactive((&pending,), move |(pending,)| {
        if let Some(pin) = pending
            && let Some(Ok(list)) = &*catalog.read()
            && !list.iter().any(|(_, head)| *head == pin)
        {
            on_change.call((
                Selection::Pick(
                    "That map changed or is no longer available. Choose a map again.".into(),
                ),
                String::new(),
                None,
            ));
        }
    }));
    let rows = catalog.read();
    rsx! {
        if let Selection::Pick(message) = &selected {
            p { role:"status", "{message}" }
        }
        match &*rows {
            None => rsx! { Waiting { what:"maps" } },
            Some(Err(error)) => rsx! { Trouble { title:"Couldn’t load maps", body:read_message(error),
                on_retry:move |_| catalog.restart() } },
            Some(Ok(list)) => {
                let mut ordered: Vec<_> = list.iter().collect();
                ordered.sort_by_key(|&row| (!pinned.is_some_and(|p| p.same_branch(&row.1)), &row.0));
                rsx! {
                    if ordered.is_empty() {
                        p { class:"games-note", "No maps here yet. Add one under Maps or use the template map." }
                    }
                    if let Some(saved) = pinned
                        && let Some((name,head)) = list.iter().find(|row| saved.same_branch(&row.1))
                        && saved != head {
                        div { class:"ui-row",
                            p { "There’s a newer version of {name}. The game keeps its saved version until you choose another." }
                            if selected != Selection::Saved(saved.clone()) {
                                Button { label:"Keep the saved version", variant:ButtonVariant::Link,
                                    on_press:{ let saved=saved.clone(); move |_| on_change.call((Selection::Saved(saved.clone()),String::new(),None)) } }
                            }
                        }
                    }
                    div { class:"games-choices",
                        for (title,pin) in ordered.into_iter().take(limit()) {
                            Branch { key:"{pin.map}/{pin.branch}/{pin.revision}", title:title.clone(),
                                listed:pin.clone(), template:template.clone(), selected:selected.clone(),
                                current:pinned.is_some_and(|p| p.same_branch(pin) && p!=pin),on_change,
                                on_refresh:move |_| catalog.restart() }
                        }
                    }
                    div { class:"ui-row",
                        if list.len()>limit() {
                            Button { label:"Show more maps", variant:ButtonVariant::Quiet, on_press:move |_| limit+=6 }
                        }
                        Button { label:"Refresh maps", variant:ButtonVariant::Link, on_press:move |_| catalog.restart() }
                    }
                }
            },
        }
    }
}

#[component]
fn Branch(
    template: Template,
    title: String,
    listed: Revision,
    selected: Selection,
    current: bool,
    on_change: EventHandler<Pick>,
    on_refresh: EventHandler<()>,
) -> Element {
    let session = use_context::<Session>();
    let mut check = use_resource(move || {
        let input = json!({"map":listed.map,"branch":listed.branch,"game":template.template});
        let pin = listed.clone();
        let places = template.places.clone();
        async move {
            let head: Head = read(&(session.client)(), "map.metadata", &input).await?;
            if pin.revision != head.revision {
                return Err(ApiError::new(
                    ErrorCode::Conflict,
                    "The map changed while checking its places. Load the maps again.",
                ));
            }
            let players = serde_json::from_value::<Players>(head.metadata["players"].clone()).ok();
            let problem = head.game_problem.or_else(|| {
                check_places(&places, &head.metadata)
                    .err()
                    .map(|e| e.to_string())
            });
            Ok::<_, ApiError>((pin, players, problem))
        }
    });
    let row = check.read();
    match &*row {
        None => rsx! { Waiting { what:title } },
        Some(Err(error)) if error.code == ErrorCode::Conflict => {
            rsx! { Trouble { title:"Couldn’t check {title}", body:read_message(error), on_retry:on_refresh } }
        }
        Some(Err(error)) => {
            rsx! { Trouble { title:"Couldn’t check {title}", body:read_message(error),
            on_retry:move |_| check.restart() } }
        }
        Some(Ok((pin, players, problem))) => {
            let players = *players;
            let choice = match problem {
                Some(message) => Selection::Pick(message.clone()),
                None => Selection::Saved(pin.clone()),
            };
            let picked = problem.is_none() && selected == choice;
            let detail = match (problem.is_some(), current, picked) {
                (true, _, _) => "Places incomplete. See what’s missing.".to_owned(),
                (_, true, false) => "Places complete. Use newer version.".to_owned(),
                _ => match players {
                    Some(p) if p.max == 1 => "Places complete · 1 player".to_owned(),
                    Some(p) => format!("Places complete · Up to {} players", p.max.min(MAX_PLACES)),
                    None => "Places complete".to_owned(),
                },
            };
            rsx! {
                MapChoice { title:title.clone(),detail,selected:picked,
                    picture:rsx! { MapPicture { map:pin.map.clone(),revision:pin.revision.clone(),
                        fallback:rsx! { span { Icon { glyph:Glyph::Map,size:24 } } } } },
                    on_select:move |_| on_change.call((choice.clone(),title.clone(),players)) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::{model::tests::game, rules::Edit};

    #[test]
    fn only_a_deliberate_choice_changes_the_map() {
        let mut game = game();
        let mut pin = json!({"map":"hall", "branch":"west", "revision":"first"});
        let mut source = pin.clone();
        source["newer"] = json!(false);
        game.source_map = Some(serde_json::from_value(source).unwrap());
        let mut edit = Edit::from_game(&game);
        game.source_map.as_mut().unwrap().newer = true;
        assert!(!edit.outdated(&game));
        assert!(!edit.dirty());
        edit.form.name = "Night watch".into();
        assert!(edit.form.input().unwrap().get("map").is_none());
        edit.form.name.clone_from(&game.name);
        pin["revision"] = json!("next");
        edit.form.map = Selection::Saved(serde_json::from_value(pin.clone()).unwrap());
        assert!(edit.dirty());
        assert_eq!(edit.form.input().unwrap()["map"], pin);
        edit.form.map = Selection::Template;
        assert_eq!(edit.form.input().unwrap()["map"], "template");
        edit.form.map = Selection::Pick("Choose a map.".into());
        assert_eq!(edit.form.input().unwrap_err()[0].path, "/map");
    }
}
