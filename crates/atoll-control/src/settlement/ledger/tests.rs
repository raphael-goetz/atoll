use super::*;
use atoll_store::{Storage, Store};
use serde_json::json;

const PART: &str = "test.shop";
const CURRENCY: &str = "test:coins";

fn wallet(player: PlayerRef) -> Account {
    Account {
        owner: Owner::Player(player.to_string()),
        currency: CURRENCY.into(),
    }
}

fn reward(amount: u32) -> Reward {
    Reward {
        grants: vec![RewardGrant::Currency {
            currency: CURRENCY.parse().unwrap(),
            amount,
        }],
    }
}

#[test]
fn the_slot_is_spent_across_restart_and_new_pins_but_scoped_to_the_network() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let id = player.to_string();
    let mut prize = reward(7);
    prize.grants.extend(reward(3).grants);
    {
        let store = Store::open(dir.path())?;
        let receipts = store
            .write(|tx| Ledger::new(network, PART, 10, 1).pay(tx, "entry", "win", &id, &prize))?;
        assert_eq!(receipts.len(), 2);
        assert_ne!(receipts[0], receipts[1]);
    }
    let store = Store::open(dir.path())?;
    let replay = |network| {
        store.write(|tx| {
            Ledger::new(network, "test.replacement", 100, 2).pay(
                tx,
                "entry",
                "win",
                &id,
                &reward(100),
            )
        })
    };
    // A player who starts over reaches the slot again. Nothing moves.
    assert!(replay(network)?.is_empty());
    let other = NetworkId::generate();
    replay(other)?;
    store.read(|tx| {
        assert_eq!(balance(tx, network, &wallet(player))?.amount, 10);
        assert_eq!(balance(tx, other, &wallet(player))?.amount, 100);
        Ok(())
    })
}

#[test]
fn a_rejected_grant_or_failed_audit_commits_neither_money_nor_receipts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let id = player.to_string();
    let mut prize = reward(9);
    prize.grants.extend(reward(2).grants);
    assert!(
        store
            .write(|tx| { Ledger::new(network, PART, 10, 1).pay(tx, "entry", "win", &id, &prize) })
            .is_err()
    );

    let mut unavailable = reward(1);
    unavailable.grants.push(serde_json::from_value(json!({
        "kind":"cosmetic", "cosmetic":"test:hat"
    }))?);
    assert!(
        store
            .write(|tx| {
                Ledger::new(network, PART, 10, 1).pay(tx, "entry", "win", &id, &unavailable)
            })
            .is_err()
    );

    let aborted: Result<()> = store.write(|tx| {
        Ledger::new(network, PART, 11, 1).pay(tx, "entry", "win", &id, &prize)?;
        Err(atoll_store::Error::Io(
            std::io::ErrorKind::StorageFull.into(),
        ))
    });
    assert!(aborted.is_err());
    store.write(|tx| {
        assert_eq!(balance(tx, network, &wallet(player))?, Balance::default());
        assert!(tx.scan(MOVEMENTS)?.is_empty());
        Ledger::new(network, PART, 11, 2).pay(tx, "entry", "win", &id, &prize)?;
        assert_eq!(balance(tx, network, &wallet(player))?.amount, 11);
        Ok(())
    })
}

fn till() -> Account {
    Account {
        owner: Owner::Record(BlobId::digest(b"shop").to_string()),
        currency: CURRENCY.into(),
    }
}

#[test]
fn the_player_approves_one_specific_order_recipient_price_and_time_window() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let payer = wallet(player);
    let to = till();
    store.write(|tx| {
        Ledger::new(network, PART, 20, 1).pay(
            tx,
            "start",
            "coins",
            &player.to_string(),
            &reward(20),
        )
    })?;
    let consent = Approval::confirmed(network, PART, "book", player, &to, 10, 5);
    use crate::settlement::Caller;
    assert!(consent.belongs_to(network, &Caller::Player(player)));
    assert!(!consent.belongs_to(NetworkId::generate(), &Caller::Player(player)));
    assert!(!consent.belongs_to(network, &Caller::Player(PlayerRef::generate())));
    assert!(!consent.belongs_to(network, &Caller::Staff(player.to_string())));
    let spend =
        |part: &str, name: &str, now, recipient: &Account, amount, proof: Option<&Approval>| {
            store.write(|tx| {
                Ledger::new(network, part, 20, now)
                    .transfer(tx, name, &payer, recipient, amount, proof)
            })
        };
    let yes = Some(&consent);
    assert!(spend(PART, "book", 5, &to, 10, None).is_err());
    assert!(spend("test.other", "book", 5, &to, 10, yes).is_err());
    assert!(spend(PART, "other", 5, &to, 10, yes).is_err());
    assert!(spend(PART, "book", 5, &wallet(PlayerRef::generate()), 10, yes).is_err());
    assert!(spend(PART, "book", 5, &to, 11, yes).is_err());
    assert!(spend(PART, "book", 4, &to, 10, yes).is_err());
    assert!(spend(PART, "book", 60_005, &to, 10, yes).is_err());
    spend(PART, "book", 60_004, &to, 9, yes)?;
    assert!(spend(PART, "book", 60_004, &to, 9, yes).is_err());
    store.read(|tx| {
        assert_eq!(balance(tx, network, &payer)?.amount, 11);
        assert_eq!(balance(tx, network, &to)?.amount, 9);
        Ok(())
    })
}

