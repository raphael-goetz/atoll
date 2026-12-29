use std::{
    cell::Cell,
    sync::atomic::{AtomicUsize, Ordering},
};

use serde::de::DeserializeOwned;
use serde_json::json;

use super::*;
use atoll_ops::{
    Call, PrincipalKind,
    privacy::{POLICY, Policy},
};
use atoll_store::{
    Record, Snapshot, Storage, Store, StoreMigration, Table, View, WriteTransaction,
};
use atoll_types::{
    InstanceId, OperationId,
    players::{Destination, Profile, SessionEpoch},
    social::Hide,
};

use crate::{
    Authenticator, Scope,
    players::{SESSIONS, privacy::PrivacyRegistry, visits},
};

fn closed(auth: &Authenticator, network: NetworkId, index: u8) -> (Subject, Session) {
    let subject = Subject {
        network,
        player: format!("00000000-0000-4000-8000-{index:012}")
            .parse()
            .unwrap(),
    };
    let active = auth
        .player_login(
            subject,
            Profile {
                name: format!("Reef{index}"),
                skin: None,
            },
            Destination {
                proxy: InstanceId::generate(),
                backend: InstanceId::generate(),
                world: "lobby".into(),
            },
        )
        .unwrap();
    auth.player_disconnect(subject, active.session().epoch)
        .unwrap();
    (subject, active.session().clone())
}

fn args(cursor: Option<Cursor>) -> PlayerListQuery {
    PlayerListQuery {
        prefix: None,
        limit: Some(1),
        cursor,
        reference: None,
    }
}

#[test]
fn visits_ignore_expired_epochs_before_the_sweep_and_count_a_transfer_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    let (subject, session) = closed(&auth, network, 1);
    let now = Timestamp::now();
    let ago = |seconds| now.checked_sub(Duration::from_secs(seconds)).unwrap();
    let interval = |from, to| Session {
        epoch: SessionEpoch::generate(),
        started_at: ago(from),
        ended_at: Some(ago(to)),
        ..session.clone()
    };
    let history = vec![
        interval(180_000, 172_800), // exactly at the exclusive cutoff
        interval(120_000, 115_000),
        interval(115_000, 110_000), // immediate transfer
        interval(109_000, 108_000),
    ];
    let policy = |history| Policy {
        history,
        ..Policy::default()
    };
    store
        .write(|tx| {
            tx.put(POLICY, &(), &policy(2), None)?;
            tx.put(SESSIONS, &subject, &history, None)?;
            visits::refresh(tx, subject)?;
            Ok(())
        })
        .unwrap();

    let read = || {
        store
            .read(|tx| Ok(page(tx, network, args(None), now, true, &Open::new(true))?))
            .unwrap()
    };
    let retained = read();
    let row = &retained.items[0];
    assert_eq!(row.visits, Some(2));
    assert_eq!(row.seconds, Some(11_000));
    assert_eq!(row.first_seen, Some(ago(120_000)));
    assert_eq!(row.last_seen, Some(ago(108_000)));

    // The audit transaction must drop a row selected before a policy change.
    // Somebody without a retained visit leaves the list.
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let ctx = auth.context(
        auth.authenticate(&token, PrincipalKind::Staff, Some(Scope::Network(network)))
            .unwrap(),
    );
    let check = List::read_rows(&retained).unwrap();
    store
        .write(|tx| {
            assert!(check(&ctx, &View::Writer(tx))?.is_empty());
            tx.put(POLICY, &(), &policy(1), None)?;
            assert_eq!(check(&ctx, &View::Writer(tx))?, [0]);
            Ok(())
        })
        .unwrap();
    assert!(read().items.is_empty());
    store
        .write(|tx| {
            PrivacyRegistry::default().retain(tx, subject, ago(86_400), now)?;
            assert!(tx.get(VISITS, &subject)?.is_none());
            assert!(tx.scan(RECENT)?.is_empty());
            assert!(tx.get(PROFILES, &subject)?.is_some());
            Ok(())
        })
        .unwrap();
    assert!(read().items.is_empty());
}

