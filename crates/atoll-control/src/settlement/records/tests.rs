use atoll_kraken::{DraftEdit, Kraken, RevisionRef, Schema};
use atoll_store::{Storage, Store};
use atoll_types::AccountId;
use serde_json::json;

use super::*;

mod rhythm;

const PLOT: &str = "garden.plot";

fn release(cms: &Kraken, root: RevisionRef) -> Result<Pins> {
    let author = AccountId::generate();
    let draft = cms.create_draft("dev", "Planting", author)?;
    let draft = cms.save_draft(draft.id, 0, &[DraftEdit::Pin(root)])?;
    let candidate = cms.submit_draft(draft.id, draft.edit_version)?;
    let manifest = cms.publish(draft.id, candidate.digest, author)?;
    Ok(Pins {
        release: manifest.release,
        root,
        family: PLOT.into(),
    })
}

fn publish(store: &Store, network: NetworkId) -> Result<Pins> {
    let cms = Kraken::new(store.clone(), network);
    cms.register_schema(Schema::new(PLOT, 1, json!({"type":"object"})))?;
    let plot = cms.create("garden:test".parse().unwrap(), PLOT, 1, json!({}))?;
    release(&cms, plot.reference())
}

/// Publish the same plot with other terms.
fn revise(store: &Store, network: NetworkId, old: &Pins) -> Result<Pins> {
    let cms = Kraken::new(store.clone(), network);
    let RevisionRef { id, revision } = old.root;
    let plot = cms.update(id, revision, 1, json!({"rent":2}))?;
    release(&cms, plot.reference())
}

fn state(network: NetworkId, name: &str, columns: &[(&str, KeyKind)], players: &[&str]) -> State {
    let item = Contribution {
        id: name.into(),
        file: "records.json".into(),
        kind: Kind::State {
            key: columns
                .iter()
                .map(|&(name, kind)| Key {
                    name: name.into(),
                    kind,
                    definition: (kind == KeyKind::Entry).then(|| PLOT.into()),
                })
                .collect(),
            retention_days: 1,
        },
    };
    let schema = serde_json::from_value(json!({
        "version":1, "json_schema":{"type":"object"}, "players": players
    }))
    .unwrap();
    State::new(network, "garden.team", &item, &schema).unwrap()
}

#[test]
fn deletion_and_restart_never_reopen_an_earlier_version() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let record = state(NetworkId::generate(), "garden.tally", &[], &[]);
    let now = Timestamp::now();
    let key = json!({});
    let (missing, initial, deleted) = {
        let store = Store::open(temp.path())?;
        let missing = store.read(|tx| record.get(tx, &key))?;
        assert_eq!(missing.version, 0);
        let initial = store.write(|tx| {
            record.change(tx, &missing, Some(Value::Null), None, now)?;
            record.get(tx, &key)
        })?;
        assert_eq!(initial.value, Some(Value::Null));
        assert!(initial.version > 0);
        let deleted = store.write(|tx| {
            record.change(tx, &initial, None, None, now)?;
            record.get(tx, &key)
        })?;
        assert_eq!(deleted.value, None);
        assert!(deleted.version > initial.version);
        (missing, initial, deleted)
    };
    let store = Store::open(temp.path())?;
    store.read(|tx| {
        assert!(missing.recheck(tx).is_err());
        assert!(initial.recheck(tx).is_err());
        deleted.recheck(tx)
    })?;
    // The audit failure after a successful change rolls the entire writer back.
    let failed: Result<()> = store.write(|tx| {
        record.change(tx, &deleted, Some(json!(1)), None, now)?;
        Err(Error::Io(std::io::ErrorKind::StorageFull.into()))
    });
    assert!(matches!(failed, Err(Error::Io(_))));
    let recreated = store.write(|tx| {
        deleted.recheck(tx)?;
        record.change(tx, &deleted, Some(json!(2)), None, now)?;
        record.get(tx, &key)
    })?;
    assert!(recreated.version > deleted.version);
    assert_eq!(recreated.identity(), initial.identity());
    assert!(
        store
            .write(|tx| record.change(tx, &deleted, Some(json!(3)), None, now))
            .is_err()
    );
    Ok(())
}

