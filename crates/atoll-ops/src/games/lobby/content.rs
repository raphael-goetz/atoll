//! Build ordinary editable Kraken entries. Locations come from the same
//! platform that supplies the baked terrain and the scene path.

use atoll_kraken::{
    ContentKey,
    builtin::{
        HOLOGRAM, HOLOGRAM_VERSION, NETWORK_SETTINGS, NPC, NPC_VERSION, SCENE, SCENE_VERSION,
        SOUND, SOUND_EMITTER, SOUND_EMITTER_VERSION, VERSION,
    },
};
use atoll_store::BlobId;
use atoll_types::{ApiError, ContentId, ErrorCode};
use atoll_world::MapMetadata;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    super::{Template, bundle, definition::content_id},
    Target,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Words {
    name: String,
    welcome: String,
    enter: String,
    back: String,
    instructions: [String; 3],
    questions: [Question; 4],
    graves: [Vec<String>; 5],
    title: String,
    occupied: String,
    empty: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    id: String,
    ask: String,
    answer: String,
}

fn text(line: &str) -> Value {
    json!({"packaged": line, "translations": {"en": line}})
}

fn invalid() -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        "Check the lobby template and its map markers",
    )
}

#[derive(Serialize)]
pub(super) struct Entry {
    pub(super) id: ContentId,
    pub(super) key: ContentKey,
    pub(super) schema: &'static str,
    pub(super) version: u32,
    pub(super) payload: Value,
}

impl Entry {
    pub(super) fn new(
        target: &Target,
        path: &str,
        schema: &'static str,
        version: u32,
        payload: Value,
    ) -> Result<Self, ApiError> {
        let key = format!("lobbies:{}/{path}", target.template)
            .to_ascii_lowercase()
            .parse::<ContentKey>()
            .map_err(|_| invalid())?;
        Ok(Self {
            id: content_id(&key),
            key,
            schema,
            version,
            payload,
        })
    }
}

fn dialogue(words: &Words, network: ContentId, route: &str) -> Vec<Value> {
    let gate = json!({
        "label": text(&words.enter),
        "action": {"kind":"transfer", "network":network, "route":route}
    });
    let mut replies = vec![gate.clone()];
    replies.extend(
        words
            .questions
            .iter()
            .map(|question| json!({"label":text(&question.ask), "next":question.id})),
    );
    let mut nodes = vec![json!({
        "id":"welcome", "text":text(&words.welcome), "choices":replies
    })];
    nodes.extend(words.questions.iter().map(|question| {
        json!({
            "id":question.id, "text":text(&question.answer),
            "choices":[gate, {"label":text(&words.back), "next":"welcome"}]
        })
    }));
    nodes
}

