//! Lose the entire source installation between an approved erasure and recovery.

use std::{fs, path::Path, process::Command, time::Duration};

use anyhow::Result;
use atoll_auth::{
    Authenticator, Issued, Scope,
    players::{PlayerSession, Subject},
    privacy::Retention,
};
use atoll_kraken::{DraftId, DraftStatus, Kraken};
use atoll_moderation::cases::{self, Edit, Filing, Reporter, Resolution};
use atoll_ops::{
    Call, Context, Mode, Plan, PrincipalKind, Registry,
    jobs::{Job, JobRef, State},
    moderation_staff::StaffAccounts,
    privacy::{ExceptionId, Grounds},
    social::PlayerReferences,
};
use atoll_store::{
    ReadTransaction, Storage, Store,
    backup::{BackupOptions, REPLAY, RecoveryKey, Repository, checkpoint_digest},
};
use atoll_types::{
    AccountId, CaseId, ErrorCode, InstanceId, NetworkId, NodeId, OperationId, PlayerId, Timestamp,
    chat::{
        CaseSnapshot, DeliveryRecord, Dispatch, Displayed, Evidence, MessageId, Outcome,
        Presentation, Representation,
    },
    players::{Destination, PlayerRef, Profile},
};
use serde_json::{Value, json};

use super::{command, printed, refused, start_host_with_studio};

async fn change(registry: &Registry, actor: &Context, op: &str, input: Value) -> Result<Value> {
    let request = Call {
        input,
        mode: Mode::Plan,
        plan_id: None,
    };
    let plan: Plan = serde_json::from_value(
        registry
            .dispatch(&actor.fresh(), op, request.clone())
            .await?,
    )?;
    let approved = actor.fresh().with_approval(&plan, &actor.principal);
    let apply = Call {
        mode: Mode::Apply,
        plan_id: Some(plan.plan_id),
        ..request
    };
    Ok(registry.dispatch(&approved, op, apply).await?)
}

fn staff(auth: &Authenticator, owner: &Issued, network: Option<NetworkId>) -> Result<Context> {
    let principal = auth.authenticate(
        &owner.token,
        PrincipalKind::Staff,
        network.map(Scope::Network),
    )?;
    Ok(auth.context(principal))
}

async fn lookup(registry: &Registry, staff: &Context) -> Result<Value, atoll_types::ApiError> {
    let request = Call {
        input: json!({"name":"Fixture"}),
        ..Call::default()
    };
    registry
        .dispatch(&staff.fresh(), "player.lookup", request)
        .await
}

async fn linked_player(
    auth: &Authenticator,
    registry: &Registry,
    owner: &Issued,
    network: NetworkId,
) -> Result<(Issued, PlayerSession, PlayerRef)> {
    let password = OperationId::generate().to_string();
    let admin = staff(auth, owner, None)?;
    let input = json!({"handle":"sample", "display_name":"Sample", "password":password});
    let id = change(registry, &admin, "account.create", input).await?;
    change(
        registry,
        &admin,
        "role.assign",
        json!({"account_id":id, "role":"viewer"}),
    )
    .await?;
    auth.reset_password("sample", &password)?;
    let user = auth.login("sample", &password, "fixture")?;
    let game = auth.player_login(
        Subject {
            network,
            player: PlayerId(uuid::Uuid::from_u128(1)),
        },
        Profile {
            name: "Fixture".into(),
            skin: None,
        },
        Destination {
            proxy: InstanceId::generate(),
            backend: InstanceId::generate(),
            world: "lobby".into(),
        },
    )?;
    let operator = staff(auth, owner, Some(network))?;
    let reference: PlayerRef = serde_json::from_value(lookup(registry, &operator).await?)?;
    let proof = auth.verify_external(network, "atoll", &user.token)?;
    let challenge = change(
        registry,
        &operator.fresh().with_service(proof),
        "player.link.start",
        json!({"reference":reference, "provider":"atoll"}),
    )
    .await?;
    let code = challenge["confirmation"].as_str().unwrap();
    change(
        registry,
        &operator
            .fresh()
            .with_service(game.link_decision(code, true)),
        "player.link.confirm",
        json!({"reference":reference, "confirmation":code, "accept":true}),
    )
    .await?;
    Ok((user, game, reference))
}