#[test]
fn a_second_form_is_refused_until_the_last_old_record_is_erased() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let old = state(network, "garden.tally", &[("owner", KeyKind::Player)], &[]);
    let renamed = state(network, "garden.tally", &[("player", KeyKind::Player)], &[]);
    let newer = State {
        schema: 2,
        ..old.clone()
    };
    let owner = PlayerRef::generate();
    let save = |state: &State, key: &str| {
        store.write(|tx| {
            let row = state.get(tx, &json!({key:owner}))?;
            state.change(tx, &row, Some(json!(1)), None, Timestamp::now())
        })
    };
    save(&old, "owner")?;
    save(&old, "owner")?;
    store.read(|tx| {
        assert_eq!(old.outdated(tx)?, None);
        assert_eq!(newer.outdated(tx)?, Some(1));
        assert_eq!(renamed.outdated(tx)?, Some(1));
        Ok(())
    })?;
    assert!(save(&renamed, "player").is_err());
    store.write(|tx| erase(tx, network, owner))?;
    assert_eq!(store.read(|tx| newer.outdated(tx))?, None);
    save(&newer, "owner")?;
    assert_eq!(store.read(|tx| old.outdated(tx))?, Some(2));
    Ok(())
}

#[test]
fn a_part_that_saved_too_much_can_change_and_delete_but_not_add() -> Result<()> {
    use usage::{MAX_BYTES, MAX_RECORDS, USAGE, Usage};

    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let notes = state(network, "garden.notes", &[("name", KeyKind::Text)], &[]);
    let part = (network, "garden.team".to_owned());
    let save = |name: &str, value: Option<Value>| {
        store.write(|tx| {
            let row = notes.get(tx, &json!({"name":name}))?;
            notes.change(tx, &row, value, None, Timestamp::now())
        })
    };
    // Pretend that another state of the part holds nearly everything.
    let other = |records, bytes| {
        let usage = Usage {
            schema: 1,
            columns: Vec::new(),
            records,
            bytes,
        };
        let key = (part.clone(), "garden.other".to_owned());
        store.write(|tx| tx.put(USAGE, &key, &usage, None).map(drop))
    };
    let full = || store.read(|tx| full(tx, network, "garden.team"));
    for (records, bytes) in [(MAX_RECORDS - 1, 0), (1, MAX_BYTES - 40)] {
        other(records, bytes)?;
        save("first", Some(json!("a long note")))?;
        assert!(full()?);
        let error: ApiError = save("second", Some(json!("another note")))
            .unwrap_err()
            .into();
        assert!(error.message.contains("cannot add more"), "{error}");
        save("first", Some(json!("short")))?;
        save("first", None)?;
        // The failed attempt has left nothing behind.
        assert_eq!(
            store
                .read(|tx| tx.get(USAGE, &(part.clone(), "garden.notes".into())))?
                .map(drop),
            None
        );
        other(1, 1)?;
        assert!(!full()?);
        save("second", Some(json!("another note")))?;
        save("second", None)?;
    }
    Ok(())
}

#[test]
fn two_prepared_creations_cannot_both_claim_an_absent_record() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let record = state(
        network,
        "garden.harvest",
        &[("owner", KeyKind::Player)],
        &[],
    );
    let owner = PlayerRef::generate();
    let key = json!({"owner":owner});
    let missing = store.read(|tx| record.get(tx, &key))?;
    let commit = |crop: &str| {
        store.write(|tx| {
            record.change(
                tx,
                &missing,
                Some(json!({"crop":crop})),
                None,
                Timestamp::now(),
            )
        })
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| commit("potatoes"));
        let b = scope.spawn(|| commit("carrots"));
        (a.join().unwrap(), b.join().unwrap())
    });
    let winner = match (a, b) {
        (Ok(()), Err(Error::Conflict { expected: 0, .. })) => "potatoes",
        (Err(Error::Conflict { expected: 0, .. }), Ok(())) => "carrots",
        results => panic!("expected exactly one creation: {results:?}"),
    };
    store.read(|tx| {
        let rows = export(tx, network, owner, Timestamp::now())?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["value"]["crop"], winner);
        Ok(())
    })
}

