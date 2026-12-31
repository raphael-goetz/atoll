//! Rows of a list for the one player who opened it. Every entry costs one
//! call under the same snapshot and one work allowance. A call that wants to
//! change or pay anything is refused, so there is nothing to settle.
use std::collections::BTreeMap;

use atoll_control::{
    LIST_BYTES, ListRow, ListView,
    settlement::{
        Caller, DeliveryRequest, Pins, Trigger,
        failures::{self, Lists},
        interaction::Reading,
        records,
    },
};
use atoll_kraken::Kraken;
use atoll_part::{
    ActivePart, ActiveSet, Kind,
    list::{LIST_ENTRIES, List, item},
};
use atoll_store::{ReadTransaction, Result, Snapshot, Storage, parts::SETS};
use serde_json::{Value, json};

use super::{
    Host, Turn,
    access::{self, Access},
    denied, gate, guest_error, invalid,
    reads::{Inputs, Reads, Releases},
    recipe, unavailable,
};

/// Longest name and longest line, in characters. A window cuts more.
const NAME: usize = 64;
const LINE: usize = 160;
/// Picture for a row whose own is no item of Minecraft.
const PAPER: &str = "minecraft:paper";

type Texts = BTreeMap<String, String>;

/// The part's messages for one player: their language first, then English,
/// then whatever language there is.
fn texts(owner: &ActivePart, locale: &str) -> Result<Texts> {
    let plain = |tag: &str| tag.to_lowercase().replace('_', "-");
    let wanted = plain(locale);
    let language = wanted.split('-').next().unwrap_or_default();
    let mut files = Vec::new();
    for (_, item) in &owner.manifest.provide {
        if !matches!(item.kind, Kind::Texts {}) {
            continue;
        }
        let name = item.file.rsplit('/').next().unwrap_or_default();
        let tag = plain(name.strip_suffix(".json").unwrap_or(name));
        let rank = match tag.split('-').next() {
            _ if tag == wanted => 3,
            Some(other) if other == language => 2,
            Some("en") => 1,
            _ => 0,
        };
        files.push((rank, item.file.as_str()));
    }
    files.sort_unstable();
    let mut texts = Texts::new();
    for (_, file) in files {
        let bytes = owner.file(file).map_err(|_| unavailable())?;
        texts.extend(serde_json::from_slice::<Texts>(&bytes)?);
    }
    Ok(texts)
}

/// Text of the part or of an entry as a window shows it, without codes.
fn clean(text: &str, longest: usize) -> String {
    let mut clean: String = text
        .chars()
        .filter(|c| !c.is_control() && *c != '\u{a7}')
        .take(longest + 1)
        .collect();
    if clean.chars().count() > longest {
        clean = clean.chars().take(longest - 1).collect();
        clean.push('…');
    }
    clean
}

/// Put the numbers and texts of a row into a message.
fn fill(text: &str, row: &Value) -> Result<String> {
    let mut line = String::new();
    let mut rest = text;
    while let Some((before, tail)) = rest.split_once('{') {
        let (field, tail) = tail.split_once('}').ok_or_else(invalid)?;
        line.push_str(before);
        match &row[field] {
            Value::String(text) => line.push_str(text),
            Value::Number(number) => match number.as_f64().filter(|n| n.fract() == 0.0) {
                Some(whole) => line.push_str(&format!("{whole:.0}")),
                None => line.push_str(&number.to_string()),
            },
            _ => return Err(invalid()),
        }
        rest = tail;
    }
    line.push_str(rest);
    Ok(line)
}

/// A drawn row with the place of its look.
struct Drawn {
    order: usize,
    row: ListRow,
    /// Name of a picture that Minecraft does not have.
    unknown: Option<String>,
}

/// Draw one answer of the function. An empty look leaves the entry out.
fn row(list: &List, texts: &Texts, pins: &Pins, answer: &Value) -> Result<Option<Drawn>> {
    let look = answer["look"].as_str().unwrap_or_default();
    if look.is_empty() {
        return Ok(None);
    }
    let order = list.looks.iter().position(|own| own.id == look);
    let order = order.ok_or_else(invalid)?;
    let look = &list.looks[order];
    let lines = look.lines.iter().map(|id| {
        let text = texts.get(id).ok_or_else(invalid)?;
        Ok(clean(&fill(text, answer)?, LINE))
    });
    let own = answer["picture"].as_str().filter(|own| item(own));
    let picture = own.unwrap_or(&look.picture);
    // The checker knows no items, and content can name any. The server would
    // not draw a window with an unknown one.
    let known = atoll_pumpkin::game_kit_item(picture);
    Ok(Some(Drawn {
        order,
        row: ListRow {
            entry: pins.root.id,
            picture: if known { picture } else { PAPER }.to_owned(),
            name: clean(answer["name"].as_str().unwrap_or_default(), NAME),
            lines: lines.collect::<Result<_>>()?,
            click: look.click.clone(),
        },
        unknown: (!known).then(|| picture.to_owned()),
    }))
}