fn report(subject: PlayerRef, at: Timestamp) -> Result<Filing> {
    let statement = CaseId::generate();
    let reporter = PlayerRef::generate();
    let evidence = Evidence {
        dispatch: Dispatch {
            record: DeliveryRecord {
                id: MessageId::generate(),
                at,
                sender: subject,
                channel: "public".into(),
                configuration_revision: 0,
                filter: "default".into(),
                filter_revision: 1,
                outcomes: vec![Outcome::Attempted, Outcome::Delivered],
                delivered: 1,
            },
            displayed: vec![Displayed {
                display: Representation {
                    text: "fixture evidence".into(),
                    presentation: Presentation::Unsigned,
                },
                recipients: vec![reporter],
            }],
        },
        held_text: None,
    };
    let sealed = serde_json::to_vec(&(statement, at, &evidence))?;
    Ok(Filing {
        statement,
        reporter: Reporter::Player(reporter),
        subject,
        reason: "Review".into(),
        evidence: vec![CaseSnapshot {
            case_id: statement,
            frozen_at: at,
            evidence,
            digest: blake3::hash(&sealed).to_hex().to_string(),
        }],
        at,
    })
}

fn closed_case(
    store: &Store,
    network: NetworkId,
    owner: AccountId,
    subject: PlayerRef,
) -> Result<CaseId> {
    let now = Timestamp::now();
    let filing = report(subject, now)?;
    Ok(store.write(|tx| {
        let id = cases::report(tx, network, filing)?.case_id;
        let revision = cases::get(tx, network, id)?.revision;
        let claimed = cases::edit(tx, network, id, revision, owner, Edit::Claim, now)?;
        let resolution = Edit::Resolve(Resolution::NoAction, "Reviewed".into());
        cases::edit(tx, network, id, claimed.revision, owner, resolution, now)?;
        Ok(id)
    })?)
}

struct Fixture {
    before: String,
    after: String,
    password: String,
    owner: Issued,
    user: Issued,
    game: PlayerSession,
    reference: PlayerRef,
    draft: DraftId,
    retained: CaseId,
    removed: CaseId,
    hold: ExceptionId,
    review: Timestamp,
}

const SURVIVAL: &str = "node/dev/instances";

/// A stopped survival server with its last save and the copy that an upgrade
/// keeps. Both hold the inventory of the player who will be erased.
fn survival(data: &Path, network: NetworkId, player: PlayerId) -> Result<()> {
    let files = data
        .join(SURVIVAL)
        .join(InstanceId::generate().to_string())
        .join("data");
    let control = files.join("world/.atoll");
    let saves = control.join("checkpoints");
    let save = saves.join("new");
    let inventory = format!("players/data/{player}.dat");
    for world in [&files.join("world"), &save] {
        fs::create_dir_all(world.join("players/data"))?;
        fs::write(world.join(&inventory), "items")?;
        fs::write(world.join("level.dat"), "terrain")?;
    }
    let digest = checkpoint_digest(&save)?;
    let save = saves.join(&digest);
    fs::rename(saves.join("new"), &save)?;
    fs::write(control.join("generation"), "1")?;
    fs::write(
        control.join("CURRENT"),
        format!("generation = 1\ndigest = \"{digest}\"\n"),
    )?;
    let kept = files.join(format!("rollout-checkpoint/1-{digest}"));
    fs::create_dir_all(kept.join("players/data"))?;
    for file in [inventory.as_str(), "level.dat"] {
        fs::copy(save.join(file), kept.join(file))?;
    }
    fs::write(
        data.join("node/identity.json"),
        serde_json::to_vec(&("local", network, NodeId::generate(), "dev"))?,
    )?;
    Ok(())
}

/// Files below a folder with this file name.
fn named(dir: &Path, name: &str) -> Result<usize> {
    let mut found = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        found += usize::from(entry.file_name() == name);
        if entry.file_type()?.is_dir() {
            found += named(&entry.path(), name)?;
        }
    }
    Ok(found)
}