#[test]
fn pages_follow_declared_columns_and_guard_even_empty_ranges() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let record = state(
        NetworkId::generate(),
        "garden.rank",
        &[
            ("zone", KeyKind::Text),
            ("place", KeyKind::Number),
            ("alias", KeyKind::Text),
        ],
        &[],
    );
    let now = Timestamp::now();
    let key =
        |zone: &str, place: u64, alias: &str| json!({"alias": alias, "place": place, "zone": zone});
    let save = |tx: &mut WriteTx, key: Value| {
        let row = record.get(tx, &key)?;
        record.change(tx, &row, Some(json!({})), None, now)
    };
    let prefix = json!({"zone":"x!"});
    let empty = store.read(|tx| record.page(tx, &prefix, 2, None))?;
    store.write(|tx| {
        for (place, alias) in [(10, ""), (u64::MAX, "y"), (2, "a!"), (2, "a")] {
            save(tx, key("x!", place, alias))?;
        }
        save(tx, key("x!!", 1, "other"))?;
        Ok(())
    })?;
    let first = store.read(|tx| {
        assert!(empty.recheck(tx).is_err());
        assert!(record.page(tx, &json!({"place":2}), 2, None).is_err());
        assert!(record.page(tx, &prefix, 257, None).is_err());
        assert!(record.get(tx, &key("x", 1, &"é".repeat(49))).is_err());
        assert!(
            record
                .get(tx, &json!({"zone":"x","place":-1,"alias":"a"}))
                .is_err()
        );
        record.page(tx, &prefix, 2, None)
    })?;
    assert_eq!(first.rows.len(), 2);
    assert_eq!(first.rows[0].key, key("x!", 2, "a"));
    assert_eq!(first.rows[1].key, key("x!", 2, "a!"));
    let cursor = first.next_cursor.as_deref();
    assert!(cursor.is_some());
    store.write(|tx| {
        save(tx, key("x", 1, "unrelated"))?;
        first.recheck(tx)?;
        assert!(record.page(tx, &json!({"zone":"x"}), 2, cursor).is_err());
        let next = record.page(tx, &prefix, 2, cursor)?;
        assert_eq!(next.rows.len(), 2);
        assert_eq!(next.rows[0].key, key("x!", 10, ""));
        assert_eq!(next.rows[1].key, key("x!", u64::MAX, "y"));
        assert!(next.next_cursor.is_none());
        save(tx, key("x!", 1, "before"))?;
        assert!(first.recheck(tx).is_err());
        assert!(record.page(tx, &prefix, 2, cursor).is_err());
        Ok(())
    })
}

#[test]
fn several_records_share_one_enrolment_and_keep_its_first_release() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let now = Timestamp::now();
    let player = PlayerRef::generate();
    let pins = publish(&store, network)?;
    let columns = [("plot", KeyKind::Entry), ("owner", KeyKind::Player)];
    let record = state(network, "garden.harvest", &columns, &[]);
    let other = state(network, "garden.planting", &columns, &[]);
    let key = json!({"plot":pins.root.id,"owner":player});
    let (a, b) = store.read(|tx| Ok((record.get(tx, &key)?, other.get(tx, &key)?)))?;
    assert!(!a.enrolment.is_empty());
    assert_eq!(a.enrolment, b.enrolment);
    assert_ne!(a.identity(), b.identity());
    let change = |tx: &mut WriteTx, s: &State, row: &Row, pin: &Pins| {
        s.change(tx, row, Some(json!({})), Some(pin), now)
    };
    store.write(|tx| change(tx, &record, &a, &pins))?;
    store.read(|tx| {
        // Without an entry it lists the records of all of them.
        let all = record.page(tx, &json!({}), 128, None)?;
        assert!(all.rows.iter().any(|row| row.key == key), "{all:?}");
        let page = record.page(tx, &json!({"plot":pins.root.id}), 128, None)?;
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].key, key);
        Ok(())
    })?;
    let mut revised = pins.clone();
    revised.root.revision += 1;
    assert!(store.write(|tx| change(tx, &other, &b, &revised)).is_err());
    store.write(|tx| {
        assert_eq!(
            retained_releases(tx, network)?,
            BTreeSet::from([pins.release])
        );
        change(tx, &other, &b, &pins)?;
        assert_eq!(enrolments(tx, network, player)?, vec![pins.clone()]);
        let saved = record.get(tx, &key)?;
        assert_eq!(saved.pins.as_ref(), Some(&pins));
        record.change(tx, &saved, None, None, now)?;
        assert_eq!(enrolments(tx, network, player)?, vec![pins.clone()]);
        assert_eq!(
            retained_releases(tx, network)?,
            BTreeSet::from([pins.release])
        );
        erase(tx, network, player)?;
        assert!(enrolments(tx, network, player)?.is_empty());
        assert!(retained_releases(tx, network)?.is_empty());
        assert!(!discover(tx, network, player)?);
        assert!(other.get(tx, &key)?.value.is_none());
        Ok(())
    })
}