impl Host {
    /// Say which chat commands open a list now. A part that is switched on
    /// but does not run has none. The proxy needs the names as well, because
    /// a Bedrock client sends every command there and it forwards no other.
    pub(super) fn offer_commands(&self, active: &ActiveSet) -> Result<()> {
        let set = self.store.read(|tx| tx.get(SETS, &self.network))?;
        let commands: BTreeMap<_, _> = set
            .iter()
            .flat_map(|row| row.value.commands())
            .filter(|(_, list)| active.contribution(list).is_some())
            .map(|(name, list)| (name.to_owned(), list.to_owned()))
            .collect();
        self.switches
            .offer_commands(commands.keys().cloned().collect());
        self.auth.offer_commands(self.network, commands);
        Ok(())
    }

    /// Entries of the player's content, and those that this player started
    /// with the graph from that time, in the order of their keys.
    fn entries(
        &self,
        tx: &impl ReadTransaction,
        releases: &Releases,
        family: &str,
        reading: &Reading,
    ) -> Result<Vec<Pins>> {
        let cms = Kraken::new(self.store.clone(), self.network);
        let manifest = releases.get(&cms, reading.release)?;
        let mut entries: BTreeMap<_, _> = manifest
            .content
            .iter()
            .filter(|(_, row)| row.schema == family && !row.tombstone)
            .map(|(id, row)| {
                let pins = Pins {
                    release: reading.release,
                    root: row.reference(),
                    family: family.to_owned(),
                };
                (*id, (row.key.to_string(), pins))
            })
            .collect();
        for pins in records::enrolments(tx, self.network, reading.player)? {
            if pins.family == family {
                let id = pins.root.id;
                let key = entries
                    .remove(&id)
                    .map_or_else(|| id.to_string(), |old| old.0);
                entries.insert(id, (key, pins));
            }
        }
        let mut entries: Vec<_> = entries.into_values().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.truncate(LIST_ENTRIES);
        Ok(entries.into_iter().map(|(_, pins)| pins).collect())
    }

    fn rows(
        &self,
        active: &ActiveSet,
        owner: &ActivePart,
        list: &List,
        texts: &Texts,
        reading: &Reading,
    ) -> Result<(Vec<ListRow>, Lists)> {
        let _place = self.gate.enter(&owner.manifest.id, Turn::list())?;
        let releases = Releases::default();
        let request = |pins: Pins| DeliveryRequest {
            network: self.network,
            generation: active.generation(),
            consumer: reading.list.clone(),
            trigger: Trigger {
                id: format!("list/{}/{}", reading.list, pins.root.id),
                kind: reading.list.clone(),
                version: list.version,
                source: owner.manifest.id.clone(),
                occurred_at: reading.at,
                body: json!({}),
                proof: None,
            },
            caller: Caller::Player(reading.player),
            subject: Some(reading.player),
            pins: Some(pins),
            arguments: json!({}),
        };
        let entries = |tx: &Snapshot| self.entries(tx, &releases, &list.entry, reading);
        let Some(first) = self.store.read(entries)?.pop() else {
            return Ok(Default::default());
        };
        // The person who installed the part can lose a right at any time.
        // Every call needs the same rights, so one check is enough.
        let access = Access::resolve(active, &request(first))?;
        self.store.preview_write(|tx| {
            access.check(&self.context, tx, self.network, active.generation())
        })?;
        let (provider, service, function) = access::function(active, &list.uses)?;
        let bytes = provider.file(&service.file).map_err(|_| unavailable())?;
        let mut budget = self.sandbox()?.recipe();
        // Each entry that could not be read, and why.
        let mut lost = Vec::new();
        let mut rows = self.store.read(|tx| {
            let mut draw = |mut request: DeliveryRequest| -> Result<Option<Drawn>> {
                let load = |request: &DeliveryRequest, reads: &mut Reads| {
                    let inputs = Inputs {
                        store: &self.store,
                        tx,
                        request,
                        active,
                        releases: &releases,
                    };
                    inputs.load(reads, &list.uses, &request.arguments)
                };
                let mut reads = Reads::default();
                let mut loaded = load(&request, &mut reads);
                // The version that a click on this row would work with.
                if let Some(pins) = reads.kept.take() {
                    request.pins = Some(pins);
                    loaded = load(&request, &mut reads);
                }
                let (delivery, _) = loaded?;
                let proposal = budget.handle(&bytes, &delivery).map_err(guest_error)?;
                if !proposal.changes.is_empty() || !proposal.effects.is_empty() {
                    return Err(denied());
                }
                let answer = serde_json::from_str(&proposal.output)?;
                recipe::check_ports(&function.outputs, &answer)?;
                let pins = request.pins.as_ref().ok_or_else(invalid)?;
                row(list, texts, pins, &answer)
            };
            let mut rows = Vec::new();
            // The player can have started another entry since the first look.
            for pins in entries(tx)? {
                let entry = pins.root.id;
                match draw(request(pins)) {
                    Ok(row) => rows.extend(row),
                    // It must not cost the player the others.
                    Err(error) => lost.push((entry, error)),
                }
            }
            Ok(rows)
        })?;
        if let Some((entry, error)) = lost.first() {
            tracing::warn!(list = %reading.list, count = lost.len(), %entry, %error, "Entries of a list were not read, so players do not see them");
        }
        rows.sort_by_cached_key(|drawn| {
            let row = &drawn.row;
            (drawn.order, row.name.to_lowercase(), row.entry)
        });
        let unknown = rows
            .iter()
            .find_map(|drawn| Some((drawn.unknown.as_ref()?, drawn)));
        if let Some((picture, drawn)) = unknown {
            tracing::warn!(list = %reading.list, entry = %drawn.row.entry, picture, "Minecraft has no such item, so players see paper");
        }
        let short = Lists {
            pictures: unknown.is_some(),
            entries: !lost.is_empty(),
        };
        let mut left = LIST_BYTES;
        let mut fitting = Vec::with_capacity(rows.len());
        for Drawn { row, .. } in rows {
            let size = serde_json::to_vec(&row)?.len();
            let Some(rest) = left.checked_sub(size) else {
                break;
            };
            left = rest;
            fitting.push(row);
        }
        Ok((fitting, short))
    }

