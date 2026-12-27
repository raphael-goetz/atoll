//! Expensive metadata is fetched only for visible cards. Neither missing
//! details nor a partial game catalog should prevent opening a map.
use atoll_types::Timestamp;
use atoll_ui::{
    ButtonVariant, SearchField,
    page::{Ago, PageHead, ThingCard, Waiting},
};

use super::*;

const BATCH: usize = 8;

impl Record {
    pub(super) fn primary(&self) -> Option<Selection> {
        let (branch, revision) = self
            .branches
            .get_key_value("main")
            .or_else(|| self.branches.first_key_value())?;
        Some(Selection {
            map: self.id.clone(),
            branch: branch.clone(),
            revision: revision.clone(),
        })
    }
}

#[derive(Deserialize)]
struct Game {
    key: String,
    name: String,
}

#[derive(Deserialize)]
struct World {
    world: String,
}

#[derive(Deserialize)]
struct GameView {
    candidate: Option<World>,
}

#[derive(Default)]
struct Usage {
    names: BTreeMap<String, Vec<String>>,
    remaining: Option<std::collections::VecDeque<Game>>,
    failed: bool,
}

impl Usage {
    fn record(&mut self, key: &str, candidate: Option<World>) {
        let Some(queue) = self.remaining.as_mut() else {
            return;
        };
        if queue.front().is_none_or(|game| game.key != key) {
            return;
        }
        if let (Some(game), Some(candidate)) = (queue.pop_front(), candidate) {
            self.names
                .entry(candidate.world)
                .or_default()
                .push(game.name);
        }
    }
}

// game.list has no map field. Compare exact world revisions, never names.
// Check one small batch at a time and keep completed matches on retry.
async fn usage(session: Session, mut index: Signal<Usage>) {
    if session.network.is_none() || !allowed(session, "game.list") || !allowed(session, "game.get")
    {
        return;
    }
    let client = (session.client)();
    index.write().failed = false;
    if index.peek().remaining.is_none() {
        match control::list::<Game>(&client, "game.list", json!({})).await {
            Ok(games) => index.write().remaining = Some(games.into()),
            Err(error) => {
                failure(session, error);
                index.write().failed = true;
                return;
            }
        }
    }
    for _ in 0..16 {
        let next = index
            .peek()
            .remaining
            .as_ref()
            .and_then(|queue| queue.front())
            .map(|g| g.key.clone());
        let Some(key) = next else { break };
        let result = client
            .read::<GameView>("game.get", &json!({"key": key}))
            .await;
        match result {
            Ok(view) => index.write().record(&key, view.output.candidate),
            // A game removed after listing should not hide later matches.
            Err(error) if error.code == ErrorCode::NotFound => {
                index.write().record(&key, None);
            }
            Err(error) => {
                failure(session, error);
                index.write().failed = true;
                break;
            }
        }
    }
}

fn size(metadata: &Value) -> Option<String> {
    let dimensions = metadata["dimensions"].as_object()?;
    let dimension = dimensions
        .get("minecraft:overworld")
        .or_else(|| dimensions.values().next())?;
    let bounds = &dimension["bounds"];
    let length = |axis: usize| {
        let from = bounds["min"][axis].as_i64()?;
        let to = bounds["max"][axis].as_i64()?;
        to.checked_sub(from)?.checked_add(1).filter(|n| *n > 0)
    };
    Some(format!(
        "{} × {} blocks",
        format_number(length(0)?),
        format_number(length(2)?)
    ))
}

#[derive(Deserialize)]
struct Edit {
    at: Timestamp,
    saved: bool,
}