// A failed or late delivery reads the entries of today.
#[test]
fn a_round_from_before_does_not_count_for_an_entry_taken_up_later() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let pins = publish(&store, network)?;
    let columns = [("plot", KeyKind::Entry), ("owner", KeyKind::Player)];
    let record = state(network, "garden.harvest", &columns, &[]);
    let key = json!({"plot":pins.root.id,"owner":player});
    store.write(|tx| {
        let before = tx.append("round", ())?;
        let row = record.get(tx, &key)?;
        record.change(tx, &row, Some(json!({})), Some(&pins), Timestamp::now())?;
        let after = tx.append("round", ())?;
        assert!(enrolled(tx, network, player, before)?.is_empty());
        assert_eq!(enrolled(tx, network, player, after)?, vec![pins.clone()]);
        // Another change of the same record does not take it up again.
        let row = record.get(tx, &key)?;
        record.change(
            tx,
            &row,
            Some(json!({"done":1})),
            Some(&pins),
            Timestamp::now(),
        )?;
        assert_eq!(enrolled(tx, network, player, after)?, vec![pins.clone()]);
        Ok(())
    })
}

#[test]
fn a_record_for_everybody_goes_on_under_the_version_of_whoever_acts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let columns = [("plot", KeyKind::Entry), ("owner", KeyKind::Player)];
    let stock = state(network, "garden.stock", &columns[..1], &[]);
    let harvest = state(network, "garden.harvest", &columns, &[]);
    let now = Timestamp::now();
    let old = publish(&store, network)?;
    let new = revise(&store, network, &old)?;
    let key = json!({"plot":old.root.id});
    let own = |player: PlayerRef| json!({"plot":old.root.id, "owner":player});
    let held = |tx: &WriteTx| retained_releases(tx, network);
    let [early, late] = [PlayerRef::generate(), PlayerRef::generate()];
    store.write(|tx| {
        for (n, (player, pins)) in [(early, &old), (late, &new), (early, &old)]
            .into_iter()
            .enumerate()
        {
            let row = harvest.get(tx, &own(player))?;
            harvest.change(tx, &row, Some(json!(n)), Some(pins), now)?;
            let row = stock.get(tx, &key)?;
            assert!(row.pins.is_none() && row.enrolment.is_empty());
            stock.change(tx, &row, Some(json!(n)), Some(pins), now)?;
        }
        let row = stock.get(tx, &key)?;
        assert_eq!(row.value, Some(json!(2)));
        assert_eq!(harvest.get(tx, &own(late))?.pins.as_ref(), Some(&new));

        // It keeps no version, but never belongs to an unknown entry.
        let mut other = new.clone();
        other.root.id = atoll_types::ContentId::generate();
        for pins in [None, Some(&other)] {
            assert!(stock.change(tx, &row, Some(json!(9)), pins, now).is_err());
        }
        Ok(())
    })?;
    // Only the players need the old release and the new one.
    store.write(|tx| {
        assert!(retained_releases(tx, NetworkId::generate())?.is_empty());
        assert_eq!(held(tx)?, BTreeSet::from([old.release, new.release]));
        erase(tx, network, early)?;
        assert_eq!(held(tx)?, BTreeSet::from([new.release]));
        erase(tx, network, late)?;
        assert!(held(tx)?.is_empty());
        assert_eq!(stock.get(tx, &key)?.value, Some(json!(2)));
        Ok(())
    })?;
    let deadline = now.checked_add(Duration::from_secs(86_400)).unwrap();
    store.write(|tx| {
        assert_eq!(retain(tx, deadline)?, 1);
        assert_eq!(stock.get(tx, &key)?.value, None);
        Ok(())
    })
}

#[test]
fn a_record_for_everybody_gives_up_the_version_that_an_earlier_build_saved() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let stock = state(network, "garden.stock", &[("plot", KeyKind::Entry)], &[]);
    let now = Timestamp::now();
    let old = publish(&store, network)?;
    let new = revise(&store, network, &old)?;
    let key = json!({"plot":old.root.id});
    store.write(|tx| {
        let row = stock.get(tx, &key)?;
        stock.change(tx, &row, Some(json!(1)), Some(&old), now)?;
        let mut saved = tx.get(RECORDS, &row.address)?.unwrap().value;
        saved.pins = Some(old.clone());
        tx.put(RECORDS, &row.address, &saved, None)?;
        tx.put(index::RELEASES, &(network, old.release), &1, None)?;
        Ok(())
    })?;
    store.write(|tx| {
        let row = stock.get(tx, &key)?;
        assert_eq!((&row.pins, &row.value), (&None, &Some(json!(1))));
        stock.change(tx, &row, Some(json!(2)), Some(&new), now)?;
        assert!(retained_releases(tx, network)?.is_empty());
        let row = stock.get(tx, &key)?;
        stock.change(tx, &row, None, None, now)
    })
}

