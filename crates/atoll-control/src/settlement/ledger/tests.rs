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
    assert!(replay(network).is_err());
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
