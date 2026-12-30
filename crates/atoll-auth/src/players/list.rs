//! Retained visits in the staff directory. A page follows the order kept by
//! [super::visits] and reads the profile and history of the people on it.

use std::{
    collections::BTreeMap,
    ops::ControlFlow,
    sync::{Arc, LazyLock},
    time::Duration,
};

use atoll_ops::{Context, Operation, ReadOperation, Risk, RowCheck, WriteServices};
use atoll_store::ReadTransaction;
use atoll_types::{
    ApiError, Cursor, ErrorCode, NetworkId, Page, Timestamp,
    players::{PlayerRef, Session},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::aead;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{
    FORMER, NAMES, PROFILES, PlayerRecord, RECENT, REFERENCES, Subject, VISITS,
    operations::{Open, PlayerSummary, network, scan},
    privacy, sessions,
    visits::Slot,
};
use crate::{invalid, privacy::history_cutoff};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PlayerListQuery {
    /// Case-insensitive beginning of the current Minecraft name, or of one
    /// that went to somebody else since the last visit.
    #[schemars(length(max = 16))]
    prefix: Option<String>,
    /// Page size, 50 by default.
    #[schemars(range(min = 1, max = 100))]
    limit: Option<u16>,
    /// Continue after the last row of the previous page for this prefix.
    cursor: Option<Cursor>,
    /// Exactly this person, or an empty page. Not together with a prefix.
    reference: Option<PlayerRef>,
}

/// Protects how often and how long somebody was here.
const SESSIONS_GRANT: &str = "players.sessions";

#[derive(Serialize, JsonSchema)]
pub(super) struct KnownPlayer {
    reference: PlayerRef,
    name: String,
    /// Somebody else has this name now. The person gets their new one when
    /// they connect again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    former_name: bool,
    online: bool,
    /// Last departure or most recent live confirmation, if retained.
    last_seen: Option<Timestamp>,
    /// Start of the earliest retained visit. Needs `players.sessions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    first_seen: Option<Timestamp>,
    /// Continuous visits, including the current one. Transfers do not add
    /// visits. Needs `players.sessions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    visits: Option<u64>,
    /// Time connected across retained sessions, including the current one.
    /// Needs `players.sessions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    seconds: Option<u64>,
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
    const DESCRIPTION: &'static str = "Find players by name prefix or by reference in this network. former_name marks somebody whose name belongs to another player now. Lists people who are online or have a visit within the retention period. The first visit, the number of visits and the connected seconds need players.sessions and are left out without it. Continue with the same prefix and the returned cursor.";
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
        let figures = ctx.principal.allows(SESSIONS_GRANT);
        scan(ctx, move |tx, open| {
            page(tx, network, input, Timestamp::now(), figures, open)
        })
        .await
    }

    fn read_grants(output: &Self::Output) -> &'static [&'static str] {
        if output.items.iter().any(|row| row.visits.is_some()) {
            &[SESSIONS_GRANT]
        } else {
            &[]
        }
    }

    const CHECKS_ROWS: bool = true;

    // One player who was hidden, renamed or erased a moment ago must not cost
    // the reader the whole page.
    fn read_rows(output: &Self::Output) -> Option<RowCheck> {
        let selected: Vec<_> = output
            .items
            .iter()
            .map(|row| {
                let name = (row.name.clone(), row.former_name);
                (row.reference, name, row.oldest_end)
            })
            .collect();
        Some(Arc::new(move |ctx, tx| {
            let network = network(ctx)?;
            let now = Timestamp::now();
            let cutoff = history_cutoff(tx, now)?;
            let mut stale = Vec::new();
            for (index, (reference, name, oldest_end)) in selected.iter().enumerate() {
                let profile = match tx.get(REFERENCES, &(network, *reference))? {
                    Some(row) => {
                        let player = row.value;
                        tx.get(PROFILES, &Subject { network, player })?
                    }
                    None => None,
                };
                let current = match profile.map(|row| row.value) {
                    Some(profile) => {
                        profile.reference == *reference
                            && (&profile.profile.name, profile.former_name) == (&name.0, name.1)
                            && profile.visible(tx, network)?
                            && oldest_end.is_none_or(|end| end > cutoff)
                    }
                    None => false,
                };
                if !current {
                    stale.push(index);
                }
            }
            Ok(stale)
        }))
    }
}

