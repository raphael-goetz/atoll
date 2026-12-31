//! Lists of installed parts for the player who opens one. The control plane
//! checks that the release or a command really leads to the list. A click on
//! a row then becomes the same event as a click on a slot of a menu.

use std::time::{Duration, Instant};

use atoll_control::{
    ClickOutcome, LISTS_PER_EXCHANGE, ListAnswer, ListView, MenuClick,
    settlement::{
        Pins,
        interaction::{Interactions, Reading},
        records,
    },
};
use atoll_kraken::{Kraken, ReleaseManifest, builtin::MENU};
use atoll_store::{ReadTransaction, Storage, Store};
use atoll_types::{ApiError, ContentId, InstanceId, NetworkId, PlayerId, ReleaseId};
use serde_json::json;

use super::{
    Authenticator, Clicks, Key, Offers, PROFILES, Presence, State, Subject, Task, Visit, parts,
    released_entry,
};

/// How often one player may ask for rows within a minute. A click on a row
/// asks again, so this leaves room for a player who tidies up.
const PER_MINUTE: usize = 40;
/// The server looks at its file five times a second, but the node may write
/// it twice in between.
const HANDOVERS: u8 = 4;
/// Nobody waits this long for rows that were ready.
const KEPT: Duration = Duration::from_secs(6);

/// Rows on their way to a server.
pub(super) struct Ready {
    view: ListView,
    size: usize,
    sent: u8,
    since: Instant,
}

impl Clicks {
    /// Whether this player asked for rows too often.
    pub(super) fn eager(&self, network: NetworkId, player: PlayerId) -> bool {
        let rows = self.lock();
        let asked = rows.values().filter(|row| {
            row.network == network
                && row.click.player == player
                && matches!(&row.click.list, Some(list) if list.row.is_none())
        });
        asked.count() >= PER_MINUTE
    }

    /// Keep the rows for the next exchanges of the server's node.
    pub(super) fn ready(&self, key: Key, view: ListView) {
        let size = serde_json::to_vec(&view).map_or(0, |bytes| bytes.len());
        if let Some(row) = self.lock().get_mut(&key) {
            row.ready = Some(Ready {
                view,
                size,
                sent: 0,
                since: Instant::now(),
            });
        }
    }

    /// Rows for the players of one server. Those that were handed over least
    /// often come first, so a busy lobby cannot keep anybody waiting.
    pub(super) fn lists(&self, instance: InstanceId, generation: u64) -> Vec<ListAnswer> {
        let mut rows = self.lock();
        let mut waiting: Vec<_> = rows
            .range_mut((instance, generation, 0)..=(instance, generation, u64::MAX))
            .filter(|(_, row)| matches!(row.state, State::Ended(_)) && row.ready.is_some())
            .collect();
        waiting.sort_by_key(|(key, row)| (row.ready.as_ref().map(|ready| ready.sent), key.2));
        let mut left = LISTS_PER_EXCHANGE;
        let mut answers = Vec::new();
        for (key, row) in waiting {
            let Some(ready) = &mut row.ready else {
                continue;
            };
            let Some(rest) = left.checked_sub(ready.size) else {
                break;
            };
            left = rest;
            ready.sent += 1;
            answers.push(ListAnswer {
                sequence: key.2,
                view: ready.view.clone(),
            });
            if ready.sent >= HANDOVERS || ready.since.elapsed() > KEPT {
                row.ready = None;
            }
        }
        answers
    }
}

/// Entry of a row. One that left the content is still there for a player who
/// has started it, with the graph that this player started.
fn pins(
    store: &Store,
    network: NetworkId,
    manifest: &ReleaseManifest,
    player: PlayerId,
    (family, entry): (&str, ContentId),
) -> Result<Option<Pins>, ApiError> {
    if let Some(row) = manifest.content.get(&entry)
        && row.schema == family
        && !row.tombstone
    {
        return Ok(Some(Pins {
            release: manifest.release,
            root: row.reference(),
            family: family.to_owned(),
        }));
    }
    Ok(store.read(|tx| {
        let Some(profile) = tx.get(PROFILES, &Subject { network, player })? else {
            return Ok(None);
        };
        let started = records::enrolments(tx, network, profile.value.reference)?;
        Ok(started
            .into_iter()
            .find(|pins| pins.root.id == entry && pins.family == family))
    })?)
}

/// What a request for a list asks for. A menu has to show the list in the
/// release that the server runs, and a command has to be on offer.
pub(super) fn task(
    cms: &Kraken,
    (store, network): (&Store, NetworkId),
    offers: &Offers,
    manifest: &ReleaseManifest,
    click: &MenuClick,
    visit: Visit,
) -> Result<Option<Task>, ApiError> {
    let Some(request) = &click.list else {
        return Ok(None);
    };
    let Some(list) = offers.installed.list(&request.list) else {
        return Ok(None);
    };
    let leads = match click.menu {
        Some(menu) => released_entry(cms, manifest, menu, MENU)?
            .is_some_and(|menu| menu["list"] == json!(request.list)),
        None => offers.commands.values().any(|opens| *opens == request.list),
    };
    if !leads || click.release != Some(manifest.release) {
        return Ok(None);
    }
    let Some(row) = &request.row else {
        let mut parts = offers.installed.parts.iter();
        let owner = parts.find(|(_, part)| part.offers.lists.contains_key(&request.list));
        return Ok(owner.map(|(id, _)| Task::Read(id.clone())));
    };
    if !list.words.contains(&row.word) {
        return Ok(None);
    }
    let entry = (list.entry.as_str(), row.entry);
    let Some(pins) = pins(store, network, manifest, click.player, entry)? else {
        return Ok(None);
    };
    let body = json!({"action":row.word,"entry":row.entry});
    Ok(parts::accepted(click, visit, offers, pins, body, None))
}

/// Ask the part for the rows. Without an answer the server shows a sentence.
pub(super) fn read(
    auth: &Authenticator,
    network: NetworkId,
    release: ReleaseId,
    click: &MenuClick,
    parts: Option<&dyn Interactions>,
) -> Result<Result<ListView, ClickOutcome>, ApiError> {
    let (Some(parts), Some(request)) = (parts, &click.list) else {
        return Ok(Err(ClickOutcome::Unavailable));
    };
    let Presence::Here(player, _) = auth.presence(network, click)? else {
        return Ok(Err(ClickOutcome::Expired));
    };
    let reading = Reading {
        network,
        player,
        release,
        list: request.list.clone(),
        locale: request.locale.clone(),
        at: u64::try_from(click.at.into_jiff().as_millisecond()).unwrap_or_default(),
    };
    parts.read(&reading).map(Ok)
}
