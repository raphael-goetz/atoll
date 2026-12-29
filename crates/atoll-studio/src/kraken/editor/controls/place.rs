//! Where something stands: a server or a map, then the point in it. A list,
//! because one NPC can stand in several places. Each has the name of its
//! place.

use atoll_ui::{
    Button, ButtonVariant, Choice, ControlSize, Glyph, Modal, ModalKind, Select, TextField,
    TextKind,
};
use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Atlas, Rows, World, amount::number, at, problem};
use crate::kraken::{
    Cms,
    editor::{child, fields::Form},
};

/// The dimensions of the game. The field is empty for the usual world.
const WORLDS: &[(&str, &str)] = &[
    ("", "The usual world"),
    ("minecraft:overworld", "Overworld"),
    ("minecraft:the_nether", "The Nether"),
    ("minecraft:the_end", "The End"),
];

const DIRECTIONS: &[(&str, f64)] = &[
    ("South", 0.),
    ("West", 90.),
    ("North", 180.),
    ("East", -90.),
];

fn point(position: &Value) -> Option<String> {
    let [x, y, z] = position.as_array()?.as_slice() else {
        return None;
    };
    let round = |v: &Value| v.as_f64().map(|v| (v * 10.).round() / 10.);
    Some(format!("{}, {}, {}", round(x)?, round(y)?, round(z)?))
}

fn name(world: &World, placement: &Value) -> String {
    let place = world.place(&placement["place"]).unwrap_or_else(|| {
        if placement["place"]["kind"] == "map" {
            "A map".into()
        } else {
            "A server".into()
        }
    });
    match point(&placement["position"]) {
        Some(point) => format!("{place} at {point}"),
        None => place,
    }
}

/// The value of the choice, such as `template:tpl_…`.
pub(in crate::kraken) fn key(place: &Value) -> String {
    let Some(kind) = place["kind"].as_str() else {
        return String::new();
    };
    format!("{kind}:{}", place[kind].as_str().unwrap_or_default())
}

pub(in crate::kraken) fn place(key: &str) -> Option<Value> {
    let (kind, id) = key.split_once(':')?;
    Some(json!({"kind":kind,(kind):id}))
}

/// The same choices for the New dialog, before there is an editor.
pub(in crate::kraken) async fn everywhere(cms: Cms) -> Result<Vec<Choice>, atoll_types::ApiError> {
    super::load(cms, "atoll.sound_emitter", String::new())
        .await
        .map(|world| places(&world))
}

fn places(world: &World) -> Vec<Choice> {
    let mut seen = std::collections::BTreeSet::new();
    let mut options = world
        .servers
        .iter()
        // Two servers can run the same template. Both show what stands on it.
        .filter(|server| seen.insert(server.template.clone()))
        .map(|server| Choice::new(format!("template:{}", server.template), &server.name))
        .collect::<Vec<_>>();
    options.extend(
        world
            .maps
            .iter()
            .map(|map| Choice::new(format!("map:{}", map.id), format!("{} (map)", map.label))),
    );
    options
}

/// A place to start from. Standing on a full block is rarely wrong.
fn fresh(world: &World) -> Value {
    let place = places(world)
        .first()
        .and_then(|choice| place(&choice.id))
        .unwrap_or_else(|| json!({"kind":"template","template":""}));
    json!({"place":place,"world":null,"position":[0.5,64,0.5],"yaw":0})
}

/// `path` leads to a list of placements.
#[component]
pub(in crate::kraken::editor) fn PlaceList(
    form: Form,
    path: String,
    label: String,
    /// Whether the direction matters. It does not for what turns to a player.
    #[props(default = true)]
    facing: bool,
    /// How far above a clicked block it stands.
    #[props(default)]
    lift: f64,
) -> Element {
    let atlas = use_context::<Atlas>();
    let world = atlas.read();
    let rows = at(&form, &path).as_array().cloned().unwrap_or_default();
    let names = rows.iter().map(|row| name(&world, row)).collect::<Vec<_>>();
    let nowhere = !atlas.loading() && places(&world).is_empty();
    let row = {
        let (form, path) = (form.clone(), path.clone());
        use_callback(move |index: usize| {
            rsx! { PlaceField { form:form.clone(), path:format!("{path}/{index}"), facing, lift } }
        })
    };
    rsx! {
        section { class:"kr-stack", aria_label:"{label}",
            h4 { "{label}" }
            if rows.is_empty() {
                p { class:"ui-field-help",
                    if nowhere { "There is no server and no map here yet." } else { "Nowhere yet, so nobody sees it." }
                }
            }
            if !(rows.is_empty() && nowhere) {
                Rows { form:form.clone(), path:path.clone(), names, row, most:16,
                    add:if rows.is_empty() { "Choose a place" } else { "Another place" }, fresh:fresh(&world) }
            }
        }
    }
}