/// Read one person, if they are not concealed and are online or have a visit
/// within the retention period. A retained sanction, an orphaned session or an
/// anonymised game result is not an identity.
pub(super) fn known(
    tx: &impl ReadTransaction,
    subject: Subject,
    cutoff: Timestamp,
) -> Result<Option<(PlayerRecord, Vec<Session>)>, ApiError> {
    let Some(profile) = tx.get(PROFILES, &subject)? else {
        return Ok(None);
    };
    let profile = profile.value;
    if !profile.visible(tx, subject.network)? {
        return Ok(None);
    }
    let history = retained(tx, subject, cutoff)?;
    Ok((!history.is_empty()).then_some((profile, history)))
}

/// Sessions that have not expired, also before the next sweep.
fn retained(
    tx: &impl ReadTransaction,
    subject: Subject,
    cutoff: Timestamp,
) -> Result<Vec<Session>, ApiError> {
    let mut history = sessions::history(tx, subject)?;
    privacy::prune_sessions(&mut history, cutoff);
    Ok(history)
}

/// Count known, online and recently active people as of `now`. The figures
/// describe exactly the people staff can list. Only people who were here within
/// the last day need their sessions read.
pub(super) fn summary(
    tx: &impl ReadTransaction,
    network: NetworkId,
    now: Timestamp,
    open: &Open,
) -> Result<PlayerSummary, ApiError> {
    let cutoff = history_cutoff(tx, now)?;
    let day = Duration::from_secs(86_400);
    let mut out = PlayerSummary {
        known: 0,
        online: 0,
        sessions_24h: 0,
        active_24h: 0,
        hourly_starts: vec![0; 24],
    };
    tx.visit_group(RECENT, &network, |(_, reference), row| {
        open.check()?;
        let recent = row.value;
        if !recent.retained(cutoff) || atoll_social::concealed(tx, network, reference)? {
            return Ok(());
        }
        out.known += 1;
        out.online += u64::from(recent.ended.is_none());
        if recent
            .ended
            .and_then(|end| now.duration_since(end))
            .is_some_and(|age| age >= day)
        {
            return Ok(());
        }
        let subject = Subject {
            network,
            player: recent.player,
        };
        let mut active = false;
        for session in retained(tx, subject, cutoff)? {
            if let Some(age) = now.duration_since(session.started_at)
                && age < day
            {
                active = true;
                out.sessions_24h += 1;
                out.hourly_starts[23 - (age.as_secs() / 3600) as usize] += 1;
            }
        }
        out.active_24h += u64::from(active);
        Ok(())
    })?;
    Ok(out)
}

fn row(profile: PlayerRecord, history: Vec<Session>, now: Timestamp, figures: bool) -> KnownPlayer {
    let mut row = KnownPlayer {
        reference: profile.reference,
        name: profile.profile.name,
        former_name: profile.former_name,
        online: false,
        last_seen: None,
        first_seen: None,
        visits: None,
        seconds: None,
        oldest_end: None,
    };
    let mut visits = 0;
    let mut connected = Duration::ZERO;
    // The session writer appends a closed epoch and starts its replacement
    // at the exact same instant. An actual disconnect leaves a gap.
    for session in history {
        if row.last_seen != Some(session.started_at) {
            visits += 1;
        }
        if figures {
            row.first_seen.get_or_insert(session.started_at);
        }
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
    if figures {
        row.visits = Some(visits);
        row.seconds = Some(connected.as_secs());
    }
    row
}

/// A place in the list is the exact start of somebody's visit, which needs
/// `players.sessions`. The key lives as long as the process, so a reader
/// starts again at the first page after a restart.
static CURSORS: LazyLock<Option<aead::LessSafeKey>> = LazyLock::new(|| {
    let bytes: [u8; 32] = super::random().ok()?;
    let key = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &bytes).ok()?;
    Some(aead::LessSafeKey::new(key))
});

fn seal_cursor(slot: &Slot, filter: &str) -> Option<Cursor> {
    let nonce: [u8; aead::NONCE_LEN] = super::random().ok()?;
    let mut sealed = serde_json::to_vec(slot).ok()?;
    CURSORS
        .as_ref()?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(filter.as_bytes()),
            &mut sealed,
        )
        .ok()?;
    sealed.extend(nonce);
    Some(Cursor::new(URL_SAFE_NO_PAD.encode(sealed)))
}