#[component]
fn Facts(selection: Selection, names: Vec<String>) -> Element {
    let session = use_context::<Session>();
    let info = use_resource(move || {
        let selection = selection.clone();
        async move {
            let client = (session.client)();
            let bounds = if allowed(session, "map.metadata") {
                match selection.head(&client).await {
                    Ok(head) if head.revision == selection.revision => size(&head.metadata),
                    Err(error) if error.code == ErrorCode::Unauthorized => {
                        session.expired.call(());
                        None
                    }
                    _ => None,
                }
            } else {
                None
            };
            // Only indexed, saved bulk edits have a reliable clock. Import
            // dates and last hand placement are not part of map.list.
            let changed = if session.network.is_some() && allowed(session, "build.edits") {
                let input = json!({"map": selection.map, "branch": selection.branch});
                match control::list::<Edit>(&client, "build.edits", input).await {
                    Ok(edits) => edits.into_iter().filter(|e| e.saved).map(|e| e.at).max(),
                    Err(error) => {
                        failure(session, error);
                        None
                    }
                }
            } else {
                None
            };
            (bounds, changed)
        }
    });
    let info = info.read();
    rsx! {
        if let Some((Some(size), _)) = &*info { p { class: "ui-caption", "{size}" } }
        if !names.is_empty() {
            p { "Version used by " {names.join(", ")} }
        }
        if let Some((_, Some(at))) = &*info {
            p { class: "ui-caption", "Last bulk edit " Ago { at: at.to_string() } }
        }
    }
}