#[test]
fn a_count_of_all_players_goes_on_when_its_entry_changes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let count = state(network, "garden.count", &[("plot", KeyKind::Entry)], &[]);
    let pins = publish(&store, network)?;
    let mut next = pins.clone();
    next.root.revision += 1;
    let key = json!({"plot":pins.root.id});
    store.write(|tx| {
        for (n, pins) in [&pins, &next, &pins].into_iter().enumerate() {
            let row = count.get(tx, &key)?;
            count.change(tx, &row, Some(json!(n)), Some(pins), Timestamp::now())?;
            assert_eq!(count.get(tx, &key)?.pins, None);
        }
        // It keeps no old version alive either.
        assert!(retained_releases(tx, network)?.is_empty());
        Ok(())
    })
}

#[test]
fn an_id_outside_the_key_and_the_marked_fields_is_never_saved() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let notes = state(
        network,
        "garden.notes",
        &[("owner", KeyKind::Player), ("name", KeyKind::Text)],
        &["/friends"],
    );
    let [owner, friend, other] = std::array::from_fn(|_| PlayerRef::generate());
    let save = |name: &str, value: Value| -> std::result::Result<(), ApiError> {
        Ok(store.write(|tx| {
            let row = notes.get(tx, &json!({"owner":owner, "name":name}))?;
            notes.change(tx, &row, Some(value), None, Timestamp::now())
        })?)
    };
    let refused = |name: &str, value: Value| {
        let error = save(name, value).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("Mark the field"), "{error}");
    };
    for id in [
        other.to_string(),
        AccountId::generate().to_string(),
        "00000000-0000-4000-8000-000000000001".into(),
        "00000000000040008000000000000001".into(),
    ] {
        refused("a", json!({"who":id}));
        refused("a", json!({"note":format!("for {id}")}));
        refused("a", json!({"rows":[1, {"who":id}], "friends":[friend]}));
        refused("a", json!({"scores":{format!("day_{id}"):5}}));
        refused(&id, json!({}));
    }
    assert!(!store.read(|tx| discover(tx, network, owner))?);

    // The record goes with each of its own players, wherever they stand.
    let operation = atoll_types::OperationId::generate();
    let value = json!({
        "friends":[friend], "note":format!("{owner} met {friend}"),
        "met":{friend.to_string():3}, "receipt":BlobId::digest(b"x"), "operation":operation,
    });
    save("a", value)?;
    save(&owner.to_string(), json!({}))?;
    store.write(|tx| erase(tx, network, friend))?;
    assert_eq!(
        store
            .read(|tx| export(tx, network, owner, Timestamp::now()))?
            .len(),
        1
    );
    Ok(())
}

#[test]
fn privacy_follows_marked_lists_escaped_fields_and_changes_without_a_component() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::open(temp.path())?;
    let network = NetworkId::generate();
    let outside = NetworkId::generate();
    let now = Timestamp::now();
    let owner = PlayerRef::generate();
    let visitor = PlayerRef::generate();
    let make = |n| {
        state(
            n,
            "garden.members",
            &[("owner", KeyKind::Player)],
            &["/groups/*/visitors", "/groups/*/team~1lead"],
        )
    };
    let record = make(network);
    let key = json!({"owner":owner});
    let both = json!({"groups":[{"team/lead":owner,"visitors":[visitor, visitor]}]});
    store.write(|tx| {
        for s in [&record, &make(outside)] {
            let row = s.get(tx, &key)?;
            s.change(tx, &row, Some(both.clone()), None, now)?;
        }
        let rows = export(tx, network, visitor, now)?;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].get("key").is_none());
        assert!(rows[0].get("value").is_none());
        let row = record.get(tx, &key)?;
        let own = json!({"groups":[{"team/lead":owner}]});
        record.change(tx, &row, Some(own.clone()), None, now)?;
        assert!(!discover(tx, network, visitor)?);
        assert_eq!(export(tx, network, owner, now)?[0]["value"], own);
        erase(tx, outside, visitor)?;
        assert!(!discover(tx, outside, owner)?);
        assert!(discover(tx, network, owner)?);
        let deadline = now.checked_add(Duration::from_secs(86_400)).unwrap();
        assert_eq!(expired(tx, now)?, 0);
        assert_eq!(expired(tx, deadline)?, 1);
        assert!(export(tx, network, owner, deadline)?.is_empty());
        assert_eq!(retain(tx, deadline)?, 1);
        assert_eq!(retain(tx, deadline)?, 0);
        assert!(!discover(tx, network, owner)?);
        assert!(record.get(tx, &key)?.version > row.version);
        Ok(())
    })
}
