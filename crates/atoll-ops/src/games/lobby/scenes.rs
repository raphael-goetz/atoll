//! Two editable scene timelines. Only the draft knows which window, items
//! and camera path belong to this house. The server sees ordinary tracks.

use atoll_store::BlobId;
use atoll_types::{ApiError, ContentId, ErrorCode};
use atoll_world::{MapMetadata, RegionShape};
use serde_json::{Value, json};

use super::super::definition::content_id;

fn invalid() -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        "Check the lobby camera path, window and game assets",
    )
}

// The published game already owns these items and sounds. Use the same
// permanent IDs even when the owner has edited their appearance or volume.
fn asset(key: &str) -> Result<ContentId, ApiError> {
    Ok(content_id(&key.parse().map_err(|_| invalid())?))
}

fn camera(map: &MapMetadata, eyes: [f64; 3]) -> Result<Vec<Value>, ApiError> {
    let path = map
        .paths
        .get("lobby_camera")
        .filter(|p| p.len() == 8)
        .ok_or_else(invalid)?;
    let mut gate = map.markers.get("gate").ok_or_else(invalid)?.position.xyz;
    gate[1] += 3.;
    // Look up from the gate to the lit room as the flight clears the wall.
    // Stay on the same side of the yaw seam for the entire sweep.
    let mut poses = Vec::with_capacity(path.len());
    for (second, point) in path.iter().enumerate() {
        let [x, y, z] = point.xyz;
        let [tx, ty, tz] = if second < 2 { gate } else { eyes };
        let (dx, dy, dz) = (tx - x, ty - y, tz - z);
        let yaw = 180. + dx.atan2(-dz).to_degrees();
        let pitch = (-dy).atan2(dx.hypot(dz)).to_degrees();
        poses.push(json!({"tick":second * 20,
            "value":{"position":point.xyz, "yaw":yaw, "pitch":pitch}}));
    }
    Ok(poses)
}

pub(super) fn scenes(
    world: BlobId,
    metadata: &MapMetadata,
) -> Result<Vec<(&'static str, Value)>, ApiError> {
    let window = metadata.regions.get("window").ok_or_else(invalid)?;
    let RegionShape::Cuboid { bounds } = &window.shape else {
        return Err(invalid());
    };
    let [x, y, _] = bounds.min.map(f64::from);
    let [right, top, z] = bounds.max.map(f64::from);
    let (width, height) = (right - x + 1., top - y + 1.);
    let eyes = [x + width / 2., y + 1.62, z + 1.4];
    // A black shutter covers the outside of the glass, just clear of its
    // surface. Withdrawing it reveals the original baked light immediately.
    let shutter = json!({
        "kind":"block", "block":"minecraft:black_concrete", "brightness":0,
        "position":[x - 0.005, y - 0.005, z + 1.005],
        "scale":[width + 0.01, height + 0.01, 0.01]
    });
    let shroud = asset("ghost_house:ghost")?;
    let gaze = asset("ghost_house:eyes")?;
    let figure = |yaw: f32, pitch: f32, watching: bool| {
        // Match the head transform and scale of the figure inside the house.
        let layer = |item: ContentId, brightness: u8| {
            json!({
                "kind":"item", "item":item, "position":eyes,
                "scale":0.625, "yaw":yaw, "pitch":pitch, "head":true, "brightness":brightness
            })
        };
        let mut pieces = vec![layer(shroud, 3)];
        if watching {
            pieces.push(layer(gaze, 15));
        }
        pieces
    };
    let flight = json!({
        "duration_ticks":140, "cancellation":"skippable", "origin":[0,0,0],
        "starts":{"map_revision":world,"arrival":"once"},
        "tracks":[
            {"kind":"camera","cues":camera(metadata, eyes)?},
            {"kind":"sound","cues":[
                {"tick":0,"value":asset("ghost_house:sound/heart_far")?},
                {"tick":72,"value":asset("ghost_house:sound/heart_near")?},
                {"tick":110,"value":asset("ghost_house:sound/whisper")?}
            ]},
            {"kind":"display","cues":[
                {"tick":112,"value":figure(55., 12., false)},
                {"tick":126,"value":figure(18., 0., true)}
            ]}
        ]
    });
    let haunting = json!({
        "duration_ticks":100, "cancellation":"skippable", "origin":[0,0,0],
        "starts":{"map_revision":world,"interval":{"min_ticks":1200,"max_ticks":2400}},
        "tracks":[
            {"kind":"display","cues":[
                {"tick":0,"value":[shutter]},
                {"tick":60,"value":figure(22., 10., true)}
            ]},
            {"kind":"sound","cues":[
                {"tick":51,"value":asset("ghost_house:sound/breath")?}
            ]}
        ]
    });
    Ok(vec![("arrival", flight), ("window", haunting)])
}

