//! A single linked account exercises every registered source. Keep no store,
//! service or session context alive across the simulated process restarts.

use std::{fs, path::PathBuf};

use atoll_ai::triage::{Assessment, Label, Uncertainty};
use atoll_control::{
    Queued,
    admission::Authority,
    settlement::{Answer, Caller, DeliveryRequest, Trigger, clock, ledger, receipts, records},
};
use atoll_moderation::{
    appeals, cases,
    decisions::{self, Confirmation},
    privacy::Subject as Moderated,
    support,
};
use atoll_ops::{
    assets, assist, privacy,
    uploads::{self, UploadKind, Uploads},
};
use atoll_store::{WriteTx, edits};
use atoll_types::{
    AccountId, NodeId,
    moderation::{SanctionKind, SanctionScope},
    sanctions::Issue,
    social::{FriendAction, FriendChange},
};

use super::*;

const OTHER: &str = "00000000-0000-4000-8000-000000000002";
const CONSOLE: Table<(NetworkId, InstanceId), Vec<Queued>> = Table::new("control.console", 1);

pub(super) struct Records {
    furniture: PathBuf,
    private: Vec<String>,
    previous: JobRef,
    notice: Timestamp,
}

impl Records {
    pub(super) async fn seed(host: &Host, f: &Fixture) -> Self {
        let subject = f.game.subject();
        let network = subject.network;
        let linked = host.linked(&f.account, network);
        // A prior self-service download gives both the export owner and the
        // operation history data belonging to the subject, not the operator.
        let previous =
            serde_json::from_value(host.change(&linked, "privacy.export", json!({})).await)
                .unwrap();
        host.finish(&linked, previous).await;

        let admin = host.staff(&f.owner, None);
        host.change(&admin, "role.assign", json!({
            "account_id": f.account.account_id, "scope": Scope::Network(network), "role": "admin"
        })).await;
        let creator = host.staff(&f.account, Some(network));
        let map = host
            .change(
                &creator,
                "map.create",
                json!({"generator":"void","name":"Arena"}),
            )
            .await;
        let head = map["branches"]["main"].clone();
        host.change(
            &creator,
            "map.comment",
            json!({
                "target":{"map":map["id"], "branch":"main", "revision":head},
                "change":{"action":"start","dimension":"minecraft:overworld",
                    "position":[0,64,0],"text":"hidden-pin"}
            }),
        )
        .await;
        let webhook = host.change(&creator, "webhook.create", json!({
            "url":"https://delivery.invalid/hidden-route", "description":"hidden-destination",
            "events":["map.release.published"]
        })).await;
        let uploads = Uploads::default();
        let send = |name: &str, body: &[u8]| {
            uploads
                .receive(
                    &host.store,
                    &creator.principal,
                    UploadKind::Asset,
                    Some(name.into()),
                    body,
                )
                .unwrap()
        };
        let asset = send(
            "hidden-name.json",
            br#"{"parent":"minecraft:item/generated","textures":{"layer0":"demo:item/ember"}}"#,
        );
        host.change(
            &creator,
            "asset.register",
            json!({
                "upload":asset.upload,"path":"demo:models/hidden-asset.json","used_as":"model"
            }),
        )
        .await;
        let pending = send("hidden-upload.json", b"hidden-bytes");

        let instance = f.game.session().destination.backend;
        let data = host.store.data_dir();
        let world = data.join(format!("node/dev/instances/{instance}/data/world"));
        fs::create_dir_all(&world).unwrap();
        fs::write(
            data.join("node/identity.json"),
            serde_json::to_vec(&("local", network, NodeId::generate(), "dev")).unwrap(),
        )
        .unwrap();
        let furniture = world.join("atoll-furniture.json");
        fs::write(
            &furniture,
            serde_json::to_vec(&json!({
                "format":"atoll:furniture-world/v1", "pieces":[
                    {"owner":subject.player, "cell":[1,2,3], "stage":{"kind":"ready"}},
                    {"owner":OTHER, "cell":[4,5,6], "stage":{"kind":"ready"}}
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        // The authority validates the actual session epoch against social
        // presence. Use its wire type without adding a test-only dependency.
        let member = serde_json::from_value(json!({
            "player":subject.player, "reference":f.reference, "epoch":f.game.session().epoch
        }))
        .unwrap();
        Authority::managed(host.store.clone(), network)
            .enqueue(member, "hub", &[])
            .unwrap();

        let now = Timestamp::now();
        let notice = now.checked_sub(Duration::from_secs(60)).unwrap();
        let branch = (
            creator.principal.scope.clone(),
            map["id"].as_str().unwrap().into(),
            "main".into(),
        );
        let head = serde_json::from_value(head).unwrap();
        let batch = host.store.blobs().put(b"hidden-edit").unwrap();
        let mut private = vec![
            webhook["secret"].as_str().unwrap().into(),
            pending.digest,
            asset.digest,
            f.other.to_string(),
            OTHER.into(),
            f.owner.account_id.to_string(),
            f.account.token.clone(),
            f.agent.clone(),
            f.game.session().epoch.to_string(),
            previous.job_id.to_string(),
        ];
        host.store
            .write(|tx| {
                let edit = edits::EditRow {
                    id: OperationId::generate(),
                    actor: f.account.account_id.to_string(),
                    at: now,
                    generation: 1,
                    published: false,
                    switched: None,
                    kind: edits::EditKind::Edit,
                    state: edits::EditState::Started,
                    plan: Value::Null,
                    total: 1,
                    batches: vec![batch],
                    skipped: None,
                    bytes: 11,
                };
                let number = edits::start(tx, &branch, head, &edit)?;
                edits::commit(tx, &branch, head, number, None)?;
                // These are the two durable envelopes normally inserted by a live
                // node. This fixture has a stopped world and no running server.
                let round = round(
                    1,
                    "OwnProfile",
                    &[(&subject.player.to_string(), 70), (OTHER, 90)],
                );
                tx.put(
                    RESULTS,
                    &(network, round.record.key.clone()),
                    &round,
                    Some(0),
                )?;
                let queued = |sequence, command: &str| Queued {
                    sequence,
                    generation: 1,
                    command: command.into(),
                    accepted_at: now,
                };
                let commands = vec![
                    queued(1, "tell OwnProfile hidden-command"),
                    queued(2, "say OtherProfile"),
                ];
                tx.put(CONSOLE, &(network, instance), &commands, Some(0))?;

                atoll_chat::privacy::erase(tx, network, f.reference, notice)?;
                atoll_social::commit(
                    tx,
                    network,
                    f.reference,
                    &atoll_social::Change::Friend(FriendChange {
                        target: f.other,
                        action: FriendAction::Block,
                    }),
                    now,
                )?;
                conversation(tx, f, now)?;
                moderation(tx, f, now, &mut private)?;
                part_balances(tx, f, now)?;
                part_records(tx, f, now)?;
                part_receipts(tx, f, now)?;
                part_alarms(tx, f, now)?;
                Ok(())
            })
            .unwrap();
        Self {
            furniture,
            private,
            previous,
            notice,
        }
    }

    pub(super) fn check_archive(&self, bytes: &[u8], sources: &[Value]) {
        let (data, guide) = unpack(bytes);
        let sections = data["sections"].as_object().unwrap();
        // Insights counts sessions without a player key. It has no entry of
        // this person that an archive could contain.
        let sources = sources
            .iter()
            .map(|name| name.as_str().unwrap())
            .filter(|name| *name != "insights");
        let mut expected = 0;
        for name in sources {
            assert!(sections.contains_key(name), "no archive data for {name}");
            expected += 1;
        }
        assert_eq!(sections.len(), expected, "unregistered archive data");
        let text = data.to_string();
        for marker in self.private.iter().map(String::as_str).chain([
            "hidden-",
            "OtherPerson",
            "OtherProfile",
            "sensitive-label",
            "fixture.expired",
        ]) {
            assert!(
                !text.contains(marker) && !guide.contains(marker),
                "private field disclosed"
            );
        }
        assert_eq!(sections["accounts"]["display_name"], "OwnAccount");
        assert!(sections["players"].to_string().contains("OwnProfile"));
        assert_eq!(sections["delegations"][0]["kind"], "agent");
        assert!(sections["audit"].to_string().contains("auth.login"));
        assert!(
            sections["operations"]
                .to_string()
                .contains("privacy.export")
        );
        assert_eq!(sections["exports"].as_array().unwrap().len(), 1);
        assert!(
            sections["kraken"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["role"] == "author")
        );
        assert_eq!(sections["social"]["blocked"], 1);
        assert_eq!(sections["chat"][0]["erased_at"], json!(self.notice));
        assert_eq!(sections["cases"][0]["role"], "subject");
        assert_eq!(sections["cases"][0]["status"], "claimed");
        assert_eq!(sections["sanctions"][0]["kind"], "warn");
        assert_eq!(sections["appeals"][0]["statement"], "Please review");
        assert!(sections["appeals"][0]["outcome"].is_null());
        assert_eq!(sections["assist_annotations"][0]["labels"], json!(["spam"]));
        let messages = sections["support"][0]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["body"], "My question");
        assert_eq!(
            sections["game_results"][0]["stats"],
            json!([{"stat":"best_ticks","delta":70}])
        );
        assert_eq!(sections["admission"][0]["activity"], "queue");
        assert_eq!(
            sections["world"],
            json!([{"furniture":[1,2,3],"owned":true,"pending":false}])
        );
        assert_eq!(sections["console"].as_array().unwrap().len(), 1);
        assert!(sections["console"][0]["accepted_at"].is_string());
        assert_eq!(sections["edits"][0]["state"], "done");
        assert_eq!(sections["part_alarms"], json!({"pending":2}));
        let money = sections["part_ledger"].as_array().unwrap();
        assert_eq!(money.len(), 2);
        assert!(money.iter().any(|row| row["balance"] == 10));
        assert!(money.iter().any(|row| row["amount"] == 10));
        assert!(money.iter().all(|row| row["currency"] == "test:tokens"));
        let activity = sections["part_receipts"].as_array().unwrap();
        assert_eq!(activity.len(), 1);
        assert_eq!(activity[0]["consumer"], "test.join");
        assert!(activity[0]["at"].is_string());
        let progress = sections["part_records"].as_array().unwrap();
        assert_eq!(progress.len(), 2);
        assert!(progress.iter().any(|row| row["value"]["points"] == 2));
        assert!(
            progress
                .iter()
                .any(|row| row["key"].is_null() && row["value"].is_null())
        );
        assert_eq!(sections["maps"][0]["activity"], "comment");
        assert_eq!(sections["assets"][0]["use"], "model");
        assert_eq!(sections["uploads"][0]["bytes"], 12);
        assert_eq!(
            sections["webhooks"],
            json!([{"state":"active","format":"atoll"}])
        );
    }

    pub(super) fn check_committed_store(&self, host: &Host, f: &Fixture) {
        let subject = f.game.subject();
        let network = subject.network;
        let player = subject.player;
        let account = f.account.account_id;
        let who = Moderated {
            network,
            player,
            reference: f.reference,
            account: Some(account),
        };
        let actors = [account.to_string(), f.reference.to_string()];
        host.store
            .read(|tx| {
                assert!(!atoll_social::privacy::discover(tx, network, f.reference)?);
                assert!(atoll_social::privacy::discover(tx, network, f.other)?);
                assert_eq!(clock::alarms_for_player(tx, network, f.reference)?, 0);
                assert_eq!(clock::alarms_for_player(tx, network, f.other)?, 1);
                assert!(!records::discover(tx, network, f.reference)?);
                assert!(records::discover(tx, network, f.other)?);
                assert!(!receipts::discover(tx, network, f.reference)?);
                assert!(receipts::discover(tx, network, f.other)?);
                assert!(!ledger::privacy::discover(
                    tx,
                    network,
                    &f.reference.to_string()
                )?);
                assert!(ledger::privacy::discover(
                    tx,
                    network,
                    &f.other.to_string()
                )?);
                assert!(
                    atoll_chat::privacy::notice(tx, network, f.reference)?.unwrap() > self.notice
                );
                assert!(!cases::privacy::discover(tx, who)?);
                assert!(!appeals::privacy::discover(tx, who)?);
                assert!(!atoll_moderation::privacy::discover(tx, who)?);
                assert!(!support::privacy::discover(tx, who)?);
                assert!(!assist::discover(tx, network, f.reference)?);
                assert!(!atoll_control::admission_privacy::discover(
                    tx, network, player
                )?);
                assert!(!atoll_kraken::privacy::discover(tx, account)?);
                assert!(!privacy::maps::discover(tx, &actors)?);
                assert!(!privacy::webhooks::discover(tx, account)?);
                assert!(!uploads::privacy::discover(tx, account)?);
                assert!(!assets::privacy::discover(tx, &actors)?);
                assert!(!edits::discover(tx, &actors)?);
                assert!(!privacy::has_activity(
                    tx,
                    (network, player),
                    f.reference,
                    Some(account)
                )?);
                // Check this before the independent maintenance sweep, which
                // can expire the bystander's command on a slow machine.
                let commands = tx
                    .get(CONSOLE, &(network, f.game.session().destination.backend))?
                    .unwrap()
                    .value;
                assert!(commands[0].command.is_empty());
                assert_eq!(commands[1].command, "say OtherProfile");
                let rounds = tx.scan(RESULTS)?;
                assert_eq!(rounds.len(), 1);
                let record = &rounds[0].1.value.record;
                assert_eq!(record.stats.len(), 1);
                assert_eq!(record.stats[0].player, OTHER);
                assert!(record.summary.is_empty() && record.winner.is_none());
                assert!(
                    tx.get(
                        Table::<JobId, Value>::new("privacy.files", 1),
                        &self.previous.job_id
                    )?
                    .is_none()
                );
                Ok(())
            })
            .unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&self.furniture).unwrap()).unwrap();
        assert_eq!(saved["pieces"][0]["owner"], json!(player));
    }

    pub(super) fn check_erased_world(&self) {
        let saved: Value = serde_json::from_slice(&fs::read(&self.furniture).unwrap()).unwrap();
        assert_eq!(saved["pieces"].as_array().unwrap().len(), 2);
        // The engine represents an unowned piece with the nil UUID.
        assert_eq!(saved["pieces"][0]["owner"], json!(uuid::Uuid::nil()));
        assert_eq!(saved["pieces"][1]["owner"], OTHER);
    }
}

fn part_alarms(tx: &mut WriteTx, f: &Fixture, at: Timestamp) -> atoll_store::Result<()> {
    let network = f.game.subject().network;
    let deadline = u64::try_from(at.into_jiff().as_millisecond()).unwrap() + 86_400_000;
    for (name, body) in [
        ("hidden-first".to_owned(), json!([f.reference, f.other])),
        (format!("hidden-{}", f.reference), json!("hidden-body")),
        ("hidden-other".to_owned(), json!(f.other)),
    ] {
        clock::set(
            tx,
            network,
            "test.part",
            &name,
            Some(deadline),
            &body.to_string(),
        )?;
    }
    Ok(())
}

fn part_receipts(tx: &mut WriteTx, f: &Fixture, at: Timestamp) -> atoll_store::Result<()> {
    for (id, caller, output) in [
        ("hidden-first", f.reference, json!("hidden-answer")),
        ("hidden-second", f.other, json!(f.reference)),
        ("hidden-third", f.other, json!(null)),
    ] {
        let request = DeliveryRequest {
            network: f.game.subject().network,
            generation: 1,
            consumer: "test.join".into(),
            trigger: Trigger {
                id: id.into(),
                kind: "atoll.interaction.accepted".into(),
                version: 1,
                source: "test.part".into(),
                occurred_at: u64::try_from(at.into_jiff().as_millisecond()).unwrap(),
                body: json!({}),
                proof: None,
            },
            caller: Caller::Player(caller),
            subject: Some(caller),
            pins: None,
            arguments: json!({}),
        };
        let answer = Answer {
            output,
            messages: vec!["hidden-message".into()],
            movements: vec![],
        };
        receipts::save(tx, &request, &answer, at)?;
    }
    Ok(())
}

fn part_records(tx: &mut WriteTx, f: &Fixture, at: Timestamp) -> atoll_store::Result<()> {
    let network = f.game.subject().network;
    let item = serde_json::from_value(json!({
        "kind":"state", "id":"test.progress", "file":"state.json", "retention_days":30,
        "key":[{"name":"member","kind":"player"},{"name":"stage","kind":"number"}]
    }))?;
    let definition = serde_json::from_value(json!({
        "version":1, "players":["/helper"],
        "json_schema":{
            "type":"object", "additionalProperties":false,
            "properties":{"points":{"type":"integer"},"helper":{"type":"string"}}
        }
    }))?;
    let state = records::State::new(network, "test.part", &item, &definition)?;
    for (member, stage, value) in [
        (f.reference, 1, json!({"points":2})),
        (f.other, 1, json!({"points":3})),
        (f.other, 2, json!({"points":4, "helper":f.reference})),
    ] {
        let row = state.get(tx, &json!({"member":member, "stage":stage}))?;
        state.change(tx, &row, Some(value), None, at)?;
    }
    Ok(())
}

fn part_balances(tx: &mut WriteTx, f: &Fixture, at: Timestamp) -> atoll_store::Result<()> {
    let network = f.game.subject().network;
    let ms = u64::try_from(at.into_jiff().as_millisecond()).unwrap();
    for (reference, amount, enrolment) in [
        (f.reference, 10, "hidden-enrolment"),
        (f.other, 20, "hidden-other"),
    ] {
        let reward = serde_json::from_value(json!({
            "grants": [{"kind":"currency", "currency":"test:tokens", "amount":amount}]
        }))?;
        ledger::Ledger::new(network, "test.part", 100, ms).pay(
            tx,
            enrolment,
            "completion",
            &reference.to_string(),
            &reward,
        )?;
    }
    Ok(())
}

fn conversation(tx: &mut WriteTx, f: &Fixture, at: Timestamp) -> atoll_store::Result<()> {
    let net = f.game.subject().network;
    let staff = support::Actor {
        account: f.owner.account_id,
        assigns: true,
    };
    let ticket = support::send(
        tx,
        net,
        f.reference,
        OperationId::generate(),
        "My question",
        support::Via::Game,
        at,
    )?
    .ticket;
    let revision = support::thread(tx, net, ticket, staff, None, 10)?
        .ticket
        .revision;
    support::change(tx, net, ticket, revision, staff, support::Step::Claim, at)?;
    support::reply(
        tx,
        net,
        ticket,
        staff.account,
        OperationId::generate(),
        "hidden-reply",
        at,
    )?;
    support::note(
        tx,
        net,
        ticket,
        staff.account,
        OperationId::generate(),
        "hidden-note",
        at,
    )?;
    Ok(())
}

fn moderation(
    tx: &mut WriteTx,
    f: &Fixture,
    at: Timestamp,
    private: &mut Vec<String>,
) -> atoll_store::Result<()> {
    let net = f.game.subject().network;
    let issuer = f.owner.account_id;
    let reviewer = AccountId::generate();
    let policy = NetworkPolicy {
        staff: [issuer, reviewer]
            .map(|id| (id, RoleLimits::network(2, 3600)))
            .into(),
        bindings: Default::default(),
    };
    configure(tx, net, &policy, 0)?;
    let case = cases::open(
        tx,
        net,
        issuer,
        f.reference,
        "hidden-report".into(),
        &[],
        at,
    )?
    .case_id;
    let revision = cases::get(tx, net, case)?.revision;
    assist::append(
        tx,
        net,
        case,
        assist::Annotation {
            number: 0,
            advisory: true,
            evidence: false,
            assessment: Assessment {
                score: 40,
                labels: vec![Label::Spam],
                summary: "hidden-summary".into(),
                uncertainty: Uncertainty::Medium,
                sources: vec![0],
            },
            sources: vec![assist::SourceRef {
                kind: "report".into(),
                reference: revision.to_string(),
            }],
            provider: atoll_ai::ProviderKind::Local,
            model: "fixture".into(),
            case_revision: revision,
            requested_by: issuer.to_string(),
            at,
            review: None,
        },
    )?;
    let confirmation = |id| Confirmation {
        requester: id,
        reviewer: id,
        permanent: false,
    };
    let issue = Issue {
        subject: f.reference,
        expected_revision: 0,
        case_id: case,
        reason: "hidden-reason".into(),
        address: None,
        kind: SanctionKind::Warn,
        scope: SanctionScope::Network,
        explanation: Explanation::plain("hidden-explanation"),
        starts_at: at,
        expires_at: None,
    };
    let sanction = decisions::commit(
        tx,
        net,
        confirmation(issuer),
        decisions::Change::Issue(&issue),
        at,
    )?
    .id;
    let appeal = appeals::file(
        tx,
        net,
        f.reference,
        sanction,
        "Please review",
        appeals::Via::Web,
        at,
    )?;
    let revision = cases::get(tx, net, case)?.revision;
    cases::edit(tx, net, case, revision, reviewer, cases::Edit::Claim, at)?;
    // Leave the appeal undecided. The erasure must also close its case.
    private.extend([
        case.to_string(),
        reviewer.to_string(),
        sanction.to_string(),
        appeal.id.to_string(),
    ]);
    Ok(())
}