#[test]
fn two_spends_of_the_last_coins_allow_one_purchase_and_one_refund() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let account = wallet(player);
    let gift = store.write(|tx| {
        Ledger::new(network, PART, 10, 1).pay(
            tx,
            "start",
            "coins",
            &player.to_string(),
            &reward(10),
        )
    })?;
    let original = store.read(|tx| balance(tx, network, &account))?;
    let ready = std::sync::Barrier::new(2);
    let spend = |name: &str| {
        let consent = Approval::confirmed(network, PART, name, player, &till(), 10, 2);
        ready.wait();
        store.write(|tx| {
            Ledger::new(network, PART, 10, 3).transfer(
                tx,
                name,
                &account,
                &till(),
                10,
                Some(&consent),
            )
        })
    };
    let paid = std::thread::scope(|scope| {
        let one = scope.spawn(|| spend("one"));
        let two = scope.spawn(|| spend("two"));
        [one.join().unwrap(), two.join().unwrap()]
    });
    let receipts: Vec<_> = paid.into_iter().flatten().collect();
    assert_eq!(receipts.len(), 1);
    let purchase = &receipts[0];
    let reverse = |part: &str, name: &str, receipt: &str| {
        store.write(|tx| Ledger::new(network, part, 10, 4).reverse(tx, name, receipt))
    };
    assert!(reverse(PART, "return_coins", &gift[0]).is_err());
    assert!(reverse("test.other", "refund", purchase).is_err());
    let reversal = reverse(PART, "refund", purchase)?;
    assert!(reverse(PART, "again", purchase).is_err());
    assert!(reverse(PART, "undo_refund", &reversal).is_err());
    store.read(|tx| {
        let restored = balance(tx, network, &account)?;
        assert_eq!(restored.amount, original.amount);
        assert!(restored.version > original.version);
        assert_eq!(balance(tx, network, &till())?.amount, 0);
        Ok(())
    })?;
    reverse(PART, "return_coins", &gift[0])?;
    assert_eq!(store.read(|tx| balance(tx, network, &account))?.amount, 0);
    Ok(())
}

#[test]
fn erasure_scrubs_only_the_selected_endpoints_and_cannot_reopen_spent_receipts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let payer = PlayerRef::generate();
    let payee = PlayerRef::generate();
    let id = payer.to_string();
    let buyer = wallet(payer);
    let seller = wallet(payee);
    let receipt = store.write(|tx| {
        let mut ledger = Ledger::new(network, PART, 30, 2);
        ledger.pay(tx, "entry", "coins", &id, &reward(10))?;
        let approval = Approval::confirmed(network, PART, "gift", payer, &seller, 5, 1);
        let receipt = ledger.transfer(tx, "gift", &buyer, &seller, 5, Some(&approval))?;
        let approval = Approval::confirmed(network, PART, "book", payer, &till(), 5, 1);
        ledger.transfer(tx, "book", &buyer, &till(), 5, Some(&approval))?;
        Ok(receipt)
    })?;
    store.write(|tx| {
        let rows = privacy::export(tx, network, &id, 1)?;
        assert_eq!(rows.len(), 4);
        let text = serde_json::to_string(&rows)?;
        assert!(!text.contains(&payee.to_string()));
        assert!(!text.contains(&receipt));
        assert!(privacy::discover(tx, network, &id)?);
        assert_eq!(payments(tx, network, PART)?, 3);
        privacy::erase(tx, network, &id)?;
        // The other two still name the other side.
        assert_eq!(payments(tx, network, PART)?, 2);
        assert!(!privacy::discover(tx, network, &id)?);
        assert!(privacy::export(tx, network, &id, 0)?.is_empty());
        assert_eq!(
            privacy::export(tx, network, &payee.to_string(), 0)?.len(),
            2
        );
        let Owner::Record(record) = till().owner else {
            unreachable!()
        };
        privacy::erase_records(tx, network, &[record].into())?;
        assert_eq!(payments(tx, network, PART)?, 1);
        assert_eq!(balance(tx, network, &till())?, Balance::default());
        let serialized = serde_json::to_string(
            &tx.scan(MOVEMENTS)?
                .into_iter()
                .map(|(_, row)| row.value)
                .collect::<Vec<_>>(),
        )?;
        assert!(!serialized.contains(&id));
        Ok(())
    })?;
    assert!(
        store
            .write(|tx| { Ledger::new(network, PART, 10, 3).reverse(tx, "refund", &receipt) })
            .is_err()
    );
    let again = store.write(|tx| {
        Ledger::new(network, PART, 10, 3).pay(tx, "entry", "coins", &id, &reward(10))
    })?;
    assert!(again.is_empty());
    store.read(|tx| {
        assert_eq!(balance(tx, network, &buyer)?, Balance::default());
        assert_eq!(balance(tx, network, &seller)?.amount, 5);
        Ok(())
    })
}

#[test]
fn pruning_at_the_cutoff_keeps_the_balance_and_prevents_repayment() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let network = NetworkId::generate();
    let player = PlayerRef::generate();
    let grant = |tx: &mut WriteTx| {
        Ledger::new(network, PART, 10, 2).pay(
            tx,
            "entry",
            "coins",
            &player.to_string(),
            &reward(10),
        )
    };
    store.write(|tx| {
        grant(tx)?;
        assert_eq!(privacy::expired(tx, 1)?, 0);
        assert_eq!(privacy::expired(tx, 2)?, 1);
        assert_eq!(payments(tx, network, PART)?, 1);
        assert_eq!(payments(tx, network, "test.other")?, 0);
        assert_eq!(privacy::retain(tx, 2)?, 1);
        assert_eq!(payments(tx, network, PART)?, 0);
        assert_eq!(privacy::retain(tx, 2)?, 0);
        assert_eq!(balance(tx, network, &wallet(player))?.amount, 10);
        Ok(())
    })?;
    assert!(store.write(grant)?.is_empty());
    let left = store.read(|tx| balance(tx, network, &wallet(player)))?;
    assert_eq!(left.amount, 10);
    Ok(())
}
