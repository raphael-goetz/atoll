//! Exercise the installer and the same release graph the workers consume.
//! Only game evidence is supplied directly at this boundary. The source
//! adapters have their own tests for the underlying roster and visit checks.

use atoll_auth::{
    Authenticator, Scope,
    players::{Subject, console::reference},
};
use atoll_control::settlement::{Caller, DeliveryRequest, Evidence, Pins, Trigger};
use atoll_kraken::{
    DraftEdit, Kraken,
    builtin::{BindingCatalog, MapImport, REWARD},
};
use atoll_ops::{
    Call, Mode, Plan, PrincipalKind,
    auth::PartAuthority,
    uploads::{UploadKind, Uploads},
};
use atoll_store::{Storage, Store, WriteTx};
use atoll_types::{
    AccountId, ApiError, ContentId, InstanceId, NetworkId, OperationId, PlayerId, ReleaseId,
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

include!("../../../../../atoll-ops/tests/support/reviewed_world.rs");
include!("../../../../../atoll-ops/tests/support/part_check.rs");

// Keep the installation generation constant when a reviewer loses a right.
// The worker must check the reviewer's live grants in the committing writer.
pub(super) struct Reviewer {
    pub(super) auth: Authenticator,
    pub(super) revoked: AtomicBool,
}

impl PartAuthority for Reviewer {
    fn grants(
        &self,
        tx: &WriteTx,
        reviewer: &str,
        network: NetworkId,
    ) -> Result<BTreeSet<String>, ApiError> {
        let mut grants = self.auth.grants(tx, reviewer, network)?;
        if self.revoked.load(Ordering::SeqCst) {
            grants.remove("rewards.settle");
        }
        Ok(grants)
    }

    fn withdraw(
        &self,
        tx: &mut WriteTx,
        network: NetworkId,
        rights: &BTreeSet<String>,
    ) -> Result<(), ApiError> {
        self.auth.withdraw(tx, network, rights)
    }
}

pub(super) type Files = BTreeMap<String, Vec<u8>>;

/// The example as an author hands it over.
pub(super) fn folder() -> Files {
    files("examples/parts/beacon-quests")
}

pub(super) fn files(folder: &str) -> Files {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    atoll_part::read_folder(&root.join(folder)).unwrap()
}

/// Somebody who has been on this network.
pub(super) fn visitor(store: &Store, network: NetworkId) -> anyhow::Result<PlayerRef> {
    let subject = Subject {
        network,
        player: PlayerId(uuid::Uuid::new_v4()),
    };
    let profile = Profile {
        name: "Visitor".into(),
        skin: None,
    };
    let lobby = Destination {
        proxy: InstanceId::generate(),
        backend: InstanceId::generate(),
        world: "lobby".into(),
    };
    Authenticator::new(store.clone()).player_login(subject, profile, lobby)?;
    Ok(store.read(|tx| Ok(reference(tx, subject)?))?)
}

fn content(store: &Store, network: NetworkId) -> Kraken {
    let cms = Kraken::new(store.clone(), network).with_binding_permissions(["cms.write"]);
    with_part_check(cms, store.clone())
}

pub(super) fn publish(cms: &Kraken, name: &str, edits: &[DraftEdit]) -> anyhow::Result<ReleaseId> {
    let reviewer = AccountId::generate();
    let mut draft = cms.create_draft("dev", name, reviewer)?;
    for edits in edits.chunks(50) {
        draft = cms.save_draft(draft.id, draft.edit_version, edits)?;
    }
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    Ok(cms.publish(draft.id, candidate.digest, reviewer)?.release)
}

/// Install a part with every right that it asks for, publish what it brings
/// and return the content of this network with the generation of its parts.
pub(super) async fn install(
    store: &Store,
    network: NetworkId,
    files: &Files,
) -> anyhow::Result<(Kraken, u64)> {
    let auth = Authenticator::new(store.clone());
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password)?;
    let session = auth.login("owner", &password, "test")?;
    let staff = auth.authenticate(
        &session.token,
        PrincipalKind::Staff,
        Some(Scope::Network(network)),
    )?;
    let ctx = auth.context(staff);
    let registry = atoll_auth::registry()?;
    let bytes = atoll_part::encode_folder(files)?;
    let upload = Uploads::default().receive(
        store,
        &ctx.principal,
        UploadKind::Part,
        None,
        bytes.as_slice(),
    )?;
    let mut call = Call {
        mode: Mode::Plan,
        input: json!({"upload":upload.upload.unwrap()}),
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&ctx.fresh(), "part.install", call.clone())
            .await?,
    )?;
    call.mode = Mode::Apply;
    call.plan_id = Some(plan.plan_id);
    let approved = ctx.fresh().with_approval(&plan, &ctx.principal);
    let installed = registry.dispatch(&approved, "part.install", call).await?;
    let cms = content(store, network);
    let import = cms.draft(serde_json::from_value(installed["draft_id"].clone())?)?;
    let candidate = cms.submit_draft(import.id, import.edit_version)?;
    cms.publish(import.id, candidate.digest, AccountId::generate())?;
    cms.register_builtins(&BindingCatalog::default())?;
    Ok((cms, installed["generation"].as_u64().unwrap()))
}

pub(super) struct Quest {
    pub(super) network: NetworkId,
    pub(super) player: PlayerRef,
    pub(super) pins: Pins,
    pub(super) place: ContentId,
    map: ContentId,
    generation: u64,
}