#[test]
fn equal_visit_times_are_ordered_by_reference_and_have_no_empty_tail_page() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    let (first, mut session) = closed(&auth, network, 1);
    let (second, _) = closed(&auth, network, 2);
    let now = Timestamp::now();
    session.ended_at = Some(now);
    store
        .write(|tx| {
            for subject in [first, second] {
                session.epoch = SessionEpoch::generate();
                tx.put(SESSIONS, &subject, &vec![session.clone()], None)?;
                visits::refresh(tx, subject)?;
            }
            Ok(())
        })
        .unwrap();

    let open = Open::new(true);
    store
        .read(|tx| {
            let first = page(tx, network, args(None), now, true, &open)?;
            let second = page(
                tx,
                network,
                args(Some(first.next_cursor.unwrap())),
                now,
                true,
                &open,
            )?;
            assert!(first.items[0].reference < second.items[0].reference);
            assert!(second.next_cursor.is_none());
            Ok(())
        })
        .unwrap();
}

/// Counts the rows a read decodes, however it asks for them.
struct Counted<'a>(&'a Snapshot, Cell<usize>);

impl ReadTransaction for Counted<'_> {
    fn visit<K: ToOwned + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        mut visit: impl FnMut(K::Owned, Record<V>) -> atoll_store::Result<()>,
    ) -> atoll_store::Result<()>
    where
        K::Owned: DeserializeOwned,
    {
        self.0.visit(table, |key, row| {
            self.1.update(|rows| rows + 1);
            visit(key, row)
        })
    }

    fn visit_group_from<A, B, V>(
        &self,
        table: Table<(A, B), V>,
        first: &A,
        from: Option<&B>,
        mut visit: impl FnMut(B, Record<V>) -> atoll_store::Result<ControlFlow<()>>,
    ) -> atoll_store::Result<()>
    where
        A: Clone + Serialize + DeserializeOwned,
        B: Clone + Serialize + DeserializeOwned,
        V: DeserializeOwned,
    {
        self.0.visit_group_from(table, first, from, |key, row| {
            self.1.update(|rows| rows + 1);
            visit(key, row)
        })
    }

    fn get<K: Serialize + ?Sized, V: DeserializeOwned>(
        &self,
        table: Table<K, V>,
        key: &K,
    ) -> atoll_store::Result<Option<Record<V>>> {
        self.1.update(|rows| rows + 1);
        self.0.get(table, key)
    }

    fn outbox_tail(&self) -> atoll_store::Result<u64> {
        self.0.outbox_tail()
    }

    fn schema_version(&self, name: &str) -> atoll_store::Result<Option<u32>> {
        self.0.schema_version(name)
    }
}