async fn seed(data: &Path, repository: &Path, key_file: &Path) -> Result<Fixture> {
    let store = Store::open(data)?;
    store.run_migrations(atoll_auth::STORE_MIGRATIONS)?;
    let auth = Authenticator::new(store.clone());
    let registry = atoll_auth::registry()?;
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password)?;
    let owner = auth.login("owner", &password, "fixture")?;
    let key = RecoveryKey::generate()?;
    fs::write(key_file, key.encode().as_bytes())?;
    change(
        &registry,
        &staff(&auth, &owner, None)?,
        "backup.configure",
        json!({"repository": repository, "recipient": key.recipient().to_string()}),
    )
    .await?;
    let repo = Repository::open(repository)?;
    let options = BackupOptions {
        dedup_key: zeroize::Zeroizing::new([7; 32]),
        max_bytes: None,
        created_at: None,
    };
    let network = NetworkId::generate();
    let (user, game, reference) = linked_player(&auth, &registry, &owner, network).await?;
    let player = game.subject().player;
    survival(data, network, player)?;
    let inventory = format!("{player}.dat");
    let draft = Kraken::new(store.clone(), network)
        .create_draft("dev", "Draft", user.account_id)?
        .id;
    let retained = closed_case(&store, network, owner.account_id, reference)?;
    let removed = closed_case(&store, network, owner.account_id, reference)?;
    auth.authenticate(&user.token, PrincipalKind::Staff, None)?;
    auth.player_context(&game)?;
    let before = store.backup(&repo, &options)?.id;

    // The generation predates both the legal hold and the erasure it limits.
    let review = Timestamp::now()
        .checked_add(Duration::from_secs(3 * 86400))
        .unwrap();
    let hold = store.write(|tx| {
        Ok(Retention::current(tx)?.protect(
            tx,
            "cases",
            &(network, retained),
            Grounds::LegalObligation,
            review,
            None,
        )?)
    })?;
    let operator = staff(&auth, &owner, Some(network))?;
    let request = json!({"reference": reference, "reason":"subject_request"});
    let job: JobRef =
        serde_json::from_value(change(&registry, &operator, "privacy.erase", request).await?)?;
    loop {
        let call = Call {
            input: json!(job),
            ..Call::default()
        };
        let status: Job = serde_json::from_value(
            registry
                .dispatch(&operator.fresh(), "job.get", call)
                .await?,
        )?;
        if status.state == State::Committed {
            break;
        }
        assert!(
            matches!(status.state, State::Queued | State::Running),
            "{status:?}"
        );
        if !registry.run_job_step(&store, |owner| auth.job_context(owner))? {
            // The records are gone. The files of the stopped server follow
            // with the next maintenance, which also finishes the job.
            assert_eq!(status.progress, 99);
            registry.run_maintenance(&store, Timestamp::now())?;
        }
    }
    assert_eq!(named(&data.join(SURVIVAL), &inventory)?, 0);
    // A loss right after the job commits must be recoverable, too.
    assert_eq!(repo.verify_erasures(&before, &key)?, 1);
    let after = store.backup(&repo, &options)?.id;
    Ok(Fixture {
        before,
        after,
        password,
        owner,
        user,
        game,
        reference,
        draft,
        retained,
        removed,
        hold,
        review,
    })
}

/// Sign in over the API with the password of the backup.
async fn sign_in(base: &str, f: &Fixture) -> Result<String> {
    let visitor = atoll_client::Client::new(base)?;
    let input = json!({"handle":"owner", "password":f.password});
    let plan = visitor.plan("auth.login", &input).await?;
    let issued = visitor
        .apply::<Value>("auth.login", &input, plan.plan_id, None)
        .await?;
    Ok(issued.output["token"].as_str().unwrap().into())
}

