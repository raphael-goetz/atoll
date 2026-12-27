//! Retained visits in the staff directory. Build pages from existing indexes
//! and histories, so privacy erasure needs no additional projection to clear.

use std::{cmp::Reverse, collections::BTreeMap, sync::Arc, time::Duration};

use atoll_ops::{Context, Operation, ReadCheck, ReadOperation, Risk, WriteServices};
use atoll_store::{ReadTransaction, Storage};
use atoll_types::{
    ApiError, Cursor, ErrorCode, NetworkId, Page, Timestamp,
    players::{PlayerRef, Session},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    NAMES, PROFILES, PlayerRecord, Subject, operations::network, privacy, resolve, sessions,
};
use crate::{Service, forbidden, invalid, privacy::history_cutoff};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PlayerListQuery {
    /// Case-insensitive beginning of the current Minecraft name.
    #[schemars(length(max = 16))]
    prefix: Option<String>,
    /// Page size, 50 by default.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u16>,
    /// Continue after the last row of the previous page for this prefix.
    cursor: Option<Cursor>,
}

#[derive(Serialize, JsonSchema)]
pub(super) struct KnownPlayer {
    reference: PlayerRef,
    name: String,
    online: bool,
    /// Last departure or most recent live confirmation, if retained.
    last_seen: Option<Timestamp>,
    /// Start of the earliest retained visit.
    first_seen: Option<Timestamp>,
    /// Continuous visits, including the current one. Transfers do not add visits.
    visits: u64,
    /// Time connected across retained sessions, including the current one.
    seconds: u64,
    // Check expiry again before releasing the page, without loading every
    // session while holding the audit writer.
    #[serde(skip)]
    oldest_end: Option<Timestamp>,
}

pub(super) struct List;

impl Operation for List {
    type Input = PlayerListQuery;
    type Output = Page<KnownPlayer>;
    const NAME: &'static str = "player.list";
    const SUMMARY: &'static str = "List known players by newest visit";
    const DESCRIPTION: &'static str = "Find players by current name prefix in this network. Returns retained visit counts and connected seconds. A known profile with no retained visits has no dates. Continue with the same prefix and the returned cursor.";
    const CAPABILITY: &'static str = "players.read";
    const RISK: Risk = Risk::Read;
    const IDEMPOTENT: bool = true;
}

impl ReadOperation for List {
    async fn execute(
        &self,
        ctx: &Context,
        input: PlayerListQuery,
    ) -> Result<Self::Output, ApiError> {
        let network = network(ctx)?;
        ctx.service::<WriteServices>()?;
        let store = ctx.service::<Service>()?.0.store.clone();
        tokio::task::spawn_blocking(move || {
            store
                .read(|tx| Ok(page(tx, network, input, Timestamp::now())?))
                .map_err(ApiError::from)
        })
        .await
        .map_err(|_| ApiError::new(ErrorCode::Internal, "Player worker stopped"))?
    }

    fn read_check(output: &Self::Output) -> Option<ReadCheck> {
        let selected: Vec<_> = output
            .items
            .iter()
            .map(|row| (row.reference, row.name.clone(), row.oldest_end))
            .collect();
        Some(Arc::new(move |ctx, tx| {
            let network = network(ctx)?;
            let now = Timestamp::now();
            let cutoff = history_cutoff(tx, now)?;
            for (reference, name, oldest_end) in &selected {
                let subject = resolve(tx, network, *reference)?;
                let profile = tx.get(PROFILES, &subject)?.ok_or_else(forbidden)?.value;
                if profile.reference != *reference
                    || profile.profile.name != *name
                    || !profile.visible(tx, network, now)?
                    || oldest_end.is_some_and(|end| end <= cutoff)
                {
                    return Err(forbidden());
                }
            }
            Ok(())
        }))
    }
}

/// Read one network and one player's history at a time. A retained sanction,
/// an orphaned session or an anonymised game result is not an identity.
pub(super) fn visit(
    tx: &impl ReadTransaction,
    network: NetworkId,
    prefix: &str,
    now: Timestamp,
    mut include: impl FnMut(PlayerRecord, Vec<Session>) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    let cutoff = history_cutoff(tx, now)?;
    tx.visit_group(NAMES, &network, |name, row| {
        if !name.starts_with(prefix) {
            return Ok(());
        }
        let subject = Subject {
            network,
            player: row.value,
        };
        let Some(profile) = tx.get(PROFILES, &subject)? else {
            return Ok(());
        };
        let profile = profile.value;
        if !profile.profile.name.eq_ignore_ascii_case(&name)
            || !profile.visible(tx, network, now)?
        {
            return Ok(());
        }
        let mut history = sessions::history(tx, subject)?;
        privacy::prune_sessions(&mut history, cutoff);
        include(profile, history)?;
        Ok(())
    })?;
    Ok(())
}

