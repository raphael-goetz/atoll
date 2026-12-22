//! Exercise the public ingestion boundary with real, isolated blob stores.

use std::{collections::HashSet, time::Duration};

use atoll_pack::assets::{
    Animation, AnimationFrame, AssetKind, AssetMetadata, AssetPipeline, AssetRecord, ColorType,
    DeclaredKind, GlyphGrid, ImageMetadata, Limits, ModelMetadata, SoundMetadata, TexturePurpose,
};
use atoll_store::{BlobId, BlobStore};
use atoll_types::ErrorCode;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SOUND: &[u8] = include_bytes!("../fixtures/short.ogg");
const MODEL: &[u8] =
    br#"  {"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/coin"}}"#;
const PROJECT: &[u8] =
    br#"{"meta":{"format_version":"4.9"},"elements":[],"textures":[{"name":"coin.png"}]}"#;
const TEXTURE: DeclaredKind<'_> = DeclaredKind::Texture {
    purpose: TexturePurpose::General,
    mcmeta: None,
};

fn item(mcmeta: Option<&[u8]>) -> DeclaredKind<'_> {
    DeclaredKind::Texture {
        purpose: TexturePurpose::Item,
        mcmeta,
    }
}

fn rgba(width: u32, height: u32) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&vec![0; width as usize * height as usize * 4])?;
    writer.finish()?;
    Ok(bytes)
}

#[test]
fn records_round_trip_and_identical_blobs_are_shared_across_uses() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    let png = rgba(4, 4)?;
    let grid = GlyphGrid {
        columns: 2,
        rows: 4,
    };
    let image = ImageMetadata {
        width: 4,
        height: 4,
        color_type: ColorType::Rgba,
        has_alpha: true,
    };
    for (bytes, declaration, kind, expected) in [
        (
            png.as_slice(),
            item(None),
            AssetKind::Texture,
            AssetMetadata::Texture {
                image: image.clone(),
                animation: None,
            },
        ),
        (
            &png,
            DeclaredKind::FontBitmap(grid),
            AssetKind::FontBitmap,
            AssetMetadata::FontBitmap { image, grid },
        ),
        (
            SOUND,
            DeclaredKind::Sound,
            AssetKind::Sound,
            AssetMetadata::Sound(SoundMetadata {
                channels: 1,
                sample_rate: 8000,
                samples: 800,
                duration_ms: 100,
            }),
        ),
        (
            MODEL,
            DeclaredKind::Model,
            AssetKind::Model,
            AssetMetadata::Model(ModelMetadata {
                textures: vec!["demo:item/coin".into()],
            }),
        ),
        (
            PROJECT,
            DeclaredKind::Blockbench,
            AssetKind::Blockbench,
            AssetMetadata::Model(ModelMetadata {
                textures: vec!["coin.png".into()],
            }),
        ),
    ] {
        let limits = Limits::default();
        let record = pipeline.ingest(bytes, declaration, &limits)?;
        assert_eq!(record.kind, kind);
        assert_eq!(record.metadata, expected);
        assert_eq!(record.hash, BlobId::digest(bytes));
        assert_eq!(record.size, bytes.len() as u64);
        assert_eq!(blobs.get(record.hash)?, bytes);
        assert_eq!(record, pipeline.ingest(bytes, declaration, &limits)?);
        let wire = serde_json::to_vec(&record)?;
        assert_eq!(record, serde_json::from_slice::<AssetRecord>(&wire)?);
    }
    let schema = serde_json::to_value(schemars::schema_for!(AssetRecord))?;
    assert_eq!(schema["properties"]["hash"]["pattern"], "^[0-9a-f]{64}$");
    // Ten ingests, five declarations, four unique files.
    assert_eq!(blobs.gc(&HashSet::new(), Duration::ZERO)?, 4);
    Ok(())
}