#[cfg(test)]
mod tests {
    use atoll_content::{CancellationPolicy, Scene, SceneArrival, SceneDisplay, Track};
    use atoll_world::manor::forecourt;

    use super::super::super::{Template, bundle};
    use super::*;

    #[test]
    fn forecourt_scenes_use_the_published_game_and_every_camera_point()
    -> Result<(), Box<dyn std::error::Error>> {
        let map = forecourt(17).metadata;
        let world = BlobId::digest(b"forecourt");
        let look = bundle::load(Template::GhostHouse)?;
        let entries = scenes(world, &map)?;
        let mut checked = Vec::new();
        for (key, payload) in entries {
            let scene: Scene = serde_json::from_value(payload)?;
            let (deps, problems) = scene.analyze();
            assert!(problems.is_empty(), "{problems:?}");
            for reference in deps.references {
                assert!(
                    look.entries
                        .iter()
                        .any(|entry| entry.id == reference.target)
                );
            }
            assert_eq!(scene.origin, Some([0.; 3]));
            assert_eq!(scene.cancellation, CancellationPolicy::Skippable);
            let start = scene.starts.ok_or("missing starts")?;
            assert_eq!(start.map_revision, Some(world.to_string().parse()?));
            match key {
                "arrival" => {
                    assert_eq!(start.arrival, Some(SceneArrival::Once));
                    assert_eq!(scene.duration_ticks, 140);
                    let Track::Camera { cues } = &scene.tracks[0] else {
                        return Err("missing flight".into());
                    };
                    assert_eq!(cues.len(), 8);
                    for (second, (cue, point)) in
                        cues.iter().zip(&map.paths["lobby_camera"]).enumerate()
                    {
                        assert_eq!(cue.tick as usize, second * 20);
                        assert_eq!(cue.value.position, point.xyz.map(|v| v as f32));
                    }
                    assert!((cues[7].value.yaw - 180.).abs() < 0.01);
                }
                "window" => {
                    let delay = start.interval.ok_or("missing interval")?;
                    assert_eq!((delay.min_ticks, delay.max_ticks), (1200, 2400));
                    let Track::Display { cues } = &scene.tracks[0] else {
                        return Err("missing shutter".into());
                    };
                    assert_eq!(cues.len(), 2);
                    assert_eq!(cues[0].tick, 0);
                    assert!(matches!(
                        cues[0].value.as_slice(),
                        [SceneDisplay::Block {
                            brightness: Some(0),
                            ..
                        }]
                    ));
                    assert_eq!(cues[1].tick, 60);
                    assert_eq!(scene.duration_ticks - cues[1].tick, 40);
                    assert!(matches!(
                        cues[1].value.as_slice(),
                        [
                            SceneDisplay::Item { .. },
                            SceneDisplay::Item {
                                brightness: Some(15),
                                ..
                            }
                        ]
                    ));
                }
                _ => return Err("unexpected lobby timeline".into()),
            }
            checked.push(key);
        }
        assert_eq!(checked, ["arrival", "window"]);
        Ok(())
    }

    #[test]
    fn missing_path_does_not_create_a_partial_flight() {
        let mut map = forecourt(17).metadata;
        map.paths.remove("lobby_camera");
        assert!(scenes(BlobId::digest(b"forecourt"), &map).is_err());
    }
}
