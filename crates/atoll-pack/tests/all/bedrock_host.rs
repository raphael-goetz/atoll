//! Two transports, one immutable build and no public server registry.
#![allow(clippy::unwrap_used)]

use std::{collections::HashMap, time::Duration};

use atoll_content::{ContentSet, Definition};
use atoll_pack::{
    compiler::{CompileOptions, CompiledPack, Target, compile, compile_release},
    host::{CHUNK_SIZE, HostError, PackHost, PublicBaseUrl, retained_blobs},
};
use atoll_store::{BlobId, Storage, Store};
use atoll_types::ReleaseId;
use serde_json::json;
use sha2::{Digest, Sha256};

const CURRENT: Target = Target::Java26_4_1;

fn build() -> CompiledPack {
    // Incompressible pixels force several real chunks, including a short tail.
    let mut image = Vec::new();
    let mut encoder = png::Encoder::new(&mut image, 512, 512);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let mut value = 123_u32;
    let pixels: Vec<_> = (0..512 * 512 * 3)
        .map(|_| {
            value = value.wrapping_mul(1664525).wrapping_add(1013904223);
            (value >> 24) as u8
        })
        .collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    let model =
        br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:noise"}}"#.to_vec();
    let hash = BlobId::digest(&model);
    let texture = BlobId::digest(&image);
    let blobs = HashMap::from([(hash, model), (texture, image)]);
    let set: ContentSet = serde_json::from_value(json!({
        "assets":{"demo:noise.json":hash,"demo:textures/noise.png":texture},
        "entries":[{"id":"cnt_00000000000000000000000001","schema_version":1,
        "key":"atoll:tile","definition":{"kind":"item","data":{
            "material":"minecraft:paper","model":{"path":"demo:noise.json","hash":hash},
            "display_name":[{"text":"Tile"}]
        }}}]
    }))
    .unwrap();
    compile_release(
        &set,
        &blobs,
        CompileOptions::new(CURRENT),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn web_and_game_port_share_private_staging_and_identical_published_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let host = PackHost::new(store.clone());
    let release = ReleaseId::generate();
    let mut pack = build();
    let saved = pack.bedrock.as_ref().unwrap().index.clone();
    pack.bedrock.as_mut().unwrap().index.items.clear();
    assert!(matches!(
        host.stage("net", release, &pack),
        Err(HostError::InvalidBuild(_))
    ));
    pack.bedrock.as_mut().unwrap().index = saved;
    let resources = pack.bedrock.as_ref().unwrap();
    let meta = pack.manifest.bedrock.as_ref().unwrap();
    host.stage("net", release, &pack).unwrap();
    assert!(host.open(meta.pack.blake3).unwrap().is_none());
    assert!(host.bedrock_index("net", release).is_err());
    assert!(host.bedrock_document("net", release).is_err());
    assert!(host.bedrock_transfer("net", release, None).is_err());
    let mut roots = store.read(retained_blobs).unwrap();
    assert!(roots.remove(&meta.index.blake3));
    store.blobs().gc(&roots, Duration::ZERO).unwrap();
    assert!(host.publish("net", release, CURRENT).is_err());
    assert!(host.open(pack.manifest.pack.blake3).unwrap().is_none());
    assert!(host.open(meta.pack.blake3).unwrap().is_none());
    host.stage("net", release, &pack).unwrap();
    let published = host.publish("net", release, CURRENT).unwrap();
    assert_eq!(published.packs.len(), 1);
    assert_eq!(published.packs[0].pack, pack.manifest.pack);
    assert!(host.open(meta.index.blake3).unwrap().is_none());
    assert!(host.bedrock_transfer("other", release, None).is_err());
    let restored = ReleaseId::generate();
    let reuse = host
        .prepare_reuse("net", release, restored, CURRENT)
        .unwrap();
    store.write(|tx| reuse.commit(tx)).unwrap().unwrap();
    host.publish("net", restored, CURRENT).unwrap();
    drop(host);
    drop(store);

    let host = PackHost::new(Store::open(dir.path()).unwrap());
    assert_eq!(
        host.bedrock_index("net", restored).unwrap(),
        resources.index
    );
    let document = host.bedrock_document("net", restored).unwrap();
    assert_eq!(document, host.bedrock_document("net", release).unwrap());
    let data: serde_json::Value = serde_json::from_slice(&document).unwrap();
    let (id, model) = pack
        .manifest
        .allocations
        .item_models
        .first_key_value()
        .unwrap();
    assert_eq!(data["models"][model.as_str()], id.to_string());
    let base: PublicBaseUrl = "https://example.org/play".parse().unwrap();
    let cdn = host.bedrock_transfer("net", release, Some(&base)).unwrap();
    assert_eq!(cdn.offer().url, Some(base.pack_url(meta.pack.blake3)));
    let reader = host.open(cdn.offer().digest).unwrap().unwrap();
    let game = host.bedrock_transfer("net", restored, None).unwrap();
    let offer = game.offer();
    assert!(offer.url.is_none() && offer.required);
    assert_eq!(offer.uuid, cdn.offer().uuid);
    assert_eq!(offer.index, meta.index.blake3);
    assert!(offer.chunk_count > 1);
    let request = format!("{}_{}", offer.uuid, offer.version);
    assert!(game.chunk("another", 0).is_err());
    assert!(game.chunk(&format!("{}_0.0.1", offer.uuid), 0).is_err());
    assert!(game.chunk(&request, offer.chunk_count).is_err());
    assert!(game.chunk(&request, u32::MAX).is_err());
    let mut zip = vec![0; offer.size as usize];
    for n in (0..offer.chunk_count).rev() {
        let chunk = game.chunk(&request, n).unwrap();
        assert_eq!(chunk, game.chunk(&offer.uuid.to_string(), n).unwrap());
        assert_eq!(chunk.index, n);
        assert_eq!(chunk.offset as usize, n as usize * CHUNK_SIZE);
        assert_eq!(
            reader.read_chunk(chunk.offset, usize::MAX).unwrap(),
            chunk.data
        );
        let start = chunk.offset as usize;
        zip[start..start + chunk.data.len()].copy_from_slice(&chunk.data);
    }
    assert_eq!(zip, resources.zip);
    assert_eq!(offer.sha256, <[u8; 32]>::from(Sha256::digest(&zip)));
}

#[test]
fn only_changes_to_downloaded_resources_change_the_pack_id() {
    let mut set: ContentSet = serde_json::from_value(json!({
        "entries":[{"id":"cnt_00000000000000000000000001","schema_version":1,
        "key":"atoll:coin","definition":{"kind":"item","data":{
            "material":"minecraft:paper","display_name":[{"text":"Coin"}]
        }}}]
    }))
    .unwrap();
    let blobs = HashMap::new();
    let build = |set: &ContentSet| {
        compile_release(
            set,
            &blobs,
            CompileOptions::new(CURRENT),
            &Default::default(),
        )
        .unwrap()
    };
    let java = compile(&set, &blobs, CompileOptions::new(CURRENT)).unwrap();
    let mut original = build(&set);
    assert_eq!(original.registry, java.registry);
    assert_eq!(original.zip, java.zip);
    let id = |pack: &CompiledPack| pack.manifest.bedrock.as_ref().unwrap().uuid;
    let Definition::Item(item) = &mut set.entries[0].definition else {
        panic!()
    };
    item.components.max_stack_size = Some(8);
    let balance = build(&set);
    let previous = id(&original);
    assert_eq!(previous, id(&balance));
    assert_ne!(
        original.bedrock.as_ref().unwrap().index,
        balance.bedrock.as_ref().unwrap().index
    );
    assert_eq!(
        original.bedrock.as_ref().unwrap().zip,
        balance.bedrock.as_ref().unwrap().zip
    );
    // Both editions still have the same IDs and client files. A stale
    // server table would tell only one edition about the new stack size.
    original.verify().unwrap();
    balance.verify().unwrap();
    original.bedrock = balance.bedrock;
    original.manifest.bedrock = balance.manifest.bedrock;
    assert!(original.verify().is_err());
    let Definition::Item(item) = &mut set.entries[0].definition else {
        panic!()
    };
    item.display_name[0].text = Some("Gold".into());
    let changed = build(&set);
    assert_ne!(id(&changed), previous);
}