impl Quest {
    pub(super) async fn install(
        store: &Store,
        network: NetworkId,
        player: PlayerRef,
        files: Files,
    ) -> anyhow::Result<Self> {
        let (cms, generation) = install(store, network, &files).await?;
        let world = reviewed_world(store, network);
        let map = cms.import_map(
            "reviewer",
            world.candidate.map,
            world.id,
            MapImport::New("test:island".parse()?),
        )?;
        let fixture: Value = serde_json::from_slice(&files["tests/lighthouse.json"])?;
        let reward = cms.create("test:reward".parse()?, REWARD, 1, fixture["reward"].clone())?;
        let place = cms.create(
            "test:place".parse()?,
            "trail.place",
            1,
            json!({"map":map.id,"marker":"beacon"}),
        )?;
        let mut payload = fixture["quest"].clone();
        payload["reward"] = json!(reward.id);
        payload["steps"][0]["map"] = json!(map.id);
        payload["steps"][1]["map"] = json!(map.id);
        payload["steps"][1]["place"] = json!(place.id);
        // Two wins make an accidental replay visible as a skipped step.
        let mut second = payload["steps"][0].clone();
        second["id"] = json!("second");
        payload["steps"].as_array_mut().unwrap().insert(1, second);
        let quest = cms.create("test:trip".parse()?, "trail.quest", 1, payload)?;
        let release = publish(&cms, "Two wins", &[DraftEdit::Pin(quest.reference())])?;
        Ok(Self {
            network,
            player,
            map: map.id,
            place: place.id,
            generation,
            pins: Pins {
                release,
                root: quest.reference(),
                family: "trail.quest".into(),
            },
        })
    }

    /// Publish the quest under another title. Whoever starts it now plays
    /// this version.
    pub(super) fn revise(&self, store: &Store, title: &str) -> anyhow::Result<Pins> {
        let cms = content(store, self.network);
        let quest = cms.get(self.pins.root.id, None)?.unwrap();
        let mut payload = quest.payload;
        payload["title"] = json!(title);
        let quest = cms.update(quest.id, quest.revision, 1, payload)?;
        Ok(Pins {
            release: publish(&cms, title, &[DraftEdit::Pin(quest.reference())])?,
            root: quest.reference(),
            family: quest.schema,
        })
    }

    /// Take the quest out of the content.
    pub(super) fn retire(&self, store: &Store) -> anyhow::Result<()> {
        let edit = DraftEdit::Remove(self.pins.root.id);
        publish(&content(store, self.network), "No quest", &[edit])?;
        Ok(())
    }

    /// Publish so many copies of the quest beside it.
    pub(super) fn copy(&self, store: &Store, count: usize) -> anyhow::Result<ReleaseId> {
        let cms = content(store, self.network);
        let quest = cms.get(self.pins.root.id, None)?.unwrap();
        let mut edits = Vec::new();
        for n in 0..count {
            let key = format!("test:copy_{n}").parse()?;
            let copy = cms.create(key, "trail.quest", 1, quest.payload.clone())?;
            edits.push(DraftEdit::Pin(copy.reference()));
        }
        publish(&cms, "Copies", &edits)
    }

    /// A quest that somebody has written, but nobody has published.
    pub(super) fn draft(&self, store: &Store) -> anyhow::Result<ContentId> {
        let cms = content(store, self.network);
        let quest = cms.get(self.pins.root.id, None)?.unwrap();
        let key = "test:secret".parse()?;
        Ok(cms.create(key, "trail.quest", 1, quest.payload)?.id)
    }

    pub(super) fn interaction(&self, action: &str) -> DeliveryRequest {
        DeliveryRequest {
            network: self.network,
            generation: self.generation,
            consumer: format!("trail.{action}"),
            trigger: Trigger {
                id: OperationId::generate().to_string(),
                kind: "atoll.interaction.accepted".into(),
                version: 1,
                source: ContentId::generate().to_string(),
                occurred_at: at(),
                proof: None,
                body: json!({"entry":self.pins.root.id,"action":action,"map":self.map,"place":self.place}),
            },
            caller: Caller::Player(self.player),
            subject: Some(self.player),
            pins: Some(self.pins.clone()),
            arguments: json!({}),
        }
    }

    pub(super) fn win(&self, arena: InstanceId, round: u32) -> DeliveryRequest {
        DeliveryRequest {
            network: self.network,
            generation: self.generation,
            consumer: "trail.advance".into(),
            trigger: Trigger {
                id: format!("round/{arena}/{round}"),
                kind: "atoll.round.confirmed".into(),
                version: 1,
                source: arena.to_string(),
                occurred_at: at(),
                proof: Some(Evidence {
                    kind: "atoll.round.result".into(),
                    version: 1,
                    body: json!({
                        "game":"test.game","instance":arena,"release":self.pins.release,
                        "match":1,"generation":1,"round":round
                    }),
                }),
                body: json!({"outcome":"win","map":self.map}),
            },
            caller: Caller::Part("atoll.round".into()),
            subject: Some(self.player),
            pins: Some(self.pins.clone()),
            arguments: json!({}),
        }
    }
}

pub(super) fn at() -> u64 {
    u64::try_from(atoll_types::Timestamp::now().into_jiff().as_millisecond()).unwrap()
}