/// People who came once, the first of them longest ago.
fn crowd(store: &Store, network: NetworkId, from: u32, count: u32, now: Timestamp) {
    store
        .write(|tx| {
            for index in from..from + count {
                let subject = Subject {
                    network,
                    player: format!("00000000-0000-4000-8000-{index:012}")
                        .parse()
                        .unwrap(),
                };
                let profile = Profile {
                    name: format!("Reef{index:05}"),
                    skin: None,
                };
                super::super::upsert(tx, subject, profile, now)?;
                let ago = |seconds: u64| now.checked_sub(Duration::from_secs(seconds)).unwrap();
                let started = ago(500_000 - u64::from(index));
                let destination = Destination {
                    proxy: InstanceId::generate(),
                    backend: InstanceId::generate(),
                    world: "lobby".into(),
                };
                let session = Session {
                    epoch: SessionEpoch::generate(),
                    destination,
                    proxy_confirmed_at: started,
                    backend_confirmed_at: started,
                    world_confirmed_at: started,
                    started_at: started,
                    ended_at: started.checked_add(Duration::from_secs(60)),
                };
                tx.put(SESSIONS, &subject, &vec![session], None)?;
                visits::refresh(tx, subject)?;
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_page_reads_as_many_rows_in_a_large_network_as_in_a_small_one() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let open = Open::new(true);
    let read = |prefix: Option<&str>, cursor: Option<Cursor>| {
        store
            .read(|tx| {
                let tx = Counted(tx, Cell::new(0));
                let input = PlayerListQuery {
                    prefix: prefix.map(str::to_owned),
                    limit: Some(10),
                    cursor,
                    reference: None,
                };
                let page = page(&tx, network, input, now, true, &open)?;
                Ok((page, tx.1.get()))
            })
            .unwrap()
    };
    crowd(&store, network, 0, 40, now);
    let (first, small) = read(None, None);
    assert_eq!(first.items[0].name, "Reef00039");
    let (_, found) = read(Some("reef0000"), None);
    crowd(&store, network, 40, 460, now);
    let (first, large) = read(None, None);
    assert_eq!(first.items[0].name, "Reef00499");
    assert_eq!(large, small);
    // The page and the next person, each with name, history and visibility.
    assert!(large <= 11 * 6, "{large} rows");
    let (second, next) = read(None, first.next_cursor);
    assert_eq!(second.items[0].name, "Reef00489");
    assert!(next <= large + 1, "{next} rows");
    let (page, again) = read(Some("REEF0000"), None);
    assert_eq!(page.items.len(), 10);
    assert_eq!(again, found);

    // One small row and the visibility of each person, no history.
    let counted = store
        .read(|tx| {
            let tx = Counted(tx, Cell::new(0));
            assert_eq!(summary(&tx, network, now, &open)?.known, 500);
            Ok(tx.1.get())
        })
        .unwrap();
    assert!(counted <= 500 * 2 + 5, "{counted} rows");
}

#[test]
fn a_read_nobody_waits_for_stops_at_the_next_row() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let now = Timestamp::now();
    crowd(&store, network, 0, 3, now);
    let gone = Open::new(false);
    for prefix in [None, Some("reef".to_owned())] {
        let result = store.read(|tx| {
            let tx = Counted(tx, Cell::new(0));
            let input = PlayerListQuery {
                prefix: prefix.clone(),
                ..args(None)
            };
            let error = page(&tx, network, input, now, true, &gone).err().unwrap();
            Ok((error.code, tx.1.get()))
        });
        let (code, rows) = result.unwrap();
        assert_eq!(code, ErrorCode::Unavailable);
        assert!(rows <= 2, "{rows} rows");
    }
    assert!(
        store
            .read(|tx| Ok(summary(tx, network, now, &gone)?))
            .is_err()
    );
}

#[test]
fn cancelled_page_stops_on_an_expired_visit() -> atoll_store::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    crowd(&store, network, 0, 3, now);
    let policy = Policy {
        history: 1,
        ..Policy::default()
    };
    store.write(|tx| tx.put(POLICY, &(), &policy, None))?;
    store.read(|tx| {
        let tx = Counted(tx, Cell::new(0));
        let result = page(&tx, network, args(None), now, true, &Open::new(false));
        assert!(matches!(result, Err(e) if e.code == ErrorCode::Unavailable));
        assert!(tx.1.get() <= 2);
        Ok(())
    })
}

#[test]
fn an_older_store_gets_its_rows_once_and_in_the_same_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let now = Timestamp::now();
    let networks = [NetworkId::generate(), NetworkId::generate()];
    // More people than one batch takes.
    crowd(&store, networks[0], 0, 1100, now);
    crowd(&store, networks[1], 0, 3, now);
    closed(&auth, networks[1], 200);
    let rows = |tx: &Snapshot| {
        let rows = tx.scan(RECENT)?;
        Ok(rows
            .into_iter()
            .map(|(key, row)| (key, serde_json::to_string(&row.value).unwrap()))
            .collect::<Vec<_>>())
    };
    let before = store.read(rows).unwrap();
    assert_eq!(before.len(), 1104);
    store
        .write(|tx| {
            for (key, _) in tx.scan(RECENT)? {
                tx.delete(RECENT, &key, None)?;
            }
            for (key, _) in tx.scan(VISITS)? {
                tx.delete(VISITS, &key, None)?;
            }
            Ok(())
        })
        .unwrap();
    let plan = crate::STORE_MIGRATIONS;
    let ran = store.run_migrations(plan).unwrap();
    assert!(ran.contains(&visits::FILL.id));
    assert_eq!(store.read(rows).unwrap(), before);
    assert!(store.run_migrations(plan).unwrap().is_empty());
}