/// `path` leads to one placement.
#[component]
pub(in crate::kraken::editor) fn PlaceField(
    form: Form,
    path: String,
    #[props(default = true)] facing: bool,
    #[props(default)] lift: f64,
    /// A sound has no direction. Only a point source has a position.
    #[props(default)]
    sound: bool,
) -> Element {
    let cms = use_context::<Cms>();
    let mut body = form.body;
    let mut map = use_signal(|| false);
    let atlas = use_context::<Atlas>();
    let world = atlas.read();
    let value = at(&form, &path);
    let current = key(&value["place"]);
    let mut options = places(&world);
    if !options.iter().any(|choice| choice.id == current) {
        let words = if atlas.loading() {
            "Looking for places…"
        } else if current.ends_with(':') {
            "Choose a place"
        } else {
            "A place that is not here"
        };
        options.insert(0, Choice::new(&current, words));
    }
    let at_place = child(&path, "place");
    let has_point = !sound || value["area"]["kind"] == "point";
    let at_position = if sound {
        format!("{path}/area/position")
    } else {
        child(&path, "position")
    };
    let position = at(&form, &at_position);
    let at_yaw = child(&path, "yaw");
    let at_world = child(&path, "world");
    let world_problem = problem(&form, &at_world);
    let dimension = value["world"].as_str().unwrap_or_default().to_owned();
    let mut worlds = WORLDS
        .iter()
        .map(|(key, name)| Choice::new(*key, *name))
        .collect::<Vec<_>>();
    if sound {
        worlds[0] = Choice::new("", "Every world here");
    }
    if !WORLDS.iter().any(|(key, _)| *key == dimension) {
        worlds.push(Choice::new(
            &dimension,
            crate::kraken::names::words(&dimension),
        ));
    }
    let yaw = value["yaw"].as_f64().unwrap_or_default();
    let direction = DIRECTIONS
        .iter()
        .position(|(_, angle)| (angle - yaw).abs() < 0.01 || *angle == 180. && yaw == -180.);
    let can_look = ["map.list", "map.metadata", "tiles.status"]
        .iter()
        .all(|name| cms.session.catalog.read().iter().any(|op| op.name == *name));
    let id = form.id(&path);
    rsx! {
        div { class:"kr-stack",
            Select { id:form.id(&at_place), label:"Place", value:current, options, error:problem(&form,&at_place),
                on_select:{
                    let at_place = at_place.clone();
                    move |choice:String| if let Some(next) = place(&choice).filter(|_|!choice.ends_with(':')) {
                        body.write().set(&at_place,next);
                    }
                } }
            if has_point {
                div { class:"ce-point", role:"group", aria_label:"Point in the world, in blocks",
                    for (axis,letter) in ["X","Y","Z"].into_iter().enumerate() {
                        TextField { key:"{letter}", id:form.id(&format!("{at_position}/{axis}")), label:letter, kind:TextKind::Number,
                            value:position[axis].as_str().map_or_else(||position[axis].to_string(),str::to_owned),
                            on_edit:{
                                let at = format!("{at_position}/{axis}");
                                move |typed:String| {
                                    let value = typed.parse::<serde_json::Number>().map_or(Value::String(typed),Value::Number);
                                    body.write().set_row(&at,value);
                                }
                            } }
                    }
                }
                if let Some(words) = problem(&form,&at_position) { p { class:"ui-field-error", "{words}" } }
                if can_look {
                    Button { id:"{id}-map", label:"Choose on the map", icon:Glyph::Map, size:ControlSize::Small, variant:ButtonVariant::Neutral,
                        on_press:move |_| map.set(true) }
                }
            }
            if facing && !sound {
                Select { id:"{id}-direction", label:"Looks to the", value:direction.map_or_else(||"other".to_owned(),|i|i.to_string()),
                    options:DIRECTIONS.iter().enumerate().map(|(i,(name,_))|Choice::new(i.to_string(),*name))
                        .chain(direction.is_none().then(||Choice::new("other",format!("{yaw}°")))).collect::<Vec<_>>(),
                    error:problem(&form,&at_yaw),
                    on_select:{
                        let at_yaw = at_yaw.clone();
                        move |choice:String| if let Some((_,angle)) = choice.parse::<usize>().ok().and_then(|i|DIRECTIONS.get(i)) {
                            body.write().set(&at_yaw,number(*angle,true));
                        }
                    } }
            }
            details { class:"ui-disclosure", open:world_problem.is_some(),
                summary { if sound { "World" } else { "World and exact direction" } }
                div { class:"kr-stack",
                    Select { id:form.id(&at_world), label:"World", value:dimension.clone(), options:worlds, error:world_problem.clone(),
                        on_select:move |choice:String| body.write().set(&at_world,if choice.is_empty() { Value::Null } else { Value::String(choice) }) }
                    if !sound { TextField { id:form.id(&at_yaw), label:"Direction", unit:"degrees", kind:TextKind::Number,
                        hint:"0 is south, 90 is west, 180 is north, -90 is east.",
                        value:value["yaw"].as_str().map_or_else(||yaw.to_string(),str::to_owned),
                        on_edit:move |typed:String| {
                            let value = typed.parse::<serde_json::Number>().map_or(Value::String(typed),Value::Number);
                            body.write().set(&at_yaw,value);
                        } }
                    }
                }
            }
        }
        if map() && has_point {
            Modal { id:"{id}-choose", title:if sound {"Click where it plays"} else {"Click where it stands"}, kind:ModalKind::Explanation, on_dismiss:move |_|map.set(false),
                Picking { place:value["place"].clone(), dimension, on_pick:move |[x,y,z]:[i32;3]| {
                    // Stand in the middle, on top of the block.
                    let spot = json!([f64::from(x)+0.5,f64::from(y)+1.+lift,f64::from(z)+0.5]);
                    body.write().set(&at_position,spot);
                    map.set(false);
                } }
            }
        }
    }
}

