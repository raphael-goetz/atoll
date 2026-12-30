//! Install the furniture of the pinned content release before play.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use anyhow::{Context, Result, anyhow, ensure};
use atoll_kraken::{
    builtin::{Furniture, ShapeOnlyFurniture},
    client::View,
};
use atoll_node::ArenaMap;
use atoll_ops::{
    actors::REGISTRY_ARTIFACT,
    furniture_live::{FurniturePage, FurniturePiece, PAGE, PREFIX, Target},
};
use atoll_pack::compiler::release_furniture;
use atoll_pumpkin::{
    EngineError, RunningEngine,
    furniture::{
        FurnitureContent, FurnitureDefinition, FurnitureRecord, FurnitureRemoval, FurnitureStage,
        FurnitureTarget, FurnitureUse,
    },
};
use atoll_types::{ContentId, InstanceId, PlayerId, ReleaseId};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Uses that wait for the menu runtime. More are dropped.
const MAX_USES: usize = 256;

/// Let players place the release's furniture in the overworld and repair what
/// the last stop interrupted. Returns the uses of placed pieces. `staged` is
/// the verified registry of a Java build next to a release without the
/// artifact.
///
/// A server that runs a release always installs this, because its world may
/// hold pieces of a kind that the release no longer has. Without a release a
/// world with pieces gets it as well: they stay solid, are listed and can be
/// removed. The matches of an arena show the pieces of their `map` instead.
pub(crate) fn install(
    engine: &RunningEngine,
    active: Option<&(View, ReleaseId)>,
    staged: Option<&[u8]>,
    map: Option<&ArenaMap>,
) -> Result<Option<mpsc::Receiver<FurnitureUse>>> {
    let Some(active) = active else {
        for name in map.iter().flat_map(|map| map.placements.keys()) {
            warn!(
                name,
                "a model placed in the map cannot be shown: this server runs without a content release"
            );
        }
        if map.is_none() && engine.has_furniture_records() {
            engine
                .install_furniture(FurnitureContent::default(), Arc::new(|_| {}))
                .context("guarding the furniture of an earlier release")?;
        }
        return Ok(None);
    };
    let mut content = load(active, staged)?;
    if let Some(map) = map {
        content.map = pieces(&content.kinds, map);
        engine.show_map_furniture(content);
        return Ok(None);
    }
    let (send, uses) = mpsc::channel(MAX_USES);
    let listener = Arc::new(move |used: &FurnitureUse| {
        let _ = send.try_send(*used);
    });
    match engine.install_furniture(content, listener) {
        Ok(()) => Ok(Some(uses)),
        // Nothing is placed in a static world, such as a lobby.
        Err(EngineError::InvalidConfig("furniture needs writable terrain")) => Ok(None),
        Err(error) => Err(error).context("installing furniture"),
    }
}

pub(crate) fn load(
    (view, release): &(View, ReleaseId),
    staged: Option<&[u8]>,
) -> Result<FurnitureContent> {
    let mut models = view
        .artifact(REGISTRY_ARTIFACT)
        .or(staged)
        .map(release_furniture)
        .transpose()
        .map_err(|error| anyhow!("invalid furniture registry: {}", error.message))?
        .unwrap_or_default();
    let ignored = view.iter::<ShapeOnlyFurniture>().count();
    if ignored > 0 {
        warn!(
            ignored,
            "furniture entries of version 1 have no item, so nobody can place them. Create them again to use them"
        );
    }
    let mut kinds = BTreeMap::new();
    for (id, piece) in view.iter::<Furniture>() {
        let Some(model) = models.remove(&id) else {
            warn!(furniture = %id, "furniture has no model in the pack and cannot be placed");
            continue;
        };
        let revision = view.revision(id).context("furniture without a revision")?;
        kinds.insert(
            id,
            FurnitureDefinition {
                item: piece.item,
                revision: revision.revision,
                permission: piece.permission.clone(),
                shape: piece.shape.clone(),
                rig: model.rig,
                java: model.java,
            },
        );
    }
    Ok(FurnitureContent {
        release: Some(*release),
        kinds,
        map: Vec::new(),
    })
}