#[test]
fn an_interrupted_upgrade_continues_behind_its_last_batch() {
    static BATCHES: AtomicUsize = AtomicUsize::new(0);
    const INTERRUPTED: StoreMigration = StoreMigration {
        batch: |tx, cursor| {
            if BATCHES.fetch_add(1, Ordering::SeqCst) == 1 {
                return Err(atoll_store::Error::Exhausted);
            }
            (visits::FILL.batch)(tx, cursor)
        },
        ..visits::FILL
    };
    let dir = tempfile::tempdir().unwrap();
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let rows = |store: &Store| store.read(|tx| Ok(tx.scan(RECENT)?.len())).unwrap();
    {
        let store = Store::open(dir.path()).unwrap();
        crowd(&store, network, 0, 1100, now);
        store
            .write(|tx| {
                for (key, _) in tx.scan(RECENT)? {
                    tx.delete(RECENT, &key, None)?;
                }
                for (key, _) in tx.scan(VISITS)? {
                    tx.delete(VISITS, &key, None)?;
                }
                Ok(())
            })
            .unwrap();
        assert!(store.run_migrations(&[INTERRUPTED]).is_err());
        assert_eq!(rows(&store), 500);
    }
    // The next process finds the position and leaves the first batch alone.
    let store = Store::open(dir.path()).unwrap();
    let plan = &[visits::FILL];
    assert_eq!(store.run_migrations(plan).unwrap(), [visits::FILL.id]);
    assert_eq!(rows(&store), 1100);
    let all = store
        .read(|tx| Ok(summary(tx, network, now, &Open::new(true))?.known))
        .unwrap();
    assert_eq!(all, 1100);
}

#[test]
fn a_missing_row_comes_back_when_the_player_leaves() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    let subject = Subject {
        network,
        player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
    };
    let profile = Profile {
        name: "Reef".into(),
        skin: None,
    };
    let destination = Destination {
        proxy: InstanceId::generate(),
        backend: InstanceId::generate(),
        world: "lobby".into(),
    };
    let active = auth.player_login(subject, profile, destination).unwrap();
    store.write(|tx| Ok(visits::forget(tx, subject)?)).unwrap();
    let names = || {
        let open = Open::new(true);
        let read = |tx: &Snapshot| {
            Ok(page(
                tx,
                network,
                args(None),
                Timestamp::now(),
                true,
                &open,
            )?)
        };
        let page = store.read(read).unwrap();
        page.items
            .into_iter()
            .map(|row| row.name)
            .collect::<Vec<_>>()
    };
    assert!(names().is_empty());
    auth.player_disconnect(subject, active.session().epoch)
        .unwrap();
    assert_eq!(names(), ["Reef"]);
}

#[test]
fn a_cursor_tells_nothing_and_fits_one_search() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let network = NetworkId::generate();
    let now = Timestamp::now();
    crowd(&store, network, 0, 3, now);
    let open = Open::new(true);
    let read = |prefix: Option<&str>, cursor| {
        let input = PlayerListQuery {
            prefix: prefix.map(str::to_owned),
            ..args(cursor)
        };
        store.read(|tx| Ok(page(tx, network, input, now, false, &open)?))
    };
    let first = read(None, None).unwrap();
    let cursor = first.next_cursor.unwrap();
    let bytes = URL_SAFE_NO_PAD.decode(cursor.as_str()).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    let reference = first.items[0].reference.to_string();
    assert!(!text.contains(&reference) && !text.contains(&reference[reference.len() - 26..]));
    // The same place looks different each time, so two cannot be compared.
    let again = read(None, None).unwrap().next_cursor.unwrap();
    assert_ne!(cursor.as_str(), again.as_str());
    assert!(read(Some("reef"), Some(cursor.clone())).is_err());
    assert!(read(None, Some(Cursor::new("AAAA"))).is_err());
    assert_eq!(read(None, Some(cursor)).unwrap().items[0].name, "Reef00001");
}

fn staff(auth: &Authenticator, network: NetworkId) -> Context {
    let password = OperationId::generate().to_string();
    auth.bootstrap("owner", "Owner", &password).unwrap();
    let token = auth.login("owner", &password, "fixture").unwrap().token;
    let scope = Some(Scope::Network(network));
    auth.context(
        auth.authenticate(&token, PrincipalKind::Staff, scope)
            .unwrap(),
    )
}