#[component]
pub(super) fn Gallery() -> Element {
    let session = use_context::<Session>();
    let mut search = use_signal(String::new);
    let mut archived = use_signal(|| atoll_ui::preferences::read("maps", "archived") == Some(1));
    let mut limit = use_signal(|| BATCH);
    let mut isometric = use_signal(|| atoll_ui::preferences::read("maps", "isometric") == Some(1));
    let mut refresh = use_signal(|| 0u64);
    let mut new_map = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut show_archived = move |value: bool| {
        archived.set(value);
        limit.set(BATCH);
        atoll_ui::preferences::write("maps", "archived", usize::from(value));
    };
    let mut library = use_resource(move || async move {
        records(&(session.client)(), archived())
            .await
            .map_err(|e| failure(session, e))
    });
    let mut index = use_signal(Usage::default);
    let mut games = use_resource(move || async move {
        let visible = library
            .read()
            .as_ref()
            .is_some_and(|result| result.as_ref().is_ok_and(|items| !items.is_empty()));
        if visible {
            usage(session, index).await;
        }
    });
    let open_new = use_callback(move |_| new_map.set(true));
    let can_create = library.read().as_ref().is_some_and(|result| {
        result
            .as_ref()
            .is_ok_and(|items| !create::methods(session, items).is_empty())
    });
    crate::actions::use_actions(if can_create {
        vec![crate::actions::Action::callback(
            "New map",
            "upload world template copy",
            Glyph::Map,
            open_new,
        )]
    } else {
        Vec::new()
    });
    let query = search().trim().to_lowercase();
    let result = library.read();
    let items = match result.as_ref() {
        Some(Ok(items)) => items,
        Some(Err(message)) => {
            return rsx! {
                PageHead { title: "Maps" }
                EmptyState { title:"Cannot open maps", guidance:message.clone(), kind:EmptyKind::Unavailable,
                    action:rsx! { Button { label:"Try again", on_press:move |_| library.restart() } }
                }
            };
        }
        None => return rsx! { PageHead { title: "Maps" } Waiting { what: "maps" } },
    };
    let matches: Vec<_> = items
        .iter()
        .filter(|item| {
            item.name.to_lowercase().contains(&query)
                || item
                    .category
                    .as_deref()
                    .is_some_and(|group| group.to_lowercase().contains(&query))
        })
        .collect();
    let count = matches.len();
    rsx! {
        section { class:"ui-stack map-library", aria_label:"Map library",
            PageHead { title: "Maps", actions: can_create.then(|| rsx! {
                Button { id:"new-map", label:"New map", variant:ButtonVariant::Game,
                    icon:Glyph::Plus, on_press:open_new }
            }) }
            if !message.read().is_empty() { p { role: "status", "{message}" } }
            if !items.is_empty() || archived() || !query.is_empty() {
                div { class:"ui-row map-filters",
                    SearchField { id:"map-search", label:"Search maps", placeholder:"Name or category",
                        value:search(), on_edit:move |q| { search.set(q); limit.set(BATCH); } }
                    details { class:"ui-disclosure",
                        summary { "View options" }
                        div { class:"ui-row",
                            Toggle { label:"Isometric previews", pressed:isometric(), on_toggle:move |value| {
                                isometric.set(value);
                                atoll_ui::preferences::write("maps", "isometric", usize::from(value));
                            } }
                            Toggle { label:"Include archived", pressed:archived(), on_toggle:show_archived }
                        }
                    }
                    Button { label:"Refresh maps", icon:Glyph::Retry, icon_only:true, on_press:move |_| {
                        refresh += 1;
                        index.set(Usage::default());
                        library.restart();
                    } }
                    span { class:"ui-sr-only", role:"status", {format_quantity(count, "map", "maps")} }
                }
            }
            if items.is_empty() {
                p { if can_create { "Use New map to add a world for players to explore." }
                    else { "Maps you can open will appear here." } }
                if !archived() {
                    Button { label:"Include archived", on_press:move |_| show_archived(true) }
                }
            } else if count == 0 {
                p { role:"status", "No matches. Try a different name or category." }
            }
            div { class:"map-grid",
                for item in matches.into_iter().take(limit()) {
                    if let Some(selection) = item.primary() {
                        ThingCard { key:"{item.id}/{selection.revision}/{refresh}", title:item.name.clone(),
                            href:selection.route(session.network, None).to_string(),
                            picture: rsx! {
                                Thumbnail { key:"{isometric}", isometric:isometric(), map:item.id.clone(), revision:selection.revision.clone() }
                            },
                            detail: item.category.clone(),
                            state: rsx! {
                                div { class:"map-facts",
                                    if item.archived { span { "Archived" } }
                                    Facts { selection: selection.clone(),
                                        names: index.read().names.get(&selection.revision).cloned().unwrap_or_default() }
                                }
                            },
                            actions: (item.branches.len()>1).then(|| rsx! {
                                details { class:"ui-disclosure",
                                    summary { "Other branches" }
                                    div { class:"map-branches",
                                        for (branch, revision) in item.branches.iter().filter(|(b,_)| **b != selection.branch) {
                                            Link { key:"{branch}", to:Selection { map:item.id.clone(), branch:branch.clone(), revision:revision.clone() }.route(session.network, None),
                                                "{branch}" }
                                        }
                                    }
                                }
                            })
                        }
                    }
                }
            }
            if count > limit() {
                Button { label:"Show more maps", on_press:move |_| limit += BATCH }
            }
            if count > 0 {
                if !games.finished() && index.read().remaining.is_some() {
                    p { class:"ui-caption", role:"status", "Checking which games use these maps…" }
                } else if index.read().failed {
                    div { class:"ui-row",
                        p { role:"status", "Couldn’t check every game that uses these maps." }
                        Button { label:"Try again", on_press:move |_|games.restart() }
                    }
                } else if let Some(left) = index.read().remaining.as_ref().map(|queue|queue.len()).filter(|n|*n>0) {
                    div { class:"ui-row",
                        p { class:"ui-caption", {format_quantity(left,"game","games")} " left to check for map use." }
                        Button { label:"Check more games", on_press:move |_|games.restart() }
                    }
                }
            }
            if new_map() && can_create {
                create::NewMap { items:items.clone(), on_close:move |_| new_map.set(false),
                    on_created:move |notice: String| {
                        new_map.set(false);
                        message.set(notice);
                        search.set(String::new());
                        library.restart();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_game_can_claim_the_next_revision() {
        let mut index = Usage {
            remaining: Some(
                ["gone", "first", "second"]
                    .into_iter()
                    .map(|key| Game {
                        key: key.into(),
                        name: key.into(),
                    })
                    .collect(),
            ),
            ..Usage::default()
        };
        let version = || {
            Some(World {
                world: "reef".into(),
            })
        };
        index.record("old search", version());
        assert!(index.names.is_empty());
        index.record("gone", None);
        index.record("first", version());
        index.record("first", version());
        index.record("second", version());
        assert_eq!(index.names["reef"], ["first", "second"]);
        assert!(index.remaining.unwrap().is_empty());
    }

    #[test]
    fn size_is_the_inclusive_footprint_and_unbounded_worlds_have_no_invented_size() {
        let metadata = json!({"dimensions": {"minecraft:overworld":
            {"bounds":{"min":[-8,20,-7],"max":[7,50,9]}}}});
        assert_eq!(size(&metadata).as_deref(), Some("16 × 17 blocks"));
        assert!(size(&json!({"dimensions":{"minecraft:overworld":{}}})).is_none());
    }
}