/// The pieces of an assigned map. A new release has only pieces that can be
/// shown. In an older one some may be left out, which must not keep the match
/// from starting. The log names each of them.
fn pieces(
    kinds: &BTreeMap<ContentId, FurnitureDefinition>,
    map: &ArenaMap,
) -> Vec<FurnitureRecord> {
    let mut ids = BTreeSet::new();
    let mut pieces = Vec::with_capacity(map.placements.len());
    for (name, placement) in &map.placements {
        let mut piece = || -> Result<FurnitureRecord, &'static str> {
            let kind = kinds
                .get(&placement.asset)
                .ok_or("the release has no such furniture")?;
            if placement.position.dimension != "minecraft:overworld" {
                return Err("it is not in the overworld");
            }
            if kind.shape.model.hash.to_string() != placement.revision.to_string() {
                return Err("the release has another model for it");
            }
            let id = atoll_world::placement_id(name);
            let piece = kind
                .from_map(
                    id,
                    placement.asset,
                    placement.position.xyz,
                    placement.transform,
                )
                .ok_or("it is tilted or off its place")?;
            if !ids.insert(id) {
                return Err("another piece has the same identity");
            }
            Ok(piece)
        };
        match piece() {
            Ok(piece) => pieces.push(piece),
            Err(reason) => warn!(name, reason, "a model placed in the map cannot be shown"),
        }
    }
    pieces
}

/// Run a removal of `furniture.remove`. False for any other line.
pub(crate) fn handle(engine: &RunningEngine, line: &str) -> Result<bool> {
    let Some(payload) = line.strip_prefix(PREFIX) else {
        ensure!(line != PREFIX.trim_end(), "missing furniture command");
        return Ok(false);
    };
    let target = serde_json::from_str::<Target>(payload).context("invalid furniture command")?;
    let removal = engine
        .remove_furniture(match target {
            Target::Piece(id) => FurnitureTarget::Piece(id),
            Target::Kind(kind) => FurnitureTarget::Kind(kind),
        })
        .context("this server has no furniture")?;
    // Every piece waits for the disk. Do not hold up the next report.
    tokio::spawn(async move {
        match removal.await {
            Ok(FurnitureRemoval {
                removed,
                returned,
                kept,
            }) => info!(removed, returned, kept, "furniture removed by operator"),
            Err(error) => warn!(%error, "furniture removal did not complete"),
        }
    });
    Ok(true)
}