/// A template pins a particular map revision. A map placement follows
/// the same branch as the picker.
async fn resolve(
    cms: Cms,
    server: super::Server,
) -> Result<(String, Option<String>), atoll_types::ApiError> {
    let found=(cms.session.client)().read::<Value>(
        "map.template.resolve",
        &json!({"network_id":cms.network,"template_id":server.template,"revision":server.revision}),
    ).await?.output;
    Ok((
        super::super::text(&found["map"]),
        found["revision"].as_str().map(str::to_owned),
    ))
}

#[component]
pub(in crate::kraken::editor) fn Overhead(place: Value) -> Element {
    let cms = use_context::<Cms>();
    let world = use_context::<Atlas>().read();
    let server = world
        .servers
        .into_iter()
        .find(|row| place["template"] == row.template.as_str());
    let may_resolve = cms
        .session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == "map.template.resolve");
    let pinned = use_resource(use_reactive!(|server, may_resolve| async move {
        let server = server.filter(|_| may_resolve)?;
        let (map, revision) = resolve(cms, server).await.ok()?;
        Some((map, revision?))
    }));
    let target = if let Some(map) = place["map"].as_str() {
        world
            .revisions
            .get(map)
            .map(|rev| (map.to_owned(), rev.clone()))
    } else if pinned.state().cloned() == UseResourceState::Ready {
        pinned().flatten()
    } else {
        None
    };
    rsx! {
        if let Some((map,revision))=target {
            crate::map_picture::MapPicture { map,revision,overhead:true }
        }
    }
}

/// Find the map behind the place, then show it.
#[component]
fn Picking(place: Value, dimension: String, on_pick: EventHandler<[i32; 3]>) -> Element {
    let cms = use_context::<Cms>();
    let atlas = use_context::<Atlas>();
    let target = use_resource(use_reactive!(|place| async move {
        if place["kind"] == "map" {
            return Ok((super::super::text(&place["map"]), None));
        }
        let world = atlas.read();
        let server = world
            .servers
            .iter()
            .find(|server| place["template"] == server.template.as_str())
            .cloned()
            .unwrap_or_default();
        resolve(cms, server).await
    }));
    match target.read().as_ref() {
        None => rsx! { p { role:"status", "Looking for the map…" } },
        Some(Ok((map, revision))) => rsx! {
            crate::maps::PickBlock { map:map.clone(), revision:revision.clone(),
                dimension:Some(dimension).filter(|name|!name.is_empty()), on_pick }
        },
        Some(Err(_)) => rsx! {
            p { "Studio has no map of this place. Stand there in the game and press F3 to read the three numbers." }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> World {
        World {
            servers: vec![
                super::super::Server {
                    id: "grp_1".into(),
                    name: "Lobby".into(),
                    template: "tpl_1".into(),
                    ..Default::default()
                },
                super::super::Server {
                    id: "grp_2".into(),
                    name: "Second lobby".into(),
                    template: "tpl_1".into(),
                    ..Default::default()
                },
            ],
            maps: vec![Choice::new("map_1", "Sky Steps")],
            ..Default::default()
        }
    }

    #[test]
    fn places_have_names_and_a_new_one_starts_in_the_lobby() {
        let world = world();
        let options = places(&world);
        assert_eq!(options.len(), 2);
        let first = fresh(&world);
        assert_eq!(
            first["place"],
            json!({"kind":"template","template":"tpl_1"})
        );
        assert_eq!(name(&world, &first), "Lobby at 0.5, 64, 0.5");
        let map = place(&options[1].id).unwrap();
        assert_eq!(map, json!({"kind":"map","map":"map_1"}));
        assert_eq!(key(&map), options[1].id);
        assert_eq!(
            name(&world, &json!({"place":map,"position":[1,2.25,-3]})),
            "Sky Steps at 1, 2.3, -3"
        );
    }
}