#[test]
fn rejects_spoofing_and_malformed_inputs_before_publication() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    let png = rgba(4, 4)?;
    for (bytes, kind) in [
        (SOUND, TEXTURE),
        (&png, DeclaredKind::Sound),
        (MODEL, DeclaredKind::Blockbench),
        (PROJECT, DeclaredKind::Model),
        (
            SOUND,
            DeclaredKind::FontBitmap(GlyphGrid {
                columns: 1,
                rows: 1,
            }),
        ),
        (&png, DeclaredKind::Model),
        (b"OggS\0OpusHead", DeclaredKind::Sound),
        (b"\x89PNG\r\n\x1a\n", TEXTURE),
        (b"PK\x03\x04", DeclaredKind::Blockbench),
        (br#"{"meta":{},"textures":[]}"#, DeclaredKind::Blockbench),
        (br#"{"textures":{"a":"x:../escape"}}"#, DeclaredKind::Model),
        (br#"{"parent":"a","par\u0065nt":"b"}"#, DeclaredKind::Model),
        (br#"{"parent":"a"}{}"#, DeclaredKind::Model),
    ] {
        let error = pipeline
            .ingest(bytes, kind, &Limits::default())
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    assert_eq!(blobs.gc(&HashSet::new(), Duration::ZERO)?, 0);
    Ok(())
}

#[test]
fn animation_preserves_repetition_order_and_tick_overrides() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    let png = rgba(2, 6)?;
    let metadata =
        br#"{"animation":{"frametime":2,"interpolate":true,"frames":[2,{"index":0,"time":7},2]}}"#;
    let limits = Limits {
        max_frames: 3,
        max_bytes: png.len() + metadata.len(),
        ..Limits::default()
    };
    let declared = item(Some(metadata));
    let record = pipeline.ingest(&png, declared, &limits)?;
    assert_eq!(record, pipeline.ingest(&png, declared, &limits)?);
    assert_eq!(record.hash, BlobId::digest(&png));
    assert_eq!(
        record.metadata,
        AssetMetadata::Texture {
            image: ImageMetadata {
                width: 2,
                height: 6,
                color_type: ColorType::Rgba,
                has_alpha: true
            },
            animation: Some(Animation {
                frame_width: 2,
                frame_height: 2,
                frame_count: 3,
                frametime: 2,
                interpolate: true,
                frames: vec![
                    AnimationFrame { index: 2, time: 2 },
                    AnimationFrame { index: 0, time: 7 },
                    AnimationFrame { index: 2, time: 2 },
                ],
            }),
        }
    );
    let too_small = Limits {
        max_bytes: limits.max_bytes - 1,
        ..limits
    };
    assert!(pipeline.ingest(&png, declared, &too_small).is_err());
    let short_sheet = Limits {
        max_frames: 2,
        ..limits
    };
    assert!(
        pipeline
            .ingest(&png, item(Some(br#"{"animation":{}}"#)), &short_sheet)
            .is_err()
    );
    Ok(())
}

#[test]
fn rejects_invalid_layouts_and_playback_metadata() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    let png = rgba(4, 8)?;
    let limits = Limits {
        max_frames: 2,
        ..Limits::default()
    };
    for mcmeta in [
        "[]",
        "{",
        r#"{"animation":null}"#,
        r#"{"animation":{"frametime":0}}"#,
        r#"{"animation":{"width":0}}"#,
        r#"{"animation":{"height":3}}"#,
        r#"{"animation":{"frames":[0,1,1]}}"#,
        r#"{"animation":{"frames":[2]}}"#,
        r#"{"animation":{"frames":[{"index":1,"time":-1}]}}"#,
        r#"{"animation":{"frames":[{"time":2}]}}"#,
        r#"{"animation":{"interpolate":1}}"#,
    ] {
        assert!(
            pipeline
                .ingest(&png, item(Some(mcmeta.as_bytes())), &limits)
                .is_err()
        );
    }
    for (columns, rows) in [(0, 1), (2, 0), (3, 2), (1, 3), (2, 9)] {
        let grid = GlyphGrid { columns, rows };
        assert!(
            pipeline
                .ingest(&png, DeclaredKind::FontBitmap(grid), &limits)
                .is_err()
        );
    }
    assert!(pipeline.ingest(&png, item(None), &limits).is_err());
    assert!(pipeline.ingest(&rgba(3, 3)?, item(None), &limits).is_err());
    assert!(
        pipeline
            .ingest(&rgba(4, 7)?, item(Some(br#"{"animation":{}}"#)), &limits)
            .is_err()
    );
    assert_eq!(blobs.gc(&HashSet::new(), Duration::ZERO)?, 0);
    pipeline.ingest(&rgba(3, 5)?, TEXTURE, &limits)?;
    Ok(())
}

#[test]
fn model_limits_cover_ignored_fields_and_both_formats() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    for (bytes, kind) in [
        (MODEL, DeclaredKind::Model),
        (PROJECT, DeclaredKind::Blockbench),
    ] {
        for limits in [
            Limits {
                max_json_bytes: bytes.len() - 1,
                ..Limits::default()
            },
            Limits {
                max_json_nodes: 3,
                ..Limits::default()
            },
            Limits {
                max_json_depth: 1,
                ..Limits::default()
            },
        ] {
            assert!(pipeline.ingest(bytes, kind, &limits).is_err());
        }
    }
    let deep = format!(
        r#"{{"parent":"block/cube","data":{}0{}}}"#,
        "[".repeat(10_000),
        "]".repeat(10_000)
    );
    let wide = format!(
        r#"{{"parent":"block/cube","data":[{}0]}}"#,
        "0,".repeat(100_000)
    );
    for json in [deep, wide] {
        assert!(
            pipeline
                .ingest(json.as_bytes(), DeclaredKind::Model, &Limits::default())
                .is_err()
        );
    }
    assert_eq!(blobs.gc(&HashSet::new(), Duration::ZERO)?, 0);
    Ok(())
}

#[test]
fn png_budgets_are_checked_before_inflation_and_excess_output_is_rejected() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    // A real IHDR and no pixel data. The diagnostic must come from preflight.
    let mut huge = Vec::new();
    let mut encoder = png::Encoder::new(&mut huge, 1_000_000, 1_000_000);
    encoder.set_color(png::ColorType::Rgba);
    drop(encoder.write_header()?);
    let limits = Limits::default();
    let error = pipeline.ingest(&huge, TEXTURE, &limits).unwrap_err();
    assert!(error.message.contains("dimensions"));
    let limits = Limits {
        max_dimension: u32::MAX,
        ..limits
    };
    let error = pipeline.ingest(&huge, TEXTURE, &limits).unwrap_err();
    assert!(error.message.contains("decoded byte limit"));

    let tiny = rgba(1, 1)?;
    let mut hidden = rgba(1, 4096)?;
    // Both chunks retain valid CRCs. The zlib stream now expands far beyond
    // the one row advertised by the replacement IHDR.
    hidden[..33].copy_from_slice(&tiny[..33]);
    let limits = Limits {
        max_decoded_bytes: 4,
        ..limits
    };
    assert!(pipeline.ingest(&hidden, TEXTURE, &limits).is_err());
    let mut high_depth = Vec::new();
    let mut encoder = png::Encoder::new(&mut high_depth, 1, 1);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[0; 8])?;
    writer.finish()?;
    assert!(pipeline.ingest(&high_depth, TEXTURE, &limits).is_err());
    assert_eq!(blobs.gc(&HashSet::new(), Duration::ZERO)?, 0);
    pipeline.ingest(&tiny, TEXTURE, &limits)?;
    pipeline.ingest(
        &high_depth,
        TEXTURE,
        &Limits {
            max_decoded_bytes: 8,
            ..limits
        },
    )?;
    Ok(())
}

#[test]
fn rejects_broken_png_streams_and_embedded_apng() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    let png = rgba(2, 2)?;
    let limits = Limits::default();
    for end in 0..png.len() {
        assert!(pipeline.ingest(&png[..end], TEXTURE, &limits).is_err());
    }
    let mut broken = png.clone();
    broken[41] ^= 1;
    let mut animated = Vec::new();
    let mut encoder = png::Encoder::new(&mut animated, 2, 2);
    encoder.set_animated(2, 0)?;
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[0; 4])?;
    writer.write_image_data(&[1; 4])?;
    writer.finish()?;
    for bytes in [broken, [png.as_slice(), SOUND].concat(), animated] {
        assert!(pipeline.ingest(&bytes, TEXTURE, &limits).is_err());
    }
    assert_eq!(blobs.gc(&HashSet::new(), Duration::ZERO)?, 0);
    Ok(())
}

#[test]
fn indexed_color_preserves_transparency_information() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    for transparent in [true, false] {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_palette(vec![0, 0, 0, 255, 255, 255]);
        if transparent {
            encoder.set_trns(vec![0, 255]);
        }
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&[0, 1])?;
        writer.finish()?;
        let record = AssetPipeline::new(&blobs).ingest(&bytes, TEXTURE, &Limits::default())?;
        assert_eq!(
            record.metadata,
            AssetMetadata::Texture {
                image: ImageMetadata {
                    width: 2,
                    height: 1,
                    color_type: ColorType::Indexed,
                    has_alpha: transparent
                },
                animation: None,
            }
        );
    }
    Ok(())
}

#[test]
fn palette_indices_must_exist_but_padding_is_ignored() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let pipeline = AssetPipeline::new(&blobs);
    for (depth, byte, valid) in [
        (png::BitDepth::Eight, 1, false),
        (png::BitDepth::Two, 0b0100_0000, false),
        (png::BitDepth::Two, 0b0011_1111, true),
    ] {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(depth);
        encoder.set_palette(vec![0, 0, 0]);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&[byte])?;
        writer.finish()?;
        assert_eq!(
            pipeline.ingest(&bytes, TEXTURE, &Limits::default()).is_ok(),
            valid
        );
    }
    Ok(())
}

