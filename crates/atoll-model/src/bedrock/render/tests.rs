//! Draw both outputs with the same camera. The Java adapter reads the baked
//! display transforms and sprites, never the source cubes or Bedrock UVs.
#![allow(clippy::unwrap_used)]

use serde_json::{Value, json};

use super::*;
use crate::{
    AssetHash, BakeProfile, ElementRotation, Model, Resolution, TextureSource, bake, bedrock,
    import_bbmodel, import_java_model,
    rig::{Motion, Rig},
};

fn hash(bytes: &[u8]) -> AssetHash {
    blake3::hash(bytes).to_hex().as_str().parse().unwrap()
}

fn java<'a>(model: &Model, images: &'a BTreeMap<AssetHash, Image>) -> Vec<Face<'a>> {
    let baked = bake(model, BakeProfile::Java26_4_1).unwrap();
    let rig = Rig::from_baked(&baked, |_| "atoll:test".parse().ok()).unwrap();
    let actor = if model.meta.model_format.as_deref() == Some("java_block") {
        Affine::trs([-0.5, 0., -0.5], [0.; 3], [1.; 3])
    } else {
        Affine::IDENTITY
    };
    let pose = rig.pose(actor, Motion::Rest).unwrap();
    let mut faces = vec![];
    for (node, world) in baked.nodes.iter().zip(pose.worlds()) {
        let Some(display) = &node.display else {
            continue;
        };
        for element in &display.elements {
            let rotate = |point: Point| {
                let Some(ElementRotation::Xyz {
                    origin,
                    x,
                    y,
                    z,
                    rescale,
                }) = element.rotation
                else {
                    return point;
                };
                let r = Affine::trs(origin, [x, y, z], [1.; 3]);
                let offset = std::array::from_fn(|i| {
                    let largest = r
                        .linear
                        .map(|row| row[i].abs())
                        .into_iter()
                        .fold(0., f64::max);
                    (point[i] - origin[i]) / if rescale { largest } else { 1. }
                });
                r.transform_point(offset)
            };
            for (&side, face) in &element.faces {
                let hash = &display.textures[&face.texture[1..]];
                let image = &images[hash];
                let width = f64::from(image.width) / 16.;
                let height = f64::from(image.height) / 16.;
                let [u, v, s, t] = face.uv;
                let uv = Uv {
                    uv: [u * width, v * height],
                    uv_size: [(s - u) * width, (t - v) * height],
                    uv_rotation: face.rotation,
                };
                faces.push(Face {
                    corners: corners(element.from, element.to, side).map(|p| {
                        let local = rotate(p).map(|v| (v - 8.) * display.compensation / 16.);
                        world.transform_point(local).map(|v| v * 16.)
                    }),
                    light: Some(element.light_emission),
                    uv,
                    image,
                });
            }
        }
    }
    faces
}

fn differences(a: &Image, b: &Image) -> usize {
    a.pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.pixels.as_chunks::<4>().0)
        .filter(|(p, q)| p != q)
        .count()
}

fn compare(model: &Model, bytes: &BTreeMap<AssetHash, Vec<u8>>, target: &Baked, scale: f64) {
    let images = bytes
        .iter()
        .map(|(key, data)| (key.clone(), Image::decode(data).unwrap()))
        .collect();
    let displays = java(model, &images);
    let mut atlas = Image::decode(&target.texture).unwrap();
    let faces = target.faces(&atlas).unwrap();
    let mut plain = Image::decode(&target.texture).unwrap();
    for alpha in plain.pixels.iter_mut().skip(3).step_by(4) {
        if *alpha != 0 {
            *alpha = 255;
        }
    }
    let unlit = target.faces(&plain).unwrap();
    let mut lit_pixels = 0;
    for pitch in [-31., 0., 27.] {
        for step in 0..8 {
            let yaw = f64::from(step) * 45.;
            let camera = view([pitch, yaw, 0.], [0.; 3], [1.; 3]);
            let draw = |faces: &[Face<'_>]| render(faces, 160, camera, Some(scale));
            let a = draw(&displays);
            let b = draw(&faces);
            let painted = a
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] != 0)
                .count();
            assert!(painted > 100, "empty comparison at {pitch}/{yaw}");
            let delta = differences(&a, &b);
            // Points on texel and silhouette boundaries can land either side
            // after display compensation. Never average away a bad angle.
            assert!(
                delta <= 4 + painted / 200,
                "{pitch}/{yaw} differs at {delta} of {painted} pixels"
            );
            lit_pixels += differences(&b, &draw(&unlit));
        }
    }
    assert!(lit_pixels > 0, "the glowing faces must be visible");
    // A mirrored texture is not enough to pass even if the silhouette agrees.
    for row in atlas.pixels.chunks_exact_mut(atlas.width as usize * 4) {
        row.as_chunks_mut::<4>().0.reverse();
    }
    let front = view([0., 180., 0.], [0.; 3], [1.; 3]);
    let draw = |faces: &[Face<'_>]| render(faces, 160, front, Some(scale));
    assert!(differences(&draw(&displays), &draw(&target.faces(&atlas).unwrap())) > 100);
}

