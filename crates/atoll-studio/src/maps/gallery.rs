//! Open cards without reading metadata or edit history for every map.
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

#[derive(Clone, Deserialize)]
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

#[derive(Clone, Default)]
struct Usage {
    names: BTreeMap<String, Vec<String>>,
    remaining: Option<std::collections::VecDeque<Game>>,
    failed: Option<Timestamp>,
}

impl Usage {
    fn interrupted(&mut self, code: ErrorCode) {
        if matches!(
            code,
            ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound
        ) {
            *self = Self::default();
        }
        self.failed.get_or_insert_with(Timestamp::now);
    }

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
fn use_game_access(session: Session) -> Memo<bool> {
    use_memo(move || {
        session.network.is_some() && allowed(session, "game.list") && allowed(session, "game.get")
    })
}

fn use_usage(session: Session) -> Signal<Usage> {
    use_signal(|| {
        let mut usage = session
            .query("game.list", json!({}))
            .last::<Usage>()
            .value
            .unwrap_or_default();
        usage.remaining = None;
        usage
    })
}

async fn usage(session: Session, mut index: Signal<Usage>, access: Memo<bool>) {
    if !access() {
        index.set(Usage::default());
        return;
    }
    let query = session.query("game.list", json!({}));
    let previous = index.peek().clone();
    match query.run(usage_batch((session.client)(), previous)).await {
        Ok(next) => index.set(next),
        Err(error) => index.write().interrupted(error.code),
    }
}

async fn usage_batch(client: Client, mut next_index: Usage) -> Result<Usage, ApiError> {
    if next_index.remaining.as_ref().is_none_or(|q| q.is_empty()) {
        crate::live::wait_until_visible().await;
        let games = control::list::<Game>(&client, "game.list", json!({})).await?;
        next_index = Usage {
            remaining: Some(games.into()),
            ..Usage::default()
        };
    }
    for _ in 0..16 {
        let next = next_index
            .remaining
            .as_ref()
            .and_then(|queue| queue.front())
            .map(|g| g.key.clone());
        let Some(key) = next else { break };
        crate::live::wait_until_visible().await;
        let result = client
            .read::<GameView>("game.get", &json!({"key": key}))
            .await;
        match result {
            Ok(view) => next_index.record(&key, view.output.candidate),
            // A game removed after listing should not hide later matches.
            Err(error) if error.code == ErrorCode::NotFound => {
                next_index.record(&key, None);
            }
            Err(error) => return Err(error),
        }
    }
    next_index.failed = None;
    Ok(next_index)
}

#[derive(Deserialize)]
struct Group {
    kind: Option<String>,
    template_id: atoll_types::TemplateId,
    revision: u64,
}

#[derive(Deserialize)]
struct Resolved {
    map: String,
}

/// The maps of the network's lobbies. This is a help on the card and never a
/// reason to hide a map, so without an answer the line is just missing.
fn use_lobbies(session: Session) -> Resource<Result<BTreeSet<String>, ApiError>> {
    let access = use_memo(move || {
        allowed(session, "group.list") && allowed(session, "map.template.resolve")
    });
    crate::live::reads::use_display(
        move || session.query("group.list",json!({"network_id":session.network,"lobbies":true})),
        move || async move {
        let mut maps = BTreeSet::new();
        let Some(network) = session.network.filter(|_| access()) else {
            return Ok(maps);
        };
        crate::live::wait_until_visible().await;
        let client = (session.client)();
        let input = json!({"network_id":network});
        let groups = control::list::<Group>(&client, "group.list", input).await?;
        for group in groups
            .into_iter()
            .filter(|group| group.kind.as_deref() == Some("lobby"))
        {
            let input = json!({"network_id":network,"template_id":group.template_id,"revision":group.revision});
            match client
                .read::<Resolved>("map.template.resolve", &input)
                .await
            {
                Ok(found) => { maps.insert(found.output.map); }
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(maps)
    }).0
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
pub(super) fn Facts(selection: Selection, page: Rc<Page>) -> Element {
    let session = use_context::<Session>();
    let target = selection.clone();
    let index = use_usage(session);
    let access = use_game_access(session);
    let lobbies = use_lobbies(session);
    let mut games = use_resource(move || usage(session, index, access));
    let edits = use_memo(move || session.network.is_some() && allowed(session, "build.edits"));
    let changed = use_resource(move || {
        let selection = target.clone();
        async move {
            // Only indexed, saved bulk edits have a reliable clock.
            if !edits() {
                return None;
            }
            crate::live::wait_until_visible().await;
            let input = json!({"map": selection.map, "branch": selection.branch});
            match control::list::<Edit>(&(session.client)(), "build.edits", input).await {
                Ok(edits) => edits.into_iter().filter(|e| e.saved).map(|e| e.at).max(),
                Err(error) => {
                    failure(session, error);
                    None
                }
            }
        }
    });
    let bounds = page.metadata.as_deref().and_then(size);
    let usage = index.read();
    let mut users = Vec::new();
    if matches!(&*lobbies.read(), Some(Ok(maps)) if maps.contains(&selection.map)) {
        users.push("the lobby");
    }
    if let Some(names) = usage.names.get(&selection.revision) {
        users.extend(names.iter().map(String::as_str));
    }
    rsx! {
        div { class:"map-facts",
            if let Some(size) = bounds { p { "{size}" } }
            if let Some(category) = &page.record.category { p { "Category " strong { "{category}" } } }
            if !allowed(session, "map.release.list") && page.record.branches.len() > 1 {
                for (branch, revision) in &page.record.branches {
                    if branch != &selection.branch {
                        atoll_ui::page::PageLink { href:Selection { map:selection.map.clone(), branch:branch.clone(), revision:revision.clone() }.route(session.network, None).to_string(),
                            "{branch}" }
                    }
                }
            }
            if !users.is_empty() { p { "Used by " {users.join(", ")} } }
            if let Some(at)=usage.failed { p {role:"status","Couldn’t update game use. First missed update " Ago {at:at.to_string()} } }
            if games.finished() && (usage.failed.is_some() || usage.remaining.as_ref().is_some_and(|q| !q.is_empty())) {
                Button { label:"Check more games", on_press:move |_|games.restart() }
            }
            if let Some(Some(at)) = &*changed.read() {
                p { class:"ui-caption", "Last bulk edit " Ago { at:at.to_string() } }
            }
        }
    }
}

// Copies can share an immutable revision. A game with the name of its map
// says nothing new, so then the card names no game at all. The games were
// matched by world digest before. The page of the map lists every one.
fn caption(name: &str, games: &[String], lobby: bool) -> Option<String> {
    let game = games
        .iter()
        .min_by_key(|game| (!game.eq_ignore_ascii_case(name), game.len(), game.as_str()))
        .filter(|game| !game.eq_ignore_ascii_case(name));
    match (lobby, game) {
        (true, Some(game)) => Some(format!("Used by the lobby and {game}")),
        (true, None) => Some("Used by the lobby".into()),
        (false, Some(game)) => Some(format!("Used by {game}")),
        (false, None) => None,
    }
}

#[component]
fn Card(
    item: Record,
    selection: Selection,
    names: Vec<String>,
    lobby: bool,
    isometric: bool,
    reload: u64,
) -> Element {
    let session = use_context::<Session>();
    let mut picture = use_signal(|| Picture::Working);
    let mut generation = use_signal(|| 0u64);
    let mut previous = use_signal(|| reload);
    use_effect(use_reactive((&reload,), move |(now,)| {
        if now != *previous.peek() && *picture.peek() != Picture::Ready {
            generation += 1;
        }
        previous.set(now);
    }));
    let can_make = picture() == Picture::Large && !item.archived && allowed(session, "map.render");
    rsx! {
        ThingCard { title:item.name.clone(), top_level:true,
            href:selection.route(session.network, None).to_string(),
            picture:rsx! {
                Thumbnail { generation:generation(), isometric, map:item.id.clone(),
                    revision:selection.revision.clone(), state:picture }
            },
            state:rsx! {
                if item.archived { p { "Archived" } }
                if let Some(line) = caption(&item.name, &names, lobby) { p { "{line}" } }
            },
            actions:can_make.then(||rsx! {
                render::Make { selection:selection.clone(), label:"Make a picture", on_queued:move |_| {
                    picture.set(Picture::Working);
                    generation += 1;
                } }
            })
        }
    }
}

fn show_search(count: usize, query: &str) -> bool {
    count >= 7 || !query.is_empty()
}

#[component]
pub(super) fn Gallery() -> Element {
    let session = use_context::<Session>();
    let mut search = use_signal(String::new);
    let mut archived = use_signal(|| atoll_ui::preferences::read("maps", "archived") == Some(1));
    let mut limit = use_signal(|| BATCH);
    let mut isometric = use_signal(|| atoll_ui::preferences::read("maps", "isometric") != Some(0));
    let mut refresh = use_signal(|| 0u64);
    let mut new_map = use_signal(|| false);
    let mut message = use_signal(String::new);
    let mut show_archived = move |value: bool| {
        archived.set(value);
        limit.set(BATCH);
        atoll_ui::preferences::write("maps", "archived", usize::from(value));
    };
    let mut verified = use_signal(|| false);
    let (mut library, since) = crate::live::reads::use_display(
        move || session.query("map.list", json!({"include_archived":archived()})),
        move || async move {
            let include_archived = archived();
            let result = records(&(session.client)(), include_archived).await;
            verified.set(result.is_ok());
            result
        },
    );
    let index = use_usage(session);
    let access = use_game_access(session);
    let lobbies = use_lobbies(session);
    let mut games = use_resource(move || async move {
        let visible = library
            .read()
            .as_ref()
            .is_some_and(|result| result.as_ref().is_ok_and(|items| !items.is_empty()));
        if visible && since().is_none() {
            usage(session, index, access).await;
        }
    });
    let mut requested = use_signal(|| false);
    let open_new = use_callback(move |_| requested.set(true));
    let can_create = !create::methods(
        session,
        library
            .read()
            .as_ref()
            .and_then(|result| result.as_ref().ok())
            .map_or(&[], Vec::as_slice),
    )
    .is_empty();
    use_effect(move || {
        if requested()
            && library.state().cloned() == UseResourceState::Ready
            && since().is_none()
            && matches!(&*library.read(), Some(Ok(_)))
        {
            if !verified() {
                library.restart();
                return;
            }
            requested.set(false);
            new_map.set(true);
        }
    });
    let reload = use_callback(move |_| {
        refresh += 1;
        library.restart();
    });
    let mut actions = vec![crate::actions::Action::callback(
        "Refresh maps",
        "reload pictures",
        Glyph::Retry,
        reload,
    )];
    if can_create {
        actions.push(crate::actions::Action::callback(
            "New map",
            "upload world template copy",
            Glyph::Map,
            open_new,
        ));
    }
    crate::actions::use_actions(actions);
    let query = search().trim().to_lowercase();
    let head = rsx! {
        PageHead { title:"Maps", actions:rsx! {
            if can_create {
                Button { id:"new-map", label:"New map", variant:ButtonVariant::Game,
                    icon:Glyph::Plus, on_press:open_new }
            }
            atoll_ui::DropdownMenu { id:"map-library-menu", label:"⋯", subject:"Maps",
                items:vec![
                    atoll_ui::MenuItem::new("overhead","Overhead pictures").checked(!isometric()),
                    atoll_ui::MenuItem::new("archived","Include archived").checked(archived()),
                ],
                on_select:move |item:String| match item.as_str() {
                    "overhead" => {
                        isometric.toggle();
                        atoll_ui::preferences::write("maps", "isometric", usize::from(isometric()));
                    }
                    "archived" => show_archived(!archived()),
                    _ => (),
                } }
        } }
    };
    let result = library.read();
    let items = match result.as_ref() {
        Some(Ok(items)) => items,
        Some(Err(error)) => {
            return rsx! {
                PageHead { title: "Maps" }
                EmptyState { title:"Cannot open maps", guidance:error.message.clone(), kind:EmptyKind::Unavailable,
                    action:rsx! { Button { label:"Try again", on_press:move |_| library.restart() } }
                }
            };
        }
        None => {
            return rsx! {
                section { class:"ui-stack map-library", aria_label:"Map library",
                    {head}
                    Waiting { what: "maps" }
                }
            };
        }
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
            {head}
            if !message.read().is_empty() { p { role:"status", "{message}" } }
            RefreshNotice { since }
            if since().is_some() { Button {label:"Try again", on_press:move |_|library.restart()} }
            if show_search(items.len(), &query) {
                div { class:"ui-row map-filters",
                    SearchField { id:"map-search", label:"Search maps", placeholder:"Name or category",
                        value:search(), on_edit:move |q| { search.set(q); limit.set(BATCH); } }
                }
            }
            span { class:"ui-sr-only", role:"status", {format_quantity(count, "map", "maps")} }
            if items.is_empty() {
                p { if can_create { "Use New map to add a world for players to explore." }
                    else { "Maps you can open will appear here." } }
            } else if count == 0 {
                p { role:"status", "No matches. Try a different name or category." }
            }
            div { class:"map-grid",
                for item in matches.into_iter().take(limit()) {
                    if let Some(selection) = item.primary() {
                        Card { key:"{item.id}/{selection.revision}", item:item.clone(),reload:refresh(),
                            names:if access() {index.read().names.get(&selection.revision).cloned().unwrap_or_default()} else {Vec::new()},
                            lobby:matches!(&*lobbies.read(),Some(Ok(maps)) if maps.contains(&item.id)), selection, isometric:isometric() }
                    }
                }
            }
            if count > limit() {
                Button { label:"Show more maps", on_press:move |_| limit += BATCH }
            }
            if count > 0 {
                if let Some(at)=index.read().failed {
                    div { class:"ui-row",
                        p { role:"status", "Couldn’t update game use. First missed update " Ago {at:at.to_string()} }
                        Button { label:"Try again", on_press:move |_|games.restart() }
                    }
                } else if let Some(left) = index.read().remaining.as_ref().map(|queue|queue.len()).filter(|n|*n>0 && games.finished()) {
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
    fn small_libraries_need_no_filter_and_shared_revisions_have_one_caption() {
        assert!(!show_search(6, ""));
        assert!(show_search(7, ""));
        assert!(show_search(6, "reef"));
        let names = ["Ghost House with bots".into(), "Ghost House".into()];
        for own in ["Ghost House", "Ghost House with bots"] {
            assert_eq!(caption(own, &names, false), None);
        }
        assert_eq!(
            caption("Manor", &names, false).unwrap(),
            "Used by Ghost House"
        );
        assert_eq!(
            caption("Ghost House", &names, true).unwrap(),
            "Used by the lobby"
        );
        assert_eq!(caption("Spawn", &[], false), None);
    }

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
        assert!(index.remaining.as_ref().unwrap().is_empty());
        index.interrupted(ErrorCode::Unavailable);
        assert_eq!(index.names["reef"], ["first", "second"]);
        let missed = index.failed.unwrap();
        index.interrupted(ErrorCode::RateLimited);
        assert_eq!(index.failed, Some(missed));
        index.interrupted(ErrorCode::Forbidden);
        assert!(index.names.is_empty());
    }

    #[test]
    fn a_map_card_uses_the_shared_canvas_and_explains_pending_work() {
        let html = dioxus::ssr::render_element(rsx! {
            Thumbnail { map:"house",revision:"one",isometric:true }
        });
        assert!(html.contains("<canvas") && html.contains("map-picture"));
        assert!(html.contains("The picture is being made"));
        assert!(!html.contains("<img"));
    }

    #[test]
    fn size_is_the_inclusive_footprint_and_unbounded_worlds_have_no_invented_size() {
        let metadata = json!({"dimensions": {"minecraft:overworld":
            {"bounds":{"min":[-8,20,-7],"max":[7,50,9]}}}});
        assert_eq!(size(&metadata).as_deref(), Some("16 × 17 blocks"));
        assert!(size(&json!({"dimensions":{"minecraft:overworld":{}}})).is_none());
    }
}
