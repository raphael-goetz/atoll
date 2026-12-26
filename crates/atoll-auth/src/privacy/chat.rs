//! Chat evidence buffers live in the memory of each listener and are gone
//! after the capture window. The source commits the erasure they follow.

use atoll_chat::privacy as owner;
use serde_json::json;

use super::{Source, handlers::project_rows};

pub(super) const NAME: &str = "chat";

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES,
        discover: |tx, who| Ok(owner::notice(tx, who.subject.network, who.reference)?.is_some()),
        export: |tx, who, limits| {
            let Some(at) = owner::notice(tx, who.subject.network, who.reference)? else {
                return Ok(None);
            };
            Ok(owner::deadline(at)
                .filter(|end| *end > limits.now)
                .map(|end| json!([{"erased_at":at, "expires_at":end}])))
        },
        redact: |_, rows| project_rows(rows, &["erased_at", "expires_at"]),
        erase: |tx, who, limits, _| {
            if limits.account_only() {
                return Ok(());
            }
            owner::erase(tx, who.subject.network, who.reference, limits.now)
        },
        preview: |tx, limits| owner::preview(tx, limits.now),
        retain: |tx, limits| owner::retain(tx, limits.now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        players::Subject,
        privacy::{Retention, Target},
    };
    use atoll_store::{Storage, Store};
    use atoll_types::{NetworkId, Timestamp, players::PlayerRef};

    #[test]
    fn reattached_enforcement_reference_exposes_only_its_live_notice() -> atoll_store::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        let now = Timestamp::now();
        let end = owner::deadline(now).unwrap();
        let who = Target {
            reference: PlayerRef::generate(),
            account: None,
            subject: Subject {
                network: NetworkId::generate(),
                player: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            },
        };
        let source = source();
        store.write(|tx| {
            owner::erase(tx, who.subject.network, who.reference, now)?;
            Ok(())
        })?;
        store.read(|tx| {
            assert!((source.discover)(tx, who)?);
            let other = Target {
                reference: PlayerRef::generate(),
                ..who
            };
            assert!(!(source.discover)(tx, other)?);
            let rows = (source.export)(tx, who, &Retention::load(tx, now)?)?.unwrap();
            assert_eq!(
                (source.redact)(who, rows)?,
                json!([{"erased_at":now, "expires_at":end}])
            );
            let due = Retention::load(tx, end)?;
            assert!((source.export)(tx, who, &due)?.is_none());
            assert_eq!((source.preview)(tx, &due)?, 1);
            Ok(())
        })?;
        store.write(|tx| {
            let due = Retention::load(tx, end)?;
            assert_eq!((source.retain)(tx, &due)?, 1);
            assert_eq!((source.retain)(tx, &due)?, 0);
            Ok(())
        })
    }
}