fn fixture() -> (Model, BTreeMap<AssetHash, Vec<u8>>) {
    let mut source = json!({
        "meta":{"format_version":"5.0"},
        "resolution":{"width":32,"height":16},
        "textures":[{"path":"wood.png"},{"path":"lamp.png","uv_width":8,"uv_height":8}],
        "elements":[
            {"uuid":"arm","from":[-6,-4,-1],"to":[6,2,2],"origin":[1,2,-1],
             "rotation":[-18,27,13],"rescale":true,"inflate":0.2,"faces":{
                "north":{"texture":0,"uv":[32,0,0,16],"rotation":90},
                "south":{"texture":1,"uv":[1,1,7,5],"rotation":270},
                "up":{"texture":0,"uv":[0,8,20,1],"rotation":180},
                "down":{"texture":0,"uv":[2,1,26,10]},
                "east":{"texture":1,"uv":[2,8,5,0]},
                "west":{"texture":1,"uv":[2,0,8,8]}
            }},
            {"uuid":"lamp","from":[4,1,-3],"to":[7,5,1],"light_emission":15,
             "box_uv":true,"mirror_uv":true,"uv_offset":[1,1]},
            {"uuid":"hidden","from":[0,0,0],"to":[2,2,2],"faces":{"south":{"texture":1,"uv":[0,0,8,8]}}}
        ],
        "outliner":[{"uuid":"armature","name":"joint","origin":[-3,1,2],"rotation":[0,17,0],
            "children":[{"uuid":"hand","name":"joint","origin":[2,-1,1],"rotation":[5,0,-12],
            "children":["arm","lamp"]},{"uuid":"guide","name":"guide","visibility":false,"children":["hidden"]}]}],
        "animations":[{"name":"Swing / Lift","length":2,"loop":"hold","animators":{"hand":{
            "keyframes":[
                {"time":0,"channel":"rotation","interpolation":"step","data_points":[{"x":4,"y":3,"z":2}]},
                {"time":1,"channel":"rotation","data_points":[{"x":-90,"y":720,"z":5}]},
                {"time":0,"channel":"position","data_points":[{"x":6,"y":7,"z":8}]},
                {"time":0,"channel":"scale","interpolation":"catmullrom","data_points":[{"x":1,"y":2,"z":3}]}
            ]
        }}}]
    });
    for name in ["north", "south", "east", "west", "up", "down"] {
        source["elements"][1]["faces"][name] = json!({"texture":0});
    }
    let mut images = BTreeMap::new();
    let model = import_bbmodel(&serde_json::to_vec(&source).unwrap(), |source| {
        let TextureSource::Path(key) = source else {
            return None;
        };
        let (width, height) = if key == "wood.png" { (17, 9) } else { (7, 13) };
        let pixels = (0..width * height)
            .flat_map(|i| [i as u8, (i * 19) as u8, (i * 7) as u8, 255])
            .collect();
        let png = Image {
            width,
            height,
            pixels,
        }
        .encode()
        .unwrap();
        let digest = hash(&png);
        images.insert(digest.clone(), png);
        Some(digest)
    })
    .unwrap()
    .model;
    (model, images)
}

#[test]
fn mirrored_uvs_pivots_glow_and_rotation_match_java_from_24_angles() {
    let (model, images) = fixture();
    let target = bedrock::bake(&model, "lamp", &images).unwrap();
    assert!(target.warnings.is_empty(), "{:?}", target.warnings);
    assert!(target.emissive);
    assert_eq!(target, bedrock::bake(&model, "lamp", &images).unwrap());
    assert_eq!(
        target.geometry["minecraft:geometry"][0]["bones"][4]["cubes"],
        Value::Null
    );
    compare(&model, &images, &target, 7.1);
    let icon = Image::decode(&target.icon().unwrap()).unwrap();
    assert_eq!((icon.width, icon.height), (32, 32));
    assert!(icon.pixels.contains(&255));
}

