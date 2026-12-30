//! A starting layout for the lobby. A published version can have a private
//! test server, a closed address, or a player server in another environment.
use atoll_types::{ApiError, GroupId};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{new_slot, title, words};
use crate::{
    instances::read,
    kraken::{Cms, editor::settle},
};

#[derive(Deserialize)]
struct Row {
    key: String,
    published: bool,
}

#[derive(Deserialize)]
struct Details {
    name: String,
    template: String,
    live: Option<Deployment>,
}

#[derive(Deserialize)]
struct Deployment {
    group_id: GroupId,
    host: Option<String>,
    environment: String,
}

#[derive(Clone, PartialEq)]
pub(in crate::kraken) struct Game {
    name: String,
    group: GroupId,
    material: &'static str,
}

impl Details {
    fn open(self, environment: &str) -> Option<Game> {
        let room = self.live?;
        if room.host.is_none() || room.environment != environment {
            return None;
        }
        let material = match self.template.as_str() {
            "capture" => "red_banner",
            "ghost-house" => "lantern",
            "parkour" => "leather_boots",
            "ring" => "slime_ball",
            _ => "paper",
        };
        Some(Game {
            name: self.name,
            group: room.group_id,
            material,
        })
    }
}

/// Read all the destinations before offering the shortcut. A partial list
/// would silently leave a game out of the menu.
pub(in crate::kraken) async fn load(cms: Cms) -> Result<Vec<Game>, ApiError> {
    let client = &(cms.session.client)();
    let rows = read::<Vec<Row>>(client, "game.list", &json!({})).await?;
    let mut reads = stream::iter(rows.into_iter().filter(|row| row.published))
        .map(
            |row| async move { read::<Details>(client, "game.get", &json!({"key":row.key})).await },
        )
        .buffer_unordered(2);
    let mut games = Vec::new();
    let environment = cms.environment();
    while let Some(details) = reads.next().await {
        if let Some(game) = details?.open(&environment) {
            games.push(game);
        }
    }
    games.sort_by_cached_key(|game| (game.name.to_lowercase(), game.group));
    Ok(games)
}

pub(in crate::kraken) fn available(games: &[Game]) -> bool {
    games.len() >= 2
}

pub(in crate::kraken) fn seed(name: &str, games: &[Game]) -> Vec<(&'static str, Value)> {
    let document = json!({"locales":{"network_default":"en","required":["en"]}});
    let mut pages = Vec::new();
    // On a full six-row page the server cannot add a row for navigation.
    // Leave room at the end for both arrows on a multi-page menu.
    let spare = if games.len() > 54 { 2 } else { 0 };
    for (p, games) in games.chunks(54 - spare).enumerate() {
        let rows = (games.len() + spare).div_ceil(9).max(3);
        let mut slots = Vec::new();
        for (i, game) in games.iter().enumerate() {
            let at = if games.len() <= 4 {
                // Spread small groups across the middle row.
                13 + 2 * i + 1 - games.len()
            } else {
                (rows * 9 - spare - games.len()) / 2 + i
            };
            let item = settle::icon(game.material, &game.name);
            let mut slot = new_slot(&document, at, &item, &game.name);
            let mut action = json!({"kind":"transfer"});
            for (field, value) in settle::server(&game.group.to_string()) {
                action[field] = value;
            }
            slot["action"] = action;
            slots.push(slot);
        }
        let heading = if p == 0 {
            name.to_owned()
        } else {
            format!("{} · {name}", p + 1)
        };
        pages.push(json!({"title":words::fresh(&document,&title(&heading)),
            "rows":rows,"background":null,"slots":slots}));
    }
    vec![
        ("/pages", Value::Array(pages)),
        (
            "/opened_by",
            json!([settle::icon("compass", "Game compass")]),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details() -> Details {
        Details {
            name: "Sky <high>".into(),
            template: "parkour".into(),
            live: Some(Deployment {
                group_id: GroupId::generate(),
                host: Some("play.localhost".into()),
                environment: "dev".into(),
            }),
        }
    }

    #[test]
    fn only_a_player_address_in_this_environment_counts() {
        let mut private = details();
        private.live = None;
        assert!(private.open("dev").is_none());
        let mut closed = details();
        closed.live.as_mut().unwrap().host = None;
        assert!(closed.open("dev").is_none());
        assert!(details().open("live").is_none());
        let game = details().open("dev").unwrap();
        assert!(!available(std::slice::from_ref(&game)));
        assert!(available(&[game.clone(), game]));
    }

    #[test]
    fn players_can_reach_every_game_when_the_first_page_is_full() {
        let games = (0..55)
            .map(|_| details().open("dev").unwrap())
            .collect::<Vec<_>>();
        let single = seed("Play", &games[..54]);
        assert_eq!(single[0].1[0]["slots"][53]["index"], 53);
        let seed = seed("Play", &games);
        let pages = &seed[0].1;
        assert_eq!(pages[0]["rows"], 6);
        assert_eq!(pages[0]["slots"][51]["index"], 51);
        assert_eq!(super::super::arrows(&pages[0], 0, 2).next, Some(53));
        assert_eq!(super::super::arrows(&pages[1], 1, 2).previous, Some(18));
        assert_eq!(pages[1]["rows"], 3);
        let last = &pages[1]["slots"][2];
        assert_eq!(last["index"], 15);
        assert_eq!(last["label"]["packaged"], r"Sky \<high\>");
        assert_eq!(last["item"], settle::icon("leather_boots", "Sky <high>"));
        assert_eq!(
            last["action"]["network"],
            format!("server:{}", games[54].group)
        );
        assert_eq!(seed[1].1[0], settle::icon("compass", "Game compass"));
    }
}