#[tokio::test]
async fn each_page_and_each_search_is_on_record_and_one_person_by_reference() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    crowd(&store, network, 0, 5, Timestamp::now());
    let ctx = staff(&auth, network);
    let registry = crate::registry().unwrap();
    let read = async |input: serde_json::Value| {
        let call = Call {
            input,
            ..Call::default()
        };
        registry
            .dispatch(&ctx.fresh(), "player.list", call)
            .await
            .unwrap()
    };
    let targets = || {
        store
            .read(|tx| {
                let rows = tx.scan(crate::audit::ROWS)?;
                Ok(rows
                    .into_iter()
                    .filter(|(_, row)| row.value.operation == "player.list")
                    .map(|(_, row)| row.value.target)
                    .collect::<Vec<_>>())
            })
            .unwrap()
    };
    let first = read(json!({"limit":2})).await;
    read(json!({"limit":2})).await;
    assert_eq!(targets().len(), 1);
    read(json!({"limit":2, "cursor":first["next_cursor"]})).await;
    assert_eq!(targets().len(), 2);
    read(json!({"prefix":"reef"})).await;
    assert_eq!(targets().len(), 3);
    assert!(targets().iter().all(|target| target == "player.list"));
    // The whole name as the beginning is a lookup of that person.
    read(json!({"prefix":"reef00003"})).await;
    let found = registry
        .dispatch(
            &ctx.fresh(),
            "player.lookup",
            Call {
                input: json!({"name":"Reef00003"}),
                ..Call::default()
            },
        )
        .await
        .unwrap();
    let targets = targets();
    assert_ne!(targets[3], "player.list");
    let looked_up = store
        .read(|tx| {
            let rows = tx.scan(crate::audit::ROWS)?;
            Ok(rows
                .into_iter()
                .find(|(_, row)| row.value.operation == "player.lookup")
                .map(|(_, row)| row.value.target))
        })
        .unwrap();
    assert_eq!(looked_up.as_deref(), Some(targets[3].as_str()));
    assert!(!targets[3].contains(found.as_str().unwrap()));
}

/// Reads like the real list. Then somebody changes the people on the page
/// before the answer is released.
struct Overtaken(Store);

impl Operation for Overtaken {
    type Input = PlayerListQuery;
    type Output = Page<KnownPlayer>;
    const NAME: &'static str = "player.overtaken";
    const SUMMARY: &'static str = List::SUMMARY;
    const DESCRIPTION: &'static str = List::DESCRIPTION;
    const CAPABILITY: &'static str = List::CAPABILITY;
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for Overtaken {
    const CHECKS_ROWS: bool = true;

    async fn execute(
        &self,
        ctx: &Context,
        input: PlayerListQuery,
    ) -> Result<Self::Output, ApiError> {
        let page = List.execute(ctx, input).await?;
        let network = network(ctx)?;
        self.0
            .write(|tx| {
                for row in &page.items {
                    let player = tx
                        .get(REFERENCES, &(network, row.reference))?
                        .unwrap()
                        .value;
                    let subject = Subject { network, player };
                    match row.name.as_str() {
                        "Reef00000" => {
                            let hide = atoll_social::Change::Hide(Hide {
                                target: row.reference,
                                hidden: true,
                            });
                            let now = Timestamp::now();
                            atoll_social::commit(tx, network, row.reference, &hide, now)?;
                        }
                        "Reef00001" => super::super::upsert(
                            tx,
                            subject,
                            Profile {
                                name: "Renamed".into(),
                                skin: None,
                            },
                            Timestamp::now(),
                        )?,
                        "Reef00002" => {
                            tx.delete(REFERENCES, &(network, row.reference), None)?;
                            tx.delete(PROFILES, &subject, None)?;
                        }
                        _ => {}
                    }
                }
                Ok(())
            })
            .map_err(ApiError::from)?;
        Ok(page)
    }

    fn read_rows(output: &Self::Output) -> Option<RowCheck> {
        List::read_rows(output)
    }
}

#[tokio::test]
async fn a_person_who_was_hidden_renamed_or_erased_meanwhile_is_not_released() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let auth = Authenticator::new(store.clone());
    let network = NetworkId::generate();
    crowd(&store, network, 0, 5, Timestamp::now());
    let ctx = staff(&auth, network);
    let mut registry = crate::registry().unwrap();
    registry.register_read(Overtaken(store.clone())).unwrap();
    let page = registry
        .dispatch(&ctx, Overtaken::NAME, Call::default())
        .await
        .unwrap();
    let names: Vec<_> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Reef00004", "Reef00003"]);
}