#[test]
fn inventory_uses_the_authored_side_roll_scale_and_translation() {
    let png = Image {
        width: 1,
        height: 1,
        pixels: vec![255; 4],
    }
    .encode()
    .unwrap();
    let key = hash(&png);
    let model = import_java_model(
        br##"{"textures":{"a":"example:cloth"},"elements":[{"from":[4,6,7],"to":[12,10,9],
        "faces":{"north":{"texture":"#a"}}}]}"##,
        &BTreeMap::new(),
        |_| {
            Some((
                key.clone(),
                Resolution {
                    width: 1,
                    height: 1,
                },
            ))
        },
    )
    .unwrap()
    .model;
    let item = bedrock::bake(&model, "cloth", &[(key, png)].into()).unwrap();
    let icon = item
        .icon_transformed([0., 180., 90.], [2., 3., 0.], [1., 0.5, 1.])
        .unwrap();
    let image = Image::decode(&icon).unwrap();
    for (i, pixel) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        let visible = (18..22).contains(&(i % 32)) && (2..18).contains(&(i / 32));
        assert_eq!(pixel[3] != 0, visible, "pixel {i}");
    }
}

#[test]
fn ghost_house_project_and_java_item_keep_the_eyes_lit() {
    let mut textures = BTreeMap::new();
    let project = import_bbmodel(
        include_bytes!("../../../../atoll-game-sdk/examples/ghost-house/look/ghost.bbmodel"),
        |source| {
            let TextureSource::Embedded(bytes) = source else {
                return None;
            };
            let key = hash(bytes);
            textures.insert(key.clone(), bytes.to_vec());
            Some(key)
        },
    )
    .unwrap()
    .model;
    let item = import_java_model(
        include_bytes!("../../../../atoll-game-sdk/examples/ghost-house/look/models/ghost.json"),
        &BTreeMap::new(),
        |resource| {
            let name = resource.strip_prefix("ghost_house:item/")?;
            let texture = project
                .textures
                .iter()
                .find(|t| t.name.strip_suffix(".png") == Some(name))?;
            Some((texture.hash.clone()?, texture.size?))
        },
    )
    .unwrap()
    .model;
    assert_eq!(item.textures.len(), project.textures.len());
    let mut eyes = 0;
    for cube in project.bones.iter().flat_map(|bone| &bone.cubes) {
        if cube.name == "Eye" {
            eyes += 1;
            assert_eq!(cube.light_emission, 13);
        } else {
            assert_eq!(cube.light_emission, 3);
        }
    }
    assert_eq!(eyes, 2);
    let target = bedrock::bake(&project, "ghost", &textures).unwrap();
    assert!(target.emissive);
    assert_eq!(
        target.texture,
        bedrock::bake(&item, "ghost", &textures).unwrap().texture
    );
    // The hem extends ten units either side of the centre and sixteen down.
    // Keep the whole turn in frame without putting half-unit edges on pixel centres.
    compare(&item, &textures, &target, 3.73);
}

#[test]
fn clips_target_the_correct_side_of_the_rest_rotation_and_preserve_holds() {
    let (model, images) = fixture();
    let target = bedrock::bake(&model, "lamp", &images).unwrap();
    let name = &target.clips["Swing / Lift"];
    assert_eq!(name, "animation.atoll.lamp.a0");
    let clip = &target.animations["animations"][name];
    assert_eq!(clip["loop"], "hold_on_last_frame");
    let bones = &target.geometry["minecraft:geometry"][0]["bones"];
    assert_eq!(bones[2]["name"], "r1");
    assert_eq!(bones[2]["rotation"], json!([-5., 0., -12.]));
    assert_eq!(bones[3]["parent"], "r1");
    assert_eq!(bones[3]["pivot"], json!([-2., -1., 1.]));
    assert_eq!(clip["bones"]["r1"]["position"]["0"], json!([-6., 7., 8.]));
    let joint = &clip["bones"]["b1"];
    assert_eq!(joint["scale"]["0"]["lerp_mode"], "catmullrom");
    assert_eq!(joint["scale"]["0"]["post"], json!([1., 2., 3.]));
    assert_eq!(
        joint["rotation"]["1"],
        json!({"pre":[-4.,-3.,2.],"post":[90.,-720.,5.]})
    );
}

#[test]
fn rejects_broken_inputs_before_emitting_the_model() {
    let (mut model, images) = fixture();
    assert!(matches!(
        bedrock::bake(&model, "lamp", &BTreeMap::new()),
        Err(BakeError::MissingTexture { .. })
    ));
    assert!(bedrock::bake(&model, "../invalid", &images).is_err());
    let broken = images
        .keys()
        .map(|key| (key.clone(), vec![1, 2, 3]))
        .collect();
    assert!(bedrock::bake(&model, "lamp", &broken).is_err());
    model.bones[0].parent = Some(2);
    assert!(bedrock::bake(&model, "lamp", &images).is_err());
}
