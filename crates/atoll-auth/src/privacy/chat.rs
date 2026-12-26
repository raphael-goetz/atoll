//! Chat evidence buffers live in the memory of each listener and are gone
//! after the capture window. The source commits the erasure they follow.

use atoll_chat::privacy as owner;

use super::{Source, handlers::project_rows};

pub(super) const NAME: &str = "chat";

pub(super) fn source() -> Source {
    Source {
        name: NAME,
        tables: owner::TABLES,
        // Only erased references have a row, and those never resolve to a
        // person again. Buffered messages are not part of an archive.
        discover: |_, _| Ok(false),
        export: |_, _, _| Ok(None),
        redact: |_, rows| project_rows(rows, &[]),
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