// The last visit's start stays stable over transfers, heartbeats and a
// disconnect. An opaque reference breaks ties, including profiles with no
// retained sessions. No offsets into hidden or subsequently deleted rows.
type Position = (Reverse<Option<Timestamp>>, PlayerRef);

fn visits(profile: PlayerRecord, history: Vec<Session>, now: Timestamp) -> (Position, KnownPlayer) {
    let mut row = KnownPlayer {
        reference: profile.reference,
        name: profile.profile.name,
        online: false,
        last_seen: None,
        first_seen: None,
        visits: 0,
        seconds: 0,
        oldest_end: None,
    };
    let mut last_visit = None;
    let mut connected = Duration::ZERO;
    // The session writer appends a closed epoch and starts its replacement
    // at the exact same instant. An actual disconnect leaves a gap.
    for session in history {
        if row.last_seen != Some(session.started_at) {
            row.visits += 1;
            last_visit = Some(session.started_at);
        }
        row.first_seen.get_or_insert(session.started_at);
        row.online = session.ended_at.is_none();
        if let Some(end) = session.ended_at {
            row.oldest_end.get_or_insert(end);
        }
        row.last_seen = Some(session.ended_at.unwrap_or_else(|| {
            session
                .world_confirmed_at
                .max(session.proxy_confirmed_at)
                .max(session.backend_confirmed_at)
        }));
        let end = session.ended_at.unwrap_or(now);
        if let Some(elapsed) = end.duration_since(session.started_at) {
            connected = connected.saturating_add(elapsed);
        }
    }
    row.seconds = connected.as_secs();
    ((Reverse(last_visit), row.reference), row)
}

fn page(
    tx: &impl ReadTransaction,
    network: NetworkId,
    input: PlayerListQuery,
    now: Timestamp,
) -> Result<Page<KnownPlayer>, ApiError> {
    let limit = usize::from(input.limit.unwrap_or(50));
    if !(1..=100).contains(&limit) {
        return Err(invalid("Choose a page size from 1 to 100."));
    }
    let prefix = input.prefix.unwrap_or_default().to_ascii_lowercase();
    if prefix.len() > 16
        || !prefix
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        return Err(invalid("Enter the beginning of a Minecraft name."));
    }
    let filter = blake3::hash(format!("{network}:{prefix}").as_bytes()).to_hex();
    let after = input
        .cursor
        .map(|token| {
            let invalid_cursor = || invalid("Choose the first page again for this search.");
            if token.as_str().len() > 256 {
                return Err(invalid_cursor());
            }
            let bytes = URL_SAFE_NO_PAD
                .decode(token.as_str())
                .map_err(|_| invalid_cursor())?;
            let (position, binding): (Position, String) =
                serde_json::from_slice(&bytes).map_err(|_| invalid_cursor())?;
            if binding != filter.as_str() {
                return Err(invalid_cursor());
            }
            Ok(position)
        })
        .transpose()?;

    let mut rows = BTreeMap::new();
    let mut more = false;
    visit(tx, network, &prefix, now, |profile, history| {
        let (position, row) = visits(profile, history, now);
        if after.is_none_or(|last| position > last) {
            rows.insert(position, row);
            if rows.len() > limit {
                rows.pop_last();
                more = true;
            }
        }
        Ok(())
    })?;
    let next_cursor = if let Some((position, _)) = rows.last_key_value().filter(|_| more) {
        let bytes = serde_json::to_vec(&(position, filter.as_str())).map_err(|_| {
            ApiError::new(ErrorCode::Internal, "Could not continue the player list.")
        })?;
        Some(Cursor::new(URL_SAFE_NO_PAD.encode(bytes)))
    } else {
        None
    };
    Ok(Page {
        items: rows.into_values().collect(),
        next_cursor,
    })
}

#[cfg(test)]
mod tests;