/// Every placed piece, in the pages that `furniture.list` reads.
pub(crate) fn pages(
    engine: &RunningEngine,
    (instance_id, generation): (InstanceId, u64),
) -> Vec<FurniturePage> {
    let pieces: Vec<_> = engine
        .placed_furniture()
        .into_iter()
        .map(|piece| FurniturePiece {
            id: piece.id,
            kind: piece.definition,
            known: engine.has_furniture_kind(piece.definition),
            cell: piece.cell,
            owner: (!piece.owner.is_nil()).then_some(PlayerId(piece.owner)),
            state: match piece.stage {
                FurnitureStage::Ready => "ready",
                FurnitureStage::Placing { .. } => "placing",
                FurnitureStage::Turning { .. } => "turning",
                FurnitureStage::Removing { .. } => "removing",
            }
            .into(),
        })
        .collect();
    let (total, pages) = (pieces.len(), pieces.len().div_ceil(PAGE).max(1));
    (0..pages)
        .map(|page| FurniturePage {
            instance_id,
            generation,
            total,
            pages,
            pieces: pieces
                .iter()
                .skip(page * PAGE)
                .take(PAGE)
                .cloned()
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{path::Path, time::Duration};
    use uuid::Uuid;

    use atoll_kraken::{
        DraftEdit, Kraken, Schema,
        builtin::{
            BindingCatalog, FURNITURE, FURNITURE_VERSION, INTERACTION_VERSION, ITEM, MENU, VERSION,
        },
        client::{Cache, Client, Compiler},
        distribution::{ConsumerKind, Grant, ServerMessage},
    };
    use atoll_ops::furniture_live::page_file;
    use atoll_pack::compiler::{CompileOptions, Target, compile, release_registries};
    use atoll_pumpkin::{Engine, EngineConfig, WorldKind};
    use atoll_store::{BlobId, Storage, Store};
    use atoll_testkit::{Bot, BotEvent, BotOptions, InteractionChange};
    use atoll_types::{AccountId, NetworkId};
    use atoll_wire::menus::WindowPacket;
    use serde_json::json;
    use tokio::time::{sleep, timeout};

    use super::*;
    use crate::{content, network::Network};

    const WAIT: Duration = Duration::from_secs(20);
    const MODEL: &[u8] = br#"{"parent":"minecraft:block/stone"}"#;

    /// A pinned release as the node leaves it, with the registry of its pack.
    struct Pinned {
        active: (View, ReleaseId),
        registry: Vec<u8>,
        item: ContentId,
        kind: ContentId,
    }

    /// Publish a stool that opens a menu, then provision it as a node does.
    async fn publish(root: &Path) -> Result<Pinned> {
        let store = Store::open(root.join("publisher"))?;
        let data = root.join("instance");
        let cms = Kraken::new(store.clone(), NetworkId::generate())
            .with_binding_permissions(["cms.write"]);
        cms.register_builtins(&BindingCatalog::default())?;
        let model = store.blobs().put(MODEL)?;
        let item = cms.create(
            "demo:stool_item".parse()?,
            ITEM,
            VERSION,
            json!({"display_name": [{"text": "Stool"}], "material": "minecraft:paper"}),
        )?;
        let text = |value: &str| json!({"translations": {}, "packaged": value});
        let menu = cms.create(
            "demo:board".parse()?,
            MENU,
            INTERACTION_VERSION,
            json!({"locales": {"network_default": "en", "required": []}, "pages": [{
                "title": text("Board"), "rows": 1, "slots": [
                    {"index": 0, "item": item.id, "label": text("Stool")}]}]}),
        )?;
        let stool = cms.create(
            "demo:stool".parse()?,
            FURNITURE,
            FURNITURE_VERSION,
            json!({"item": item.id, "on_use": {"kind": "open_menu", "menu": menu.id}, "shape": {
                "model": {"path": "demo:stool.json", "hash": model}, "rotation": "cardinal",
                "collision_boxes": [{"min": [-0.5, 0, -0.5], "max": [0.5, 1, 0.5]}]}}),
        )?;
        // Studio could make such an entry before the type was built in.
        cms.register_schema(Schema::new(FURNITURE, 1, json!({"type": "object"})))?;
        let old = json!({"model": {"path": "demo:stool.json", "hash": model}, "rotation": "fixed"});
        let old = cms.create("demo:crate".parse()?, FURNITURE, 1, old)?;
        let author = AccountId::generate();
        let draft = cms.create_draft("dev", "Stool", author)?;
        let pins = [&item, &menu, &stool, &old].map(|row| DraftEdit::Pin(row.reference()));
        let draft = cms.save_draft(draft.id, draft.edit_version, &pins)?;
        let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
        let release = cms.publish(draft.id, candidate.digest, author)?;
        let assets = serde_json::from_value(json!({"demo:stool.json": model}))?;
        let set = cms.hud_content(&release.content, assets)?;
        let pack = compile(&set, store.blobs(), CompileOptions::new(Target::Java26_4_1))
            .map_err(|error| anyhow!("{error:?}"))?;

        let compiler = Compiler::server(&BindingCatalog::default())?;
        let grant = compiler.schemas().fold(
            Grant::new("hub", ConsumerKind::Server, "dev"),
            Grant::allow_schema,
        );
        let snapshot = grant.pinned(&cms, &grant.hello(), release.release)?;
        let projection = snapshot.cursor.projection;
        let mut client = Client::open(
            Cache::open(&data)?,
            grant.hello(),
            projection,
            Arc::new(compiler),
        )
        .await?;
        client.receive(ServerMessage::Snapshot(snapshot)).await?;
        // The server opens the same cache.
        drop(client);
        let settings = serde_json::from_value(json!({
            "consumer": "hub", "environment": "dev", "projection": projection
        }))?;
        let required = Some(release.release);
        let active = content::load(Some(settings), &data, &Default::default(), required)
            .await?
            .context("no verified release")?;
        assert_eq!(active.view.iter::<ShapeOnlyFurniture>().count(), 1);
        assert_eq!(active.view.iter::<Furniture>().count(), 1);
        Ok(Pinned {
            active: (active.view.clone(), active.release),
            registry: pack.registry,
            item: item.id,
            kind: stool.id,
        })
    }

    #[tokio::test]
    async fn a_map_piece_keeps_its_id_item_and_transform_in_each_match() -> Result<()> {
        use atoll_world::{Generator, MapStore, Placement, Position, Spawn};
        use base64::{Engine as _, engine::general_purpose::STANDARD};

        let root = tempfile::tempdir()?;
        let pinned = publish(root.path()).await?;
        let kinds = load(&pinned.active, Some(&pinned.registry))?.kinds;
        let kind = kinds.get(&pinned.kind).context("missing stool")?;
        let id = Uuid::new_v4();
        let piece = Placement {
            asset: pinned.kind,
            item: pinned.item,
            revision: kind.shape.model.hash.to_string().parse()?,
            position: Position {
                dimension: "minecraft:overworld".into(),
                xyz: [0.5, 65., 1.5],
            },
            transform: kind.transform(90.),
        };
        let store = Store::open(root.path().join("arena"))?;
        let maps = MapStore::new(store.clone());
        let base = maps.stage_new(Generator::Void)?;
        let mut manifest = maps.manifest(base.id())?;
        let mut metadata = maps.metadata(base.id())?;
        metadata.spawns.insert(
            "start".into(),
            Spawn {
                position: Position {
                    dimension: "minecraft:overworld".into(),
                    xyz: [4.5, 65., 1.5],
                },
                yaw: 0.,
                pitch: 0.,
                purpose: "player".into(),
                team: None,
            },
        );
        metadata.placements.insert(id.to_string(), piece.clone());
        let metadata = serde_json::to_vec(&metadata)?;
        let level = b"level".to_vec();
        manifest.metadata = store.blobs().put(&metadata)?;
        manifest
            .files
            .insert("level.dat".into(), store.blobs().put(&level)?);
        let manifest = serde_json::to_vec(&manifest)?;
        let revision = store.blobs().put(&manifest)?;
        let objects = [manifest, metadata, level].map(|bytes| STANDARD.encode(bytes));
        std::fs::write(
            root.path().join("arena-map.json"),
            serde_json::to_vec(&objects)?,
        )?;
        let mut map = ArenaMap::load(root.path(), revision, None)?;
        for _ in 0..2 {
            let records = pieces(&kinds, &map);
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].id, id);
            assert_eq!(records[0].item, piece.item);
            assert_eq!(records[0].origin(), piece.position.xyz);
            assert_eq!(
                kinds[&piece.asset].transform(records[0].turn),
                piece.transform
            );
        }
        // A named placement has the same ID as in Build, too.
        map.placements.clear();
        map.placements.insert("seat".into(), piece.clone());
        assert_eq!(
            pieces(&kinds, &map)[0].id,
            atoll_world::placement_id("seat")
        );
        // What a match cannot show is left out, and the rest still appears.
        let mut tilted = piece.clone();
        tilted.transform = [[1., 0., 0., 0.], [0., 0., -1., 0.], [0., 1., 0., 0.]];
        let mut nether = piece.clone();
        nether.position.dimension = "minecraft:the_nether".into();
        let mut gone = piece.clone();
        gone.asset = ContentId::generate();
        let mut changed = piece;
        changed.revision = BlobId::digest(b"another model");
        for (name, wrong) in [
            ("a tilted one", tilted),
            ("a far one", nether),
            ("a removed kind", gone),
            ("a changed kind", changed),
        ] {
            map.placements.insert(name.into(), wrong);
        }
        let shown = pieces(&kinds, &map);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].id, atoll_world::placement_id("seat"));
        Ok(())
    }

    async fn engine_at(root: &Path) -> Result<RunningEngine> {
        Ok(Engine::start(EngineConfig {
            data_dir: root.join("engine"),
            port: 0,
            online_mode: false,
            view_distance: 2,
            simulation_distance: 2,
            world: WorldKind::Flat,
            ..Default::default()
        })
        .await?)
    }

    async fn start(root: &Path, pinned: &Pinned) -> Result<RunningEngine> {
        let engine = engine_at(root).await?;
        let (_, items, _) =
            release_registries(&pinned.registry).map_err(|d| anyhow::anyhow!("{}", d.message))?;
        engine.install_items(Arc::new(items), "en").await?;
        let (active, staged) = (Some(&pinned.active), Some(&*pinned.registry));
        let uses = install(&engine, active, staged, None)?;
        let site = crate::menus::Site {
            furniture: uses,
            ..Default::default()
        };
        crate::menus::install(
            &engine,
            active,
            staged.map(Arc::from),
            None,
            Network::default(),
            site,
        )?;
        Ok(engine)
    }

    /// Look at the middle of a cell.
    async fn aim(bot: &mut Bot, cell: [i32; 3]) -> Result<()> {
        let eye = bot.position();
        let to = |axis: usize| f64::from(cell[axis]) + 0.5 - eye[axis];
        let (x, y, z) = (to(0), to(1) - 1.62, to(2));
        let yaw = (-x).atan2(z).to_degrees();
        let pitch = -y.atan2(x.hypot(z)).to_degrees();
        bot.look(yaw as f32, pitch as f32).await?;
        Ok(())
    }

    /// The clickable box of the only piece.
    async fn appeared(bot: &mut Bot) -> Result<i32> {
        let event = bot
            .wait_for(
                |e| matches!(e, BotEvent::Interaction(InteractionChange::Spawned(..))),
                WAIT,
            )
            .await?;
        let BotEvent::Interaction(InteractionChange::Spawned(id, _)) = event else {
            unreachable!()
        };
        // The size follows once the server has paired the box.
        bot.wait_for(
            |e| matches!(e, BotEvent::Interaction(InteractionChange::Sized(sized, ..)) if *sized == id),
            WAIT,
        )
        .await?;
        Ok(id)
    }

    async fn placed(engine: &RunningEngine, count: usize) -> Result<()> {
        timeout(WAIT, async {
            loop {
                let pieces = engine.placed_furniture();
                if pieces.len() == count && pieces.iter().all(|p| p.stage == FurnitureStage::Ready)
                {
                    return;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .with_context(|| format!("{:?}", engine.placed_furniture()))
    }

    fn stools(engine: &RunningEngine, bot: &Bot, item: ContentId) -> Result<u32> {
        Ok(engine
            .inventory(bot.uuid())?
            .values()
            .filter(|stack| {
                stack
                    .component("minecraft:custom_data")
                    .is_some_and(|data| data.contains(&item.to_string()))
            })
            .map(|stack| u32::from(stack.count))
            .sum())
    }

    /// A server that lost its release leaves solid cells behind. Players still
    /// have a box to click there, so somebody can remove them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn pieces_without_a_release_can_be_clicked_listed_and_removed() -> Result<()> {
        let root = tempfile::tempdir()?;
        let pinned = publish(root.path()).await?;
        // A world that never had any gets nothing.
        let engine = engine_at(root.path()).await?;
        assert!(install(&engine, None, None, None)?.is_none());
        assert_eq!(engine.furniture_changes(), None);
        engine.shutdown().await?;
        let engine = start(root.path(), &pinned).await?;
        let mut staff = Bot::connect(engine.local_addr(), BotOptions::named("Staff")).await?;
        engine.run_console_command("op Staff").await?;
        engine.give_item(staff.uuid(), pinned.item, 2).await?;
        let [x, y, z] = staff.position().map(|v| v.floor() as i32);
        let cell = [x + 2, y, z];
        aim(&mut staff, [x + 2, y - 1, z]).await?;
        staff.use_item_on([x + 2, y - 1, z], 1).await?;
        placed(&engine, 1).await?;
        aim(&mut staff, [x - 2, y - 1, z]).await?;
        staff.use_item_on([x - 2, y - 1, z], 1).await?;
        placed(&engine, 2).await?;
        staff.disconnect().await?;
        engine.shutdown().await?;

        let engine = engine_at(root.path()).await?;
        assert!(install(&engine, None, None, None)?.is_none());
        let mut staff = Bot::connect(engine.local_addr(), BotOptions::named("Staff")).await?;
        engine.run_console_command("op Staff").await?;
        let mut shown = BTreeSet::new();
        while shown.len() < 2 {
            let event = staff
                .wait_for(
                    |e| matches!(e, BotEvent::Interaction(InteractionChange::Sized(..))),
                    WAIT,
                )
                .await?;
            if let BotEvent::Interaction(InteractionChange::Sized(id, ..)) = event {
                shown.insert(id);
            }
        }

        // What furniture.list reads, and one removal of furniture.remove.
        let mut console = crate::console::Console::new(root.path().into());
        let assignment = (InstanceId::generate(), 7);
        let list = async |console: &mut crate::console::Console| -> Result<FurniturePage> {
            console.list_furniture(&engine, assignment).await;
            let file = std::fs::read(root.path().join(page_file(0)))?;
            Ok(serde_json::from_slice(&file)?)
        };
        let page = list(&mut console).await?;
        assert_eq!((page.instance_id, page.generation), assignment);
        assert_eq!((page.total, page.pages, page.pieces.len()), (2, 1, 2));
        for piece in &page.pieces {
            assert_eq!((piece.kind, piece.known), (pinned.kind, false));
            assert_eq!(piece.owner, Some(PlayerId(staff.uuid())));
            assert_eq!(piece.state, "ready");
        }
        let other = page.pieces.iter().find(|piece| piece.cell != cell);
        let other = super::Target::Piece(other.context("one piece")?.id);
        let line = format!("{PREFIX}{}", serde_json::to_string(&other)?);
        assert!(handle(&engine, &line)?);
        assert!(!handle(&engine, "list")? && handle(&engine, "atoll:furniture {}").is_err());
        placed(&engine, 1).await?;
        assert_eq!(list(&mut console).await?.pieces[0].cell, cell);
        assert_ne!(engine.loaded_block_state(cell), Some(0));
        aim(&mut staff, cell).await?;
        // Only the one in view is hit.
        for box_id in shown {
            staff.attack(box_id).await?;
        }
        placed(&engine, 0).await?;
        assert_eq!(engine.loaded_block_state(cell), Some(0));
        staff.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }

    /// Page 1 of the longer list has a piece that is gone, and would still
    /// answer for this process.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn a_shorter_list_leaves_no_page_behind() -> Result<()> {
        let root = tempfile::tempdir()?;
        let engine = engine_at(root.path()).await?;
        let piece = |n: usize| {
            let cell = [n as i32 % 16 * 2, 100, n as i32 / 16 * 2];
            let id = Uuid::from_u128(n as u128);
            Ok(FurnitureRecord {
                id,
                definition: format!("cnt_{:026}", 1).parse()?,
                revision: 1,
                model: "b".repeat(64).parse()?,
                item: format!("cnt_{:026}", 2).parse()?,
                owner: Uuid::nil(),
                cell,
                height: 100.,
                turn: 0.,
                cells: BTreeSet::from([cell]),
                stage: FurnitureStage::Ready,
            })
        };
        let content = FurnitureContent {
            map: (0..=PAGE).map(piece).collect::<Result<_>>()?,
            ..FurnitureContent::default()
        };
        engine.install_furniture(content, Arc::new(|_| {}))?;
        let mut console = crate::console::Console::new(root.path().into());
        let assignment = (InstanceId::generate(), 7);
        let file = |page| root.path().join(page_file(page));
        console.list_furniture(&engine, assignment).await;
        let last: FurniturePage = serde_json::from_slice(&std::fs::read(file(1))?)?;
        assert_eq!(
            (last.total, last.pages, last.pieces.len()),
            (PAGE + 1, 2, 1)
        );

        let gone = FurnitureTarget::Piece(last.pieces[0].id);
        let removal = engine
            .remove_furniture(gone)
            .context("no furniture")?
            .await?;
        assert_eq!(removal.removed, 1);
        console.list_furniture(&engine, assignment).await;
        let first: FurniturePage = serde_json::from_slice(&std::fs::read(file(0))?)?;
        assert_eq!((first.total, first.pages), (PAGE, 1));
        assert!(!file(1).exists());
        engine.shutdown().await?;
        Ok(())
    }

    // CT-030, points 1, 3, 4 and 6 of the step: from a published release to a
    // piece that is placed, used, restored and removed by its owner alone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn a_published_stool_is_placed_used_restored_and_returned() -> Result<()> {
        let root = tempfile::tempdir()?;
        let pinned = publish(root.path()).await?;
        let engine = start(root.path(), &pinned).await?;
        let mut owner = Bot::connect(engine.local_addr(), BotOptions::named("Owner")).await?;
        // All of this happens in the protected spawn, where operators build.
        engine.run_console_command("op Owner").await?;
        engine.give_item(owner.uuid(), pinned.item, 1).await?;
        let [x, y, z] = owner.position().map(|v| v.floor() as i32);
        let cell = [x + 2, y, z];
        aim(&mut owner, [x + 2, y - 1, z]).await?;
        owner.use_item_on([x + 2, y - 1, z], 1).await?;
        let shown = appeared(&mut owner).await?;
        placed(&engine, 1).await?;
        assert_eq!(stools(&engine, &owner, pinned.item)?, 0);
        let piece = engine.placed_furniture().remove(0);
        assert_eq!((piece.definition, piece.cell), (pinned.kind, cell));
        assert_eq!((piece.revision, piece.owner), (1, owner.uuid()));
        let barrier = engine.loaded_block_state(cell).context("unloaded")?;
        assert_ne!(barrier, 0);

        // A use runs the action that menus and items share.
        aim(&mut owner, cell).await?;
        owner.interact(shown).await?;
        let event = owner
            .wait_for(
                |e| matches!(e, BotEvent::Window(WindowPacket::Open { .. })),
                WAIT,
            )
            .await?;
        let BotEvent::Window(WindowPacket::Open { title, .. }) = event else {
            unreachable!()
        };
        assert_eq!(title, "Board");
        owner.disconnect().await?;
        engine.shutdown().await?;

        // The next run has the same piece and the same solid cell.
        let engine = start(root.path(), &pinned).await?;
        assert_eq!(engine.placed_furniture(), std::slice::from_ref(&piece));
        let mut owner = Bot::connect(engine.local_addr(), BotOptions::named("Owner")).await?;
        let mut guest = Bot::connect(engine.local_addr(), BotOptions::named("Guest")).await?;
        let shown = appeared(&mut owner).await?;
        assert_eq!(appeared(&mut guest).await?, shown);
        assert_eq!(engine.loaded_block_state(cell), Some(barrier));

        // Somebody else can neither take it nor walk through it.
        let [x, y, z] = owner.position();
        guest.move_to(x, y, z).await?;
        aim(&mut guest, cell).await?;
        guest.attack(shown).await?;
        guest
            .wait_for(
                |e| matches!(e, BotEvent::SystemMessage(text) if text == "This belongs to another player."),
                WAIT,
            )
            .await?;
        assert_eq!(engine.placed_furniture().len(), 1);
        let inside = |x: f64, z: f64| {
            let over = |at: f64, cell: i32| {
                at + 0.299 > f64::from(cell) && at - 0.299 < f64::from(cell + 1)
            };
            over(x, cell[0]) && over(z, cell[2])
        };
        let (x, y, z) = (f64::from(cell[0]), guest.position()[1], f64::from(cell[2]));
        // A correction interrupts the walk or arrives after it.
        let _ = guest.move_to(x + 0.5, y, z + 0.5).await;
        while inside(guest.position()[0], guest.position()[2]) {
            guest
                .wait_for(|e| matches!(e, BotEvent::PositionSync { .. }), WAIT)
                .await
                .context("the guest walked into the piece")?;
        }
        let players = engine.online_players();
        assert!(players.iter().all(|p| !inside(p.x, p.z)));

        // Not through a wall.
        let wall = async |block: &str| -> Result<()> {
            for y in [cell[1], cell[1] + 1] {
                let command = format!("setblock {} {y} {} {block}", cell[0] - 1, cell[2]);
                engine.run_console_command(&command).await?;
            }
            Ok(())
        };
        wall("minecraft:stone").await?;
        aim(&mut owner, cell).await?;
        owner.attack(shown).await?;
        owner
            .wait_for(
                |e| matches!(e, BotEvent::SystemMessage(text) if text == "Something is in the way."),
                WAIT,
            )
            .await?;
        assert_eq!(engine.placed_furniture().len(), 1);
        wall("minecraft:air").await?;

        // The owner takes it back and has the item once.
        aim(&mut owner, cell).await?;
        owner.attack(shown).await?;
        owner
            .wait_for(
                |e| matches!(e, BotEvent::EntitiesRemoved(ids) if ids.contains(&shown)),
                WAIT,
            )
            .await?;
        placed(&engine, 0).await?;
        assert_eq!(stools(&engine, &owner, pinned.item)?, 1);
        assert_eq!(engine.loaded_block_state(cell), Some(0));
        owner.disconnect().await?;
        guest.disconnect().await?;
        engine.shutdown().await?;
        Ok(())
    }
}
