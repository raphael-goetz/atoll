//! Content versions that changed this game, and the independent sequence of
//! builds on development servers. Rolling one back must never affect the other.
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use atoll_client::Client;
use atoll_types::{ApiError, ReleaseId, Timestamp};
use atoll_ui::{
    Button, ButtonVariant,
    page::{Ago, CopyField, Details, Trouble, Waiting},
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{
    actions::{Actions, Change},
    allowed,
    model::{Deployment, Game},
    template_name,
};
use crate::{Route, kraken, workspace::Session};

atoll_types::define_id!(DraftId, "drf");

fn created_at(millis: u64) -> Option<String> {
    let epoch = "1970-01-01T00:00:00Z".parse::<Timestamp>().ok()?;
    Some(
        epoch
            .checked_add(Duration::from_millis(millis))?
            .to_string(),
    )
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct History {
    pub made: Option<String>,
    pub versions: Vec<Version>,
    pub next: Option<u64>,
    pub draft: Option<String>,
    pub in_review: bool,
    pub approved: bool,
}

#[derive(Clone, PartialEq)]
pub(super) struct Version {
    pub id: String,
    pub number: u64,
    pub changed: String,
    pub prepared: Option<String>,
}

impl History {
    pub(super) fn version(&self, id: Option<&String>) -> Option<&Version> {
        self.versions.iter().find(|v| Some(&v.id) == id)
    }
}

fn describe(draft: &Value, game: &str) -> Option<String> {
    let prefix = format!("games:{game}/");
    let changed = draft["changes"]
        .as_array()?
        .iter()
        .filter_map(|row| {
            let path = row["key"].as_str()?.strip_prefix(&prefix)?;
            let part = match path.split('/').next()? {
                "game" => "rules",
                "map" => "map",
                "kit" => "kits",
                "reward" => "rewards",
                "item" => "items",
                _ => "content",
            };
            Some(part)
        })
        .collect::<BTreeSet<_>>();
    (!changed.is_empty()).then(|| changed.into_iter().collect::<Vec<_>>().join(", "))
}

fn history(game: &Game, drafts: &[Value], releases: &[Value]) -> History {
    let mut history = History::default();
    let mut changed = BTreeMap::new();
    for row in drafts {
        let Some(summary) = describe(row, &game.key) else {
            continue;
        };
        if let Some(made) = row["draft_id"]
            .as_str()
            .and_then(|s| s.parse::<DraftId>().ok())
            .and_then(|id| created_at(id.into_ulid().timestamp_ms()))
        {
            history.made = Some(
                history
                    .made
                    .map_or(made.clone(), |previous| previous.min(made)),
            );
        }
        if let Some(id) = row["status"]["published"].as_str() {
            changed.insert(id, summary);
        } else if game.draft_id.is_some() && row["draft_id"].as_str() == game.draft_id.as_deref() {
            history.draft = Some(summary);
            history.in_review = row["status"] == "in_review";
            history.approved = row["status"] == "approved";
        }
    }
    for row in releases {
        let (Some(id), Some(number)) = (row["release_id"].as_str(), row["generation"].as_u64())
        else {
            continue;
        };
        let summary = changed.remove(id).or_else(|| {
            (Some(id) == game.release_id.as_deref()
                || Some(id) == game.live.as_ref().and_then(|d| d.release_id.as_deref()))
            .then(|| "game content".to_string())
        });
        if let Some(changed) = summary {
            history.versions.push(Version {
                id: id.to_string(),
                number,
                changed,
                // The release ID is minted when the version is prepared,
                // which may precede approval. Do not call it the approval time.
                prepared: id
                    .parse::<ReleaseId>()
                    .ok()
                    .and_then(|id| created_at(id.into_ulid().timestamp_ms())),
            });
        }
    }
    // Generations belong to the network. A first publication should never
    // suggest that this game already has several versions.
    if !history.versions.is_empty() {
        history.next = releases
            .first()
            .and_then(|row| row["generation"].as_u64())
            .and_then(|n| n.checked_add(1));
    }
    history
}

async fn load(client: &Client, game: &Game) -> Result<History, ApiError> {
    let input = json!({"environment":"dev"});
    let drafts = kraken::collect(client, "kraken.draft.list", input.clone()).await?;
    let releases = kraken::collect(client, "kraken.release.history", input).await?;
    Ok(history(game, &drafts, &releases))
}

pub(super) fn use_history(game: &Game, changed: Signal<u64>) -> crate::live::reads::Read<History> {
    let session = use_context::<Session>();
    let permitted = use_memo(move || {
        allowed(session, "kraken.draft.list") && allowed(session, "kraken.release.history")
    });
    let input = json!({"environment":"dev", "key":game.key,"draft_id":game.draft_id,"release_id":game.release_id});
    super::refresh::use_display(
        "the version history",
        move || session.query("kraken.release.history", input.clone()),
        use_reactive((game,), move |(game,)| async move {
            changed();
            if permitted() {
                load(&(session.client)(), &game).await
            } else {
                Ok(History::default())
            }
        }),
    )
}

#[component]
fn PrivateCopy(place: Deployment) -> Element {
    let session = use_context::<Session>();
    let state = match place.state.as_str() {
        "ready" | "playing" => "",
        "rolling_out" => "Updating",
        "rolling_back" => "Going back",
        "halted" => "Update stopped",
        "waiting" => "Starts with the first player",
        "draining" => "Players are finishing",
        "starting" => "Starting",
        "failed" => "Failed to start",
        _ => "Stopped",
    };
    rsx! {
        div { class:"games-version",
            atoll_ui::page::PageLink { href:Route::group(session.network,place.group_id).to_string(), "Your private copy" }
            if !state.is_empty() { " · {state}" }
            super::GameAddress { group:place.group_id,private:true }
        }
    }
}

#[component]
pub(super) fn Versions(
    game: Game,
    mut history: Resource<Result<History, ApiError>>,
    ready_since: Option<Timestamp>,
    fresh: bool,
) -> Element {
    let session = use_context::<Session>();
    let actions = use_context::<Actions>();
    let live = game.live.as_ref().and_then(|d| d.release_id.as_ref());
    let serving = game.development.as_ref().map(|d| d.revision);
    let known = history.read();
    let disabled = !fresh || actions.busy();
    rsx! {
        div { class:"games-sections",
            section { class:"games-section",
                h2 { "For players" }
                p { class:"games-note", "Made from “{template_name(&game.template)}”"
                    if let Some(Ok(h)) = &*known {
                        if let Some(at)=&h.made { " " Ago { at:at.clone() } }
                    }
                    if !fresh && history.pending() {
                        span { role:"status", " · Checking…" }
                    }
                    if let Some(at) = ready_since { " · Server ready " Ago { at:at.to_string() } }
                }
                match &*known {
                    None => rsx! { Waiting { what:"versions" } },
                    Some(Err(error)) => rsx! { Trouble { title:"Couldn’t load the version history", body:error.message.clone(), on_retry:move |_| history.restart() } },
                    Some(Ok(h)) => rsx! {
                        if let Some(summary) = &h.draft { p { "Unpublished changes to {summary}" } }
                        if h.versions.is_empty() && game.release_id.is_some() {
                            p { "Published. The history of changes is unavailable." }
                        }
                        for version in &h.versions {
                            div { key:"{version.id}", class:"games-version games-split",
                                div {
                                    strong { "Version {version.number}"
                                        if Some(&version.id) == live && game.host().is_some() { " · Open to players" }
                                    }
                                    p { class:"games-note", "Changed {version.changed}"
                                        if let Some(at) = &version.prepared { " · Prepared " Ago { at:at.clone() } }
                                    }
                                }
                                if !game.earlier_ghost_house() && allowed(session,"game.launch") && Some(&version.id) != game.release_id.as_ref()
                                    && (Some(&version.id) != live || game.host().is_none()) {
                                    Button { label:"Go back to this version",
                                        disabled, on_press:{
                                            let release = version.id.clone();
                                            move |_| actions.start.call(Change::Launch { release:Some(release.clone()), minimum:None })
                                        } }
                                }
                            }
                        }
                    },
                }
            }
            section { class:"games-section",
                div { class:"games-split",
                    h2 { "Your private copy" }
                    if !game.earlier_ghost_house() && allowed(session,"game.deploy") {
                        Button { id:"game-deploy", label:"Try it yourself", disabled,
                            on_press:move |_| actions.start.call(Change::Deploy) }
                    }
                }
                p { class:"games-note", "Play a version before your players get it. Share the address only with your team." }
                if let Some(dev) = &game.development { PrivateCopy { place:dev.clone() } }
                for (i, build) in game.builds.iter().enumerate() {
                    div { key:"{build.revision}", class:"games-split games-version",
                        div {
                            strong { "Build {build.revision}"
                                if Some(build.revision) == serving { " · In use" }
                            }
                            p { class:"games-note",
                                if let Some(before) = game.builds.get(i+1) {
                                    if before.component != build.component { "New game code · " }
                                    else if before.candidate != build.candidate { "Game settings or content changed · " }
                                    else { "Same game · " }
                                }
                                Ago { at:build.deployed_at.clone() }
                            }
                        }
                        if allowed(session,"game.rollback") && serving.is_some() && Some(build.revision)!=serving {
                            Button { label:"Use this build", disabled, variant:ButtonVariant::Secondary,
                                on_press:{ let revision=build.revision; move |_| actions.start.call(Change::Rollback(revision)) } }
                        }
                    }
                }
            }
            Details { label:"Technical details", open:false,
                p { if game.pushed { "An author supplied this build." } else { "This build came from the template." } }
                CopyField { label:"Game key", value:game.key.clone(), compact:false }
                CopyField { label:"Build of your private copy", value:game.component.clone(), compact:false }
                if let Some(id) = &game.release_id { CopyField { label:"Latest publication", value:id.clone(), compact:false } }
                for place in game.live.iter().chain(&game.development) {
                    div { class:"games-version",
                        p { "Environment {place.environment} · Server version {place.revision}" }
                        CopyField { label:"Server ID", value:place.group_id.to_string(), compact:false }
                        if let Some(id) = &place.release_id {
                            CopyField { label:"Content version ID", value:id.clone(), compact:false }
                        }
                    }
                }
                for server in &game.servers {
                    div { class:"games-version",
                        p { "{server.phase} · Server version {server.revision}" }
                        CopyField { label:"Server of your private copy", value:server.instance.clone(), compact:false }
                        if let Some(component) = &server.component {
                            CopyField { label:"Running build", value:component.clone(), compact:false }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::model::tests::game;

    #[test]
    fn another_games_releases_do_not_number_a_first_publication() {
        let mut game = game();
        game.release_id = None;
        game.live = None;
        let releases = [json!({"generation":4,"release_id":"other"})];
        assert_eq!(history(&game, &[], &releases).next, None);
        assert_eq!(history(&game, &[], &[]).next, None);
    }

    #[test]
    fn separate_games_with_a_shared_prefix_and_unrelated_versions_stay_separate() {
        let mut game = game();
        game.key = "hill".into();
        game.release_id = Some("later".into());
        let drafts = vec![
            json!({"status":{"published":"old"},"changes":[{"key":"games:hill/map"},{"key":"games:hill/kit/red"}]}),
            json!({"status":{"published":"other"},"changes":[{"key":"games:hills/game"}]}),
        ];
        let releases = vec![
            json!({"generation":9,"release_id":"later"}),
            json!({"generation":8,"release_id":"other"}),
            json!({"generation":7,"release_id":"old"}),
        ];
        let h = history(&game, &drafts, &releases);
        assert_eq!(h.next, Some(10));
        assert_eq!(h.versions.len(), 2);
        assert_eq!(h.versions[1].changed, "kits, map");
        assert_eq!(h.versions[1].id, "old");
    }
}