async fn inspect(data: &Path, f: &Fixture) -> Result<()> {
    let store = Store::open(data)?;
    let auth = Authenticator::new(store.clone());
    let owner = auth.login("owner", &f.password, "fixture")?;
    let network = f.game.subject().network;
    let registry = atoll_auth::registry()?;
    let operator = staff(&auth, &owner, Some(network))?;
    assert!(auth.player_context(&f.game).is_err());
    assert!(
        auth.authenticate(&f.user.token, PrincipalKind::Staff, None)
            .is_err()
    );
    assert!(StaffAccounts::names(&auth, f.user.account_id)?.is_none());
    assert!(PlayerReferences::names(&auth, network, f.reference)?.is_none());
    assert_eq!(
        lookup(&registry, &operator).await.unwrap_err().code,
        ErrorCode::NotFound
    );
    store.read(|tx| {
        assert!(tx.scan(REPLAY)?.is_empty());
        assert!(!atoll_kraken::privacy::discover(tx, f.user.account_id)?);
        let case = cases::get(tx, network, f.retained)?;
        assert_eq!(case.evidence.len(), 1);
        assert!(case.intact(&case.evidence[0]));
        assert_eq!(
            case.evidence[0].evidence.dispatch.displayed[0].display.text,
            "fixture evidence"
        );
        assert!(cases::get(tx, network, f.removed).is_err());
        Ok(())
    })?;
    assert_eq!(
        Kraken::new(store, network).draft(f.draft)?.status,
        DraftStatus::Discarded
    );
    let admin = staff(&auth, &owner, None)?;
    let report = registry
        .dispatch(&admin, "privacy.retention.preview", Call::default())
        .await?;
    let hold = report["protected"]
        .as_array()
        .unwrap()
        .iter()
        .find(|hold| hold["id"] == json!(f.hold))
        .unwrap();
    assert_eq!(hold["source"], "cases");
    assert_eq!(hold["reason"], "legal_obligation");
    assert_eq!(hold["review_at"], json!(f.review));
    Ok(())
}

fn restore(repo: &Path, key: &Path, generation: &str, target: &Path) -> Command {
    let mut cli = command();
    cli.args(["restore", "--json", "--repository"])
        .arg(repo)
        .arg("--recovery-key")
        .arg(key)
        .args(["--generation", generation])
        .arg("--target")
        .arg(target);
    cli
}

#[tokio::test]
async fn restore_enforces_later_erasures_before_the_first_request() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = root.path().join("control");
    let repo = root.path().join("repository");
    let key = root.path().join("recovery");
    let f = seed(&data, &repo, &key).await?;
    fs::remove_dir_all(&data)?;

    let newer = root.path().join("newer");
    let report = printed(&restore(&repo, &key, &f.after, &newer).output()?);
    assert_eq!(report["erasures_staged"], 0);
    assert!(report["erasure_warning"].is_null());
    inspect(&newer, &f).await?;

    let report = printed(&restore(&repo, &key, &f.before, &data).output()?);
    assert_eq!(report["erasures_staged"], 1);
    assert!(report["erasure_warning"].is_null());
    // The live world, its last save and the copy kept by an upgrade.
    let servers = data.join(SURVIVAL);
    let inventory = format!("{}.dat", f.game.subject().player);
    assert_eq!(named(&servers, &inventory)?, 3);
    let offline = root.path().join("detached");
    fs::rename(&repo, &offline)?;
    let (server, base) = start_host_with_studio(&data, false, false, None, 23517);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()?;
    let request = |token: &str| {
        client
            .get(format!("{base}/v1/operations"))
            .header("cookie", format!("atoll_session={token}"))
    };
    // The backup may hold a session that ended since, so nobody stays signed
    // in. The password is the one of the backup.
    for ended in [&f.user, &f.owner] {
        assert_eq!(
            request(&ended.token).send().await?.status(),
            reqwest::StatusCode::UNAUTHORIZED
        );
    }
    let owner = sign_in(&base, &f).await?;
    assert_eq!(
        request(&owner).send().await?.status(),
        reqwest::StatusCode::OK
    );
    // Nothing can open a restored world before the host answers.
    assert_eq!(named(&servers, &inventory)?, 0);
    assert_eq!(named(&servers, "level.dat")?, 3);
    drop(server);
    inspect(&data, &f).await?;

    fs::remove_file(offline.join("erasures.json"))?;
    let target = root.path().join("missing");
    let mut cli = restore(&offline, &key, &f.before, &target);
    let error = refused(&cli.output()?, 6);
    assert!(error.message.contains("--allow-missing-erasures"));
    let report = printed(&cli.arg("--allow-missing-erasures").output()?);
    assert!(
        report["erasure_warning"]
            .as_str()
            .is_some_and(|warning| !warning.is_empty())
    );
    Ok(())
}
