//! Start an ordinary marker edit with the name and kind supplied by a game.
use std::rc::Rc;

use atoll_types::game::{MAX_PLACES, PlaceKind, PlaceRequirement, check_places};
use atoll_ui::{Button, Choice, ControlSize, Glyph, Select, Tag, TagTone};
use dioxus::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};

use super::model::{Draft, Kind, Layers, Position};
use crate::{instances::read, workspace::Session};

#[derive(Deserialize)]
struct Game {
    template: String,
    title: String,
    #[serde(default)]
    places: Vec<PlaceRequirement>,
}

fn next(
    rule: &PlaceRequirement,
    map: &Value,
    dimension: &str,
    picked: Option<[i32; 3]>,
) -> Option<Draft> {
    let kind = match rule.kind {
        PlaceKind::Marker => Kind::Marker,
        PlaceKind::Spawn => Kind::Spawn,
        PlaceKind::Objective => Kind::Objective,
    };
    let mut draft = Draft::new(kind, dimension.into(), picked);
    draft.id = rule.next_name(map)?;
    match rule.kind {
        PlaceKind::Marker => draft.title = draft.id.replace('_', " "),
        PlaceKind::Spawn => (),
        PlaceKind::Objective => {
            draft.title.clone_from(&rule.name);
            if rule.paired {
                draft.stand = Some("south".into());
            }
        }
    }
    Some(draft)
}

// A previously saved block may be missing only its standing marker. Offer
// the same side picker without moving the block or losing its custom fields.
fn unpaired(rule: &PlaceRequirement, map: &Value) -> Option<Draft> {
    if !rule.paired {
        return None;
    }
    let prefix = format!("{}_", rule.name);
    let (id, item) = map["objectives"].as_object()?.iter().find(|(id, item)| {
        id.starts_with(&prefix) && item["kind"] == rule.name && map["markers"].get(*id).is_none()
    })?;
    let point = Position::deserialize(&item["position"]).ok()?;
    let mut draft = Draft::new(Kind::Objective, point.dimension, None);
    draft.existing = true;
    draft.id.clone_from(id);
    draft.title.clone_from(&rule.name);
    draft.xyz = point.xyz.map(|n| n.to_string());
    draft.stand = Some("south".into());
    Some(draft)
}

#[component]
pub(super) fn Places(
    dimension: String,
    picked: Option<[i32; 3]>,
    original: Rc<Value>,
    layers: Signal<Layers>,
    hidden: bool,
    on_add: EventHandler<Draft>,
    on_limit: EventHandler<u32>,
) -> Element {
    let session = use_context::<Session>();
    let mut selected = use_signal(String::new);
    let mut catalog = use_resource(move || async move {
        read::<Vec<Game>>(&(session.client)(), "game.template.list", &json!({})).await
    });
    if hidden {
        return rsx! {};
    }
    let games = catalog.read();
    let games = match &*games {
        Some(Ok(list)) => list,
        Some(Err(_)) => {
            return rsx! {
                Button { label:"Retry loading places for a game",size:ControlSize::Small,on_press:move |_| catalog.restart() }
            };
        }
        None => return rsx! {},
    };
    let options = std::iter::once(Choice::new("", "Choose a template"))
        .chain(
            games
                .iter()
                .filter(|g| !g.places.is_empty())
                .map(|g| Choice::new(&g.template, &g.title)),
        )
        .collect::<Vec<_>>();
    if options.len() == 1 {
        return rsx! {};
    }
    rsx! {
        Select { id:"map-game-places", label:"Places for a game", options, value:selected(),
            on_select:move |game| selected.set(game) }
        if let Some(game) = games.iter().find(|g| g.template == selected()) {
            Checklist { places:game.places.clone(), dimension, picked, original, layers, on_add }
            if let Some(players) = layers.read().players {
                {
                    let starts = layers.read().spawns.values().filter(|s| s.team.is_none() && matches!(s.purpose.as_str(),"start"|"player")).take(MAX_PLACES as usize).count() as u32;
                    let limits = (players.min..=starts).chain((players.max > starts).then_some(players.max))
                        .map(|n| Choice::new(n.to_string(),n.to_string())).collect::<Vec<_>>();
                    rsx! {
                        Select { id:"map-game-limit",label:"Maximum players on this map",value:players.max.to_string(),options:limits,
                            on_select:move |value:String| if let Ok(n) = value.parse() { on_limit.call(n) } }
                        p { class:"ui-field-help", "Each player needs a separate start. This limit applies to the whole map." }
                    }
                }
            }
        }
    }
}