pub(super) fn entries(
    target: &Target,
    world: BlobId,
    publication: BlobId,
    map: &MapMetadata,
) -> Result<(ContentId, String, Vec<Entry>), ApiError> {
    let words: Words = bundle::data(Template::GhostHouse, "lobby.json")?;
    let marker = |name: &str| {
        map.markers
            .get(name)
            .map(|p| p.position.xyz)
            .ok_or_else(invalid)
    };
    let place = json!({"kind":"template", "template":target.template});
    let placement = |position: [f64; 3]| json!([{"place":place, "position":position}]);
    let locales = json!({"network_default":"en","required":[]});

    // A changed seed or runtime needs a different reviewed map. Keep that
    // distinction in the route even if both maps lead to the same group.
    let pin = publication.to_string();
    let route = format!("gate_{}", &pin[..32]);
    let settings = Entry::new(
        target,
        "settings",
        NETWORK_SETTINGS,
        VERSION,
        json!({"routes":{(route.clone()):target.destination}}),
    )?;
    let network = settings.id;
    let mut entries = vec![settings];
    entries.push(Entry::new(
        target,
        "caretaker",
        NPC,
        NPC_VERSION,
        json!({
            "locales":locales, "name":text(&words.name), "view_range":32, "follow_viewer":true,
            "placements":placement(marker("caretaker")?),
            "dialogue":dialogue(&words, network, &route),
        }),
    )?);

    let mut gate = marker("gate")?;
    // Every road arrival faces the gate. Keep the instructions below
    // the count, above the caretaker and visible even if the flight is off.
    gate[1] += 2.75;
    entries.push(Entry::new(
        target,
        "instructions",
        HOLOGRAM,
        HOLOGRAM_VERSION,
        json!({
            "locales":locales, "placements":placement(gate), "line_width":360,
            "lines":words.instructions.iter().map(|line|text(line)).collect::<Vec<_>>(),
        }),
    )?);
    gate[1] += 1.5;
    entries.push(Entry::new(
        target,
        "gate",
        HOLOGRAM,
        HOLOGRAM_VERSION,
        json!({
            "locales":locales, "placements":placement(gate), "line_width":300,
            "lines":[text(&words.title), text(&words.occupied)],
            "destination":{"network":network, "route":route, "empty":text(&words.empty)}
        }),
    )?);
    for (index, lines) in words.graves.iter().enumerate() {
        let key = format!("grave_{}", index + 1);
        let mut stone = map.objectives.get(&key).ok_or_else(invalid)?.position.xyz;
        // The cross on the third grave rises a block above its arms.
        stone[1] += if index == 2 { 2.25 } else { 1.75 };
        entries.push(Entry::new(
            target,
            &key,
            HOLOGRAM,
            HOLOGRAM_VERSION,
            json!({
                "locales":locales, "placements":placement(stone), "view_range":4,
                "line_width":300, "lines":lines.iter().map(|line|text(line)).collect::<Vec<_>>(),
            }),
        )?);
    }

    // game.scaffold already seeded these permanent sound IDs. Refer to the
    // author's release, including any edits, without importing another copy.
    let look = bundle::load(Template::GhostHouse)?;
    let sound = |key: &str| {
        look.entries
            .iter()
            .find(|e| e.schema == SOUND && e.key.as_str() == key)
            .map(|e| e.id)
            .ok_or_else(invalid)
    };
    let mut emit = |key: &str, mut payload: Value| -> Result<(), ApiError> {
        payload["place"] = place.clone();
        entries.push(Entry::new(
            target,
            key,
            SOUND_EMITTER,
            SOUND_EMITTER_VERSION,
            payload,
        )?);
        Ok(())
    };
    emit(
        "wind",
        json!({
            "sound":{"event":"minecraft:ambient.soul_sand_valley.loop", "duration_ticks":400},
            "area":{"kind":"everywhere"}, "interval_ticks":400, "volume":0.28, "pitch":0.85
        }),
    )?;
    emit(
        "crow",
        json!({
            "sound":{"event":"minecraft:entity.parrot.imitate.phantom", "duration_ticks":60},
            "area":{"kind":"everywhere"}, "volume":0.38, "pitch":0.65,
            "interval_ticks":500, "max_interval_ticks":1200, "delay_first":true
        }),
    )?;
    emit(
        "music_box",
        json!({
            "sound":sound("ghost_house:sound/music_box")?,
            "area":{"kind":"point", "position":[12.5,71.5,16.5], "radius":54},
            "volume":2.25, "interval_ticks":360, "max_interval_ticks":580
        }),
    )?;
    emit(
        "creak",
        json!({
            "sound":sound("ghost_house:sound/creak")?,
            "area":{"kind":"point", "position":marker("hut")?, "radius":18},
            "volume":0.75, "interval_ticks":150, "max_interval_ticks":400, "delay_first":true
        }),
    )?;
    emit(
        "thunder",
        json!({
            "sound":{"event":"minecraft:entity.lightning_bolt.thunder", "duration_ticks":160},
            "area":{"kind":"everywhere"}, "channel":"weather", "volume":0.13, "pitch":0.78,
            "interval_ticks":1400, "max_interval_ticks":2800, "delay_first":true
        }),
    )?;
    for (path, scene) in super::scenes::scenes(world, map)? {
        entries.push(Entry::new(target, path, SCENE, SCENE_VERSION, scene)?);
    }
    Ok((network, route, entries))
}