fn open_cursor(cursor: &Cursor, filter: &str) -> Option<Slot> {
    if cursor.as_str().len() > 256 {
        return None;
    }
    let mut sealed = URL_SAFE_NO_PAD.decode(cursor.as_str()).ok()?;
    let nonce = sealed.split_off(sealed.len().checked_sub(aead::NONCE_LEN)?);
    let slot = CURSORS
        .as_ref()?
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(&nonce).ok()?,
            aead::Aad::from(filter.as_bytes()),
            &mut sealed,
        )
        .ok()?;
    serde_json::from_slice(slot).ok()
}

fn page(
    tx: &impl ReadTransaction,
    network: NetworkId,
    input: PlayerListQuery,
    now: Timestamp,
    figures: bool,
    open: &Open,
) -> Result<Page<KnownPlayer>, ApiError> {
    let limit = usize::from(input.limit.unwrap_or(50));
    if !(1..=100).contains(&limit) {
        return Err(invalid("Choose a page size from 1 to 100."));
    }
    let cutoff = history_cutoff(tx, now)?;
    if let Some(reference) = input.reference {
        if input.prefix.is_some() || input.cursor.is_some() {
            return Err(invalid("Choose either a name or one player."));
        }
        // A person who is concealed and one who never existed look the same.
        let found = match tx.get(REFERENCES, &(network, reference))? {
            Some(player) => known(
                tx,
                Subject {
                    network,
                    player: player.value,
                },
                cutoff,
            )?,
            None => None,
        };
        return Ok(Page {
            items: found
                .into_iter()
                .map(|(profile, history)| row(profile, history, now, figures))
                .collect(),
            next_cursor: None,
        });
    }
    let prefix = input.prefix.unwrap_or_default().to_ascii_lowercase();
    if !prefix.is_empty()
        && !atoll_types::access::is_player_name(&prefix)
        && !super::marked_name(&prefix, true)
    {
        return Err(invalid("Enter the beginning of a Minecraft name."));
    }
    let filter = format!("{network}:{prefix}");
    let after = input
        .cursor
        .map(|token| {
            open_cursor(&token, &filter)
                .ok_or_else(|| invalid("Choose the first page again for this search."))
        })
        .transpose()?;

    let mut items = Vec::new();
    let mut last = None;
    let mut more = false;
    let mut take = |slot: Slot, player| -> Result<ControlFlow<()>, ApiError> {
        open.check()?;
        let Some((profile, history)) = known(tx, Subject { network, player }, cutoff)? else {
            return Ok(ControlFlow::Continue(()));
        };
        if items.len() == limit {
            more = true;
            return Ok(ControlFlow::Break(()));
        }
        items.push(row(profile, history, now, figures));
        last = Some(slot);
        Ok(ControlFlow::Continue(()))
    };
    if prefix.is_empty() {
        // Rows are in the order of the list, so stop behind the page.
        tx.visit_group_from(RECENT, &network, after.as_ref(), |slot, row| {
            if Some(&slot) == after.as_ref() || !row.value.retained(cutoff) {
                open.check()?;
                return Ok(ControlFlow::Continue(()));
            }
            Ok(take(slot, row.value.player)?)
        })?;
    } else {
        // Names are sorted, so only those with this beginning are read. Look
        // at the people behind them in the order of the list.
        let mut found = BTreeMap::new();
        // The space before a former holder's UUID sorts before the closing
        // JSON quote of a complete name. Include it in the lower bound.
        let former = format!("{prefix} ");
        for (table, start) in [(NAMES, &prefix), (FORMER, &former)] {
            tx.visit_group_from(table, &network, Some(start), |name, row| {
                open.check()?;
                if !name.starts_with(&prefix) {
                    return Ok(ControlFlow::Break(()));
                }
                let player = row.value;
                if let Some(slot) = tx.get(VISITS, &Subject { network, player })?
                    && after.as_ref().is_none_or(|after| slot.value > *after)
                {
                    found.insert(slot.value, player);
                }
                Ok(ControlFlow::Continue(()))
            })?;
        }
        for (slot, player) in found {
            if take(slot, player)?.is_break() {
                break;
            }
        }
    }
    let next_cursor = last
        .filter(|_| more)
        .map(|slot| {
            seal_cursor(&slot, &filter).ok_or_else(|| {
                ApiError::new(ErrorCode::Internal, "Could not continue the player list.")
            })
        })
        .transpose()?;
    Ok(Page { items, next_cursor })
}

#[cfg(test)]
mod tests;