fn write_scanlines(mut writer: png::Writer<&mut Vec<u8>>, filtered: &[u8]) -> TestResult {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(filtered)?;
    for chunk in encoder.finish()?.chunks(3) {
        writer.write_chunk(png::chunk::IDAT, chunk)?;
    }
    writer.finish()?;
    Ok(())
}

#[test]
fn adam7_palette_padding_is_local_to_each_pass() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    // The four nonempty passes have 1, 1, 1 and 3 pixels. All padding bits are set.
    for (last, valid) in [(0x1f, true), (0x3f, false)] {
        let mut bytes = Vec::new();
        let mut info = png::Info::with_size(3, 2);
        info.interlaced = true;
        let mut encoder = png::Encoder::with_info(&mut bytes, info)?;
        encoder.set_color(png::ColorType::Indexed);
        encoder.set_depth(png::BitDepth::One);
        encoder.set_palette(vec![0, 0, 0]);
        write_scanlines(
            encoder.write_header()?,
            &[0, 0x7f, 0, 0x7f, 0, 0x7f, 0, last],
        )?;
        assert_eq!(
            AssetPipeline::new(&blobs)
                .ingest(&bytes, TEXTURE, &Limits::default())
                .is_ok(),
            valid
        );
    }
    Ok(())
}

#[test]
fn accepts_a_single_zlib_stream_split_across_many_chunks() -> TestResult {
    let data = tempfile::tempdir()?;
    let blobs = BlobStore::open(data.path())?;
    let mut bytes = Vec::new();
    let writer = png::Encoder::new(&mut bytes, 255, 64).write_header()?;
    // Two full growth buffers of grayscale samples including the filter bytes.
    write_scanlines(writer, &[0; 256 * 64])?;
    let record = AssetPipeline::new(&blobs).ingest(&bytes, TEXTURE, &Limits::default())?;
    assert_eq!(
        record.metadata,
        AssetMetadata::Texture {
            image: ImageMetadata {
                width: 255,
                height: 64,
                color_type: ColorType::Grayscale,
                has_alpha: false
            },
            animation: None,
        }
    );
    Ok(())
}