    /// Read a list. A part that fails still has its own sentence for that.
    pub(super) fn list(&self, reading: &Reading) -> Result<ListView> {
        if reading.network != self.network {
            return Err(denied());
        }
        let active = self.active()?;
        let (owner, _) = active.contribution(&reading.list).ok_or_else(invalid)?;
        let list = owner.documents.lists.get(&reading.list);
        let list = list.ok_or_else(invalid)?;
        let texts = texts(owner, &reading.locale)?;
        let say = |id: &str| texts.get(id).map(|text| clean(text, LINE));
        let rows = match self.rows(&active, owner, list, &texts, reading) {
            // A crowd is no fault of the part. The player reads it and tries again.
            Err(error) if gate::busy(&error) => return Err(error),
            rows => rows,
        };
        let outcome = [(owner.manifest.id.clone(), rows.is_ok())];
        failures::clicked(&self.store, self.network, active.generation(), &outcome)?;
        let mut view = ListView {
            title: say(&list.title).unwrap_or_default(),
            ..Default::default()
        };
        match rows {
            Ok((rows, short)) => {
                failures::listed(&self.store, self.network, &owner.manifest.id, short)?;
                if rows.is_empty() {
                    let lost = short.entries;
                    view.note = say(if lost { &list.failed } else { &list.empty });
                }
                view.rows = rows;
            }
            Err(error) => {
                tracing::warn!(list = %reading.list, %error, "The rows of a list were not read");
                view.note = say(&list.failed);
            }
        }
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_that_minecraft_does_not_have_becomes_paper_and_keeps_its_name() {
        let list: List = serde_json::from_value(json!({
            "version":1, "entry":"trail.quest", "uses":"trail.quests.overview",
            "title":"t", "empty":"t", "failed":"t",
            "looks":[
                {"id":"open","picture":"minecraft:compass"},
                {"id":"odd","picture":"minecraft:compas"}
            ]
        }))
        .unwrap();
        let pins = Pins {
            release: atoll_types::ReleaseId::generate(),
            root: atoll_kraken::RevisionRef {
                id: atoll_types::ContentId::generate(),
                revision: 1,
            },
            family: "trail.quest".into(),
        };
        let draw = |answer: Value| {
            let drawn = row(&list, &Texts::new(), &pins, &answer).unwrap().unwrap();
            (drawn.row.picture, drawn.unknown)
        };
        let known = |name: &str| (name.to_owned(), None);
        let paper = |name: &str| (PAPER.to_owned(), Some(name.to_owned()));
        let (compass, compas) = ("minecraft:compass", "minecraft:compas");
        assert_eq!(draw(json!({"look":"open"})), known(compass));
        assert_eq!(draw(json!({"look":"odd"})), paper(compas));
        let own = json!({"look":"odd","picture":"minecraft:map"});
        assert_eq!(draw(own), known("minecraft:map"));
        let own = json!({"look":"open","picture":"minecraft:mapp"});
        assert_eq!(draw(own), paper("minecraft:mapp"));
    }

    #[test]
    fn numbers_and_texts_fill_a_message_without_any_code() {
        let row = json!({"done":2.0,"of":3,"share":0.5,"who":"\u{a7}4Mia\n"});
        let show = |text: &str| fill(text, &row).map(|text| clean(&text, 20));
        assert_eq!(show("{done} of {of} done").unwrap(), "2 of 3 done");
        assert_eq!(show("{share} for {who}").unwrap(), "0.5 for 4Mia");
        assert!(show("{missing}").is_err() && show("{done").is_err());
        assert_eq!(
            show("a text that is much too long").unwrap(),
            "a text that is much…"
        );
    }
}
