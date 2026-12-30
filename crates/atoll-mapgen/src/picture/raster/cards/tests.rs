use super::*;
use crate::wire::{Face, Material, TERRAIN, Vertex};
use atoll_store::BlobId;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

const GRID: [i32; 2] = [-900_000, 810_000];
const LOW: [f64; 3] = [-28_800_000., 0., 25_920_000.];
const HIGH: [f64; 3] = [-28_799_999., 1., 25_920_001.];

fn floor(y: f32) -> Face {
    Face {
        material: 0,
        placement: TERRAIN,
        vertices: [[0., 0.], [0., 1.], [1., 1.], [1., 0.]].map(|[x, z]| Vertex {
            position: [x, y, z],
            uv: [x, z],
            tint: [255; 3],
            light: 0xf0,
        }),
    }
}

#[test]
fn cards_use_sprite_texels_with_north_up_and_transparent_margins() -> TestResult {
    let path = "assets/test/textures/block/compass.png";
    let colors = [
        [212, 0, 0, 255],
        [0, 200, 0, 255],
        [0, 0, 150, 255],
        [180, 90, 0, 255],
    ];
    let png = encode_png(2, 2, png::ColorType::Rgba, colors.as_flattened())?;
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(path, SimpleFileOptions::DEFAULT)?;
    zip.write_all(&png)?;
    let jar = zip.finish()?.into_inner();
    let mut resources = Resources::new(Some(&jar), None, None)?;
    let mut hash = blake3::Hasher::new();
    hash.update(blake3::hash(&png).as_bytes());
    hash.update(&[1]);
    hash.update(path.as_bytes());
    let mut detail = Detail {
        grid: GRID,
        materials: vec![Material {
            id: BlobId::digest(hash.finalize().as_bytes()),
            vanilla_path: Some(path.into()),
            rect: [0; 4],
            average: [0; 4],
        }],
        passes: [vec![floor(1.)], vec![], vec![]],
        ..Default::default()
    };
    let mut cards = Cards::new(LOW, HIGH);
    cards.draw(&detail, &mut resources)?;
    let [overhead, angled] = cards.png()?;
    let overhead = image::load_from_memory(&overhead)?.into_rgba8();
    let angled = image::load_from_memory(&angled)?.into_rgba8();
    assert_eq!(overhead.dimensions(), (512, 512));
    assert_eq!(overhead.get_pixel(0, 0).0, [0; 4]);
    for ((x, y), color) in [(128, 128), (384, 128), (128, 384), (384, 384)]
        .into_iter()
        .zip(colors)
    {
        assert_eq!(overhead.get_pixel(x, y).0, color);
        assert!(angled.pixels().any(|pixel| pixel.0 == color));
    }
    assert_eq!(angled.get_pixel(128, 384).0, [0; 4]);
    detail.materials[0].id = BlobId::digest(b"mismatched sprite");
    assert!(Cards::new(LOW, HIGH).draw(&detail, &mut resources).is_err());
    Ok(())
}

#[test]
fn a_replayed_sheet_keeps_distant_tiles_visible_and_holes_transparent() -> TestResult {
    let mut resources = Resources::new(None, None, None)?;
    let mut pane = Detail {
        grid: GRID,
        materials: vec![Material {
            id: BlobId::digest(b"local"),
            vanilla_path: None,
            rect: [0, 0, 1, 1],
            average: [0; 4],
        }],
        size: [1, 1],
        atlas: vec![0, 0, 255, 128],
        passes: [vec![], vec![], vec![floor(0.25)]],
        ..Default::default()
    };
    let mut cards = Cards::new(LOW, HIGH);
    cards.draw(&pane, &mut resources)?;
    let checkpoint = cards.encode();
    let mut resumed = Cards::decode(LOW, HIGH, &checkpoint)?;
    assert_eq!(resumed.encode(), checkpoint);
    let [overhead, _] = cards.png()?;
    let overhead = image::load_from_memory(&overhead)?.into_rgba8();
    assert_eq!(overhead.get_pixel(256, 256).0, [0, 0, 255, 128]);
    let mut reverse = Cards::new(LOW, HIGH);
    let glass = pane.passes[2].pop().ok_or(Error::Format)?;
    pane.atlas = vec![200, 0, 0, 255];
    pane.passes[0].push(floor(0.));
    resumed.draw(&pane, &mut resources)?;
    reverse.draw(&pane, &mut resources)?;
    pane.atlas = vec![0, 0, 255, 128];
    pane.passes = [vec![], vec![], vec![glass]];
    reverse.draw(&pane, &mut resources)?;
    let output = resumed.png()?;
    assert_eq!(output, reverse.png()?);
    let overhead = image::load_from_memory(&output[0])?.into_rgba8();
    assert_eq!(overhead.get_pixel(256, 256).0, [100, 0, 128, 255]);
    Ok(())
}

#[test]
fn card_checkpoints_are_bounded_and_reject_invalid_depth_and_lengths() {
    let mut cards = Cards::new(LOW, HIGH);
    assert_eq!(cards.encode().len(), MIN_BYTES);
    for frame in &mut cards.0 {
        frame.pixels.fill(Pixel {
            depth: 1.,
            sheet: 2.,
            rgb: [200; 3],
            rgba: [255, 0, 0, 128],
        });
    }
    let mut bytes = cards.encode();
    assert_eq!(bytes.len(), MAX_BYTES);
    assert!(Cards::decode(LOW, HIGH, &bytes[..bytes.len() - 1]).is_err());
    bytes.push(0);
    assert!(Cards::decode(LOW, HIGH, &bytes).is_err());
    bytes.pop();
    let start = HEADER.len() + 2;
    bytes[start..start + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(Cards::decode(LOW, HIGH, &bytes).is_err());
}