#[component]
fn Checklist(
    places: Vec<PlaceRequirement>,
    dimension: String,
    picked: Option<[i32; 3]>,
    original: Rc<Value>,
    layers: Signal<Layers>,
    on_add: EventHandler<Draft>,
) -> Element {
    let map = super::merged_metadata(&original, &layers.read());
    let status = check_places(&places, &map);
    rsx! {
        p { class:"ui-field-help", role:"status",
            match status {
                Ok(()) => "Places complete. Save the revision before choosing this map in Games.".to_owned(),
                Err(error) => error.to_string(),
            }
        }
        ul { class:"map-entries", aria_label:"Game places",
            for rule in &places {
                {
                    let count = rule.count(&map);
                    let ready = (rule.min..=rule.max).contains(&count);
                    let target = if rule.min == 0 { format!("Optional, up to {}", rule.max) }
                        else { format!("{}–{} needed",rule.min,rule.max) };
                    let draft = next(rule, &map, &dimension, picked);
                    rsx! {
                        li { key:"{rule.name}",
                            div { class:"ui-row",
                                Tag { label:"{count} · {target}", tone:if ready { TagTone::Green } else { TagTone::Amber } }
                                if let Some(draft) = draft && count < rule.max {
                                    Button { label:"Add {rule.label}",size:ControlSize::Small, icon:Glyph::Plus,
                                        on_press:move |_| on_add.call(draft.clone()) }
                                } else {
                                    span { "{rule.label}" }
                                }
                                if let Some(pair) = unpaired(rule,&map) {
                                    Button { label:"Add standing marker for {pair.id}", size:ControlSize::Small,
                                        on_press:move |_| on_add.call(pair.clone()) }
                                }
                            }
                            p { class:"ui-field-help", "{rule.description}" }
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
    use crate::maps::markers::{changes, input, model::Metadata};
    use atoll_ops::games::Template;

    const WORLD: &str = "minecraft:overworld";

    #[component]
    fn ChecklistFixture(original: Value, edits: Layers) -> Element {
        let layers = use_signal(|| edits);
        rsx! {
            Checklist { places:Template::GhostHouse.map_places(), dimension:WORLD.to_owned(),
                picked:None, original:Rc::new(original), layers, on_add:move |_| {} }
        }
    }

    #[test]
    fn the_checklist_stages_a_complete_minimal_house_without_typing_an_id() {
        let rules = Template::GhostHouse.map_places();
        let data = json!(atoll_world::MapMetadata::default());
        let source = Metadata::deserialize(&data).unwrap();
        let mut layers = source.layers.clone();
        let mut position = 0;
        for rule in &rules {
            for number in 1..=rule.min {
                let draft = next(rule, &json!(layers), WORLD, Some([position, 64, 5])).unwrap();
                assert_eq!(draft.id, format!("{}_{number}", rule.name));
                draft.stage(&source, &mut layers).unwrap();
                assert_eq!(rule.count(&json!(layers)), number);
                position += 1;
            }
        }
        let lock = &layers.objectives["lock_1"];
        let [x, y, z] = lock.position.xyz;
        assert_eq!(lock.kind, "lock");
        assert_eq!(
            layers.markers["lock_1"].position.xyz,
            [x + 0.5, y - 1., z + 1.5]
        );
        assert_eq!(layers.spawns["haunted_1"].position.xyz, [0.5, 65., 5.5]);
        layers.players.as_mut().unwrap().max = 7;
        let selection = crate::maps::Selection {
            map: "home".into(),
            branch: "main".into(),
            revision: "a".repeat(64),
        };
        let output = input(&selection, &data, &layers);
        let checked: atoll_world::MapMetadata =
            serde_json::from_value(output["metadata"].clone()).unwrap();
        checked.validate().unwrap();
        assert_eq!(checked.players.max, 7);
        check_places(&rules, &output["metadata"]).unwrap();
        let lock = rules.iter().find(|r| r.name == "lock").unwrap();
        layers.markers.remove("lock_1");
        let repair = unpaired(lock, &json!(layers)).unwrap();
        assert_eq!(repair.id, "lock_1");
        repair.stage(&source, &mut layers).unwrap();
        assert!(unpaired(lock, &json!(layers)).is_none());
        let summary = changes(&source.layers, &layers);
        for expected in [
            "Add objective lock_1",
            "Add marker lock_1",
            "Allow up to 7 players",
        ] {
            assert!(summary.iter().any(|change| change == expected));
        }
        let html = dioxus::ssr::render_element(rsx! {
            ChecklistFixture { original:data.clone(), edits:layers.clone() }
        });
        for part in [
            "Places complete",
            "12–32 needed",
            "Add key block",
            "Add lamp",
            "Add ghost start",
        ] {
            assert!(html.contains(part), "{part}");
        }

        // The starts are neutral, but an unused team still makes this
        // otherwise complete map unsuitable. Teams live outside Layers.
        let mut with_team = data;
        with_team["teams"]["red"] = json!({"label":"Red", "capacity":1});
        let html = dioxus::ssr::render_element(rsx! {
            ChecklistFixture { original:with_team, edits:layers }
        });
        assert!(html.contains("team") && !html.contains("Places complete"));
    }

    #[test]
    fn moving_a_light_keeps_its_custom_block_and_fills_gaps_in_the_numbers() {
        let lamp = Template::GhostHouse
            .map_places()
            .into_iter()
            .find(|r| r.name == "lamp")
            .unwrap();
        let mut data = json!(atoll_world::MapMetadata::default());
        let on = json!({"type":"text","value":"minecraft:glowstone"});
        for index in [1, 3] {
            data["objectives"][format!("lamp_{index}")] = json!({
                "kind":"lamp", "position":{"dimension":WORLD,"xyz":[index,64,0]},
                "fields":{"on":on},"team":null
            });
        }
        let source = Metadata::deserialize(&data).unwrap();
        let mut layers = source.layers.clone();
        let mut draft = layers.edit(Kind::Objective, "lamp_1").unwrap();
        draft.pick([4, 64, 0], false);
        draft.stage(&source, &mut layers).unwrap();
        assert_eq!(layers.objectives["lamp_1"].extra["fields"]["on"], on);
        let more = next(&lamp, &json!(layers), WORLD, Some([2, 64, 0])).unwrap();
        assert_eq!(more.id, "lamp_2");
        more.stage(&source, &mut layers).unwrap();
        assert!(more.stage(&source, &mut layers).is_err());
        assert_eq!(lamp.count(&json!(layers)), 3);
    }
}
