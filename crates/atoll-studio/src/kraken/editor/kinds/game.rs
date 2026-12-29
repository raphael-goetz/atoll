//! Content can outlive a game. Check that the owner still exists before
//! offering its settings, including when a person followed an old bookmark.

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Kind, no_check, no_name};
use crate::{
    Route,
    kraken::{Cms, names::game_path},
};

pub(super) const KIND: Kind = Kind {
    schema: "atoll.game",
    page: |page| rsx! { Rules {entry_key:page.saved.key} },
    check: no_check,
    name: no_name,
    shown: &[],
    more: &[],
    technical: &[
        "/component",
        "/pack",
        "/models",
        "/map",
        "/players",
        "/teams",
        "/initial_phase",
        "/phases",
        "/events",
        "/settings_schema",
        "/settings",
        "/dependencies",
        "/loot_tables",
    ],
};

#[component]
fn Rules(entry_key: String) -> Element {
    let cms = use_context::<Cms>();
    let allowed = use_memo(move || crate::games::available(&cms.session.catalog.read()));
    let key =
        game_path(&entry_key).and_then(|(key, path)| (path == "game").then(|| key.to_owned()));
    let game = use_resource(use_reactive((&key,), move |(key,)| async move {
        if !allowed() {
            return None;
        }
        let key = key?;
        let game = crate::instances::read::<Value>(
            &(cms.session.client)(),
            "game.get",
            &json!({"key":key}),
        )
        .await
        .ok()?;
        Some((
            Route::game_tab(cms.network, &key, "rules"),
            game["name"].as_str().unwrap_or("this game").to_owned(),
        ))
    }));
    rsx! {
        section {class:"kr-stack",aria_label:"Game rules",
            h3 {"Game rules"}
            if !allowed(){
                p {"Ask a network administrator for access to Games to change the rules."}
            }else{
                match game.read().as_ref(){
                    Some(Some((route,name)))=>rsx!{
                        p {"Change the rules on the game’s page. You can try them there before players join."}
                        Link {id:"kr-game-rules",to:route.clone(),"Open rules for {name}"}
                    },
                    Some(None)=>rsx!{
                        p {"Studio couldn’t open a game for this entry. You can still inspect it in technical details."}
                        Link {to:Route::games(Some(cms.network),None),"Open Games"}
                    },
                    None=>rsx!{p {role:"status","Looking for the game…"}},
                }
            }
        }
    }
}
