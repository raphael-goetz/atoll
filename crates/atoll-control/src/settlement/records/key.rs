//! Build the ordered key once in declaration order. JSON object order,
//! delimiter characters and numeric spelling must not select other records.

use super::{
    ApiError, BTreeSet, ErrorCode, KeyKind, Period, Pins, PlayerRef, Result, Row, State, Value,
    digest, invalid,
};
use atoll_types::{
    ContentId,
    players::{find_uuid, personal_ids},
};

fn player(value: &Value) -> Result<PlayerRef> {
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("Use a network player reference in every marked player field"))
}

fn entry(value: &Value) -> Result<ContentId> {
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid("Select a published entry for this record"))
}

impl State {
    pub(super) fn encode(&self, key: &Value, prefix: bool) -> Result<String> {
        let wrong = || invalid("Supply the declared record key in full or by its leading fields");
        let fields = key.as_object().ok_or_else(wrong)?;
        let columns = self.columns.get(..fields.len()).ok_or_else(wrong)?;
        if prefix == (columns.len() == self.columns.len()) {
            return Err(wrong());
        }
        let mut encoded = String::new();
        for column in columns {
            let value = fields.get(&column.name).ok_or_else(wrong)?;
            match column.kind {
                KeyKind::Number => {
                    let n = value.as_u64().ok_or_else(wrong)?;
                    encoded.push_str(&format!("n{n:016x}"));
                }
                KeyKind::Entry => {
                    encoded.push('e');
                    encoded.push_str(&entry(value)?.to_string());
                }
                KeyKind::Player => {
                    encoded.push('p');
                    encoded.push_str(&player(value)?.to_string());
                }
                KeyKind::Text => {
                    let text = value.as_str().filter(|s| s.len() <= 96).ok_or_else(wrong)?;
                    encoded.push('t');
                    // Sort UTF-8 bytes directly, with no JSON escaping.
                    const HEX: &[u8] = b"0123456789abcdef";
                    for b in text.bytes() {
                        encoded.push(char::from(HEX[usize::from(b >> 4)]));
                        encoded.push(char::from(HEX[usize::from(b & 15)]));
                    }
                }
            }
            // Sort an exact column before a longer string with this prefix.
            encoded.push('!');
        }
        Ok(encoded)
    }

    pub(super) fn key_players(&self, key: &Value) -> Result<BTreeSet<PlayerRef>> {
        self.columns
            .iter()
            .filter(|c| c.kind == KeyKind::Player)
            .map(|column| player(&key[&column.name]))
            .collect()
    }

    pub(super) fn owner(&self, key: &Value) -> Result<Option<PlayerRef>> {
        let mut players = self.columns.iter().filter(|c| c.kind == KeyKind::Player);
        let mut entries = self.columns.iter().filter(|c| c.kind == KeyKind::Entry);
        match (
            players.next(),
            players.next(),
            entries.next(),
            entries.next(),
        ) {
            (Some(column), None, Some(_), None) => Ok(Some(player(&key[&column.name])?)),
            _ => Ok(None),
        }
    }

    /// Whether the key names one entry and no player.
    pub(super) fn alone(&self) -> bool {
        let count = |kind| self.columns.iter().filter(|c| c.kind == kind).count();
        count(KeyKind::Entry) == 1 && count(KeyKind::Player) == 0
    }

    /// The identity under which a reward is paid once. Every day or week has
    /// its own, and a player who starts over within it gets the same again.
    pub(super) fn enrolment(&self, key: &Value, period: Option<&Period>) -> Result<String> {
        let Some(owner) = self.owner(key)? else {
            return Ok(String::new());
        };
        let column = self
            .columns
            .iter()
            .find(|c| c.kind == KeyKind::Entry)
            .ok_or_else(|| invalid("Select an entry for enrolment"))?;
        let root = entry(&key[&column.name])?;
        let network = self.group.0;
        let id = match period {
            Some(period) => digest(&("enrolment", network, owner, root, &period.name)),
            None => digest(&("enrolment", network, owner, root)),
        };
        Ok(id?.to_string())
    }

    /// Only a record with a player keeps the version of its entry. One for
    /// everybody goes on under each version, or whoever starts after the next
    /// publication could never use it together with a record of their own.
    pub(super) fn personal(&self) -> bool {
        self.columns.iter().any(|c| c.kind == KeyKind::Player)
    }

    /// The version to save with a record. The host has to know one of the
    /// entry in the key, also for a record that does not keep it.
    pub(super) fn pins(&self, row: &Row, supplied: Option<&Pins>) -> Result<Option<Pins>> {
        let entries = self.columns.iter().filter(|c| c.kind == KeyKind::Entry);
        if entries.clone().next().is_none() {
            return Ok(None);
        }
        let pins = row
            .pins
            .as_ref()
            .or(supplied)
            .ok_or_else(|| invalid("Pin the selected entry before saving this record"))?;
        if supplied.is_some_and(|new| new != pins) {
            return Err(crate::conflict("Keep the original release for this record").into());
        }
        for column in entries {
            if column.definition.as_deref() == Some(pins.family.as_str())
                && entry(&row.key[&column.name])? == pins.root.id
                && pins.root.revision > 0
            {
                return Ok(self.personal().then(|| pins.clone()));
            }
        }
        Err(invalid("Pin the entry named in the record key"))
    }

    pub(super) fn add_players(
        &self,
        value: &Value,
        subjects: &mut BTreeSet<PlayerRef>,
    ) -> Result<()> {
        // Bound fan-out even when multiple marks traverse the same arrays.
        let mut visits = 8_192;
        for pattern in &self.players {
            marked(value, pattern, subjects, &mut visits)?;
        }
        Ok(())
    }

    /// Export and erasure find a record by the players in its key and in its
    /// marked fields. Nobody would find another ID in it, so refuse it.
    pub(super) fn check_marks(
        &self,
        key: &Value,
        value: &Value,
        subjects: &BTreeSet<PlayerRef>,
    ) -> Result<()> {
        let hidden = |text: &str| {
            find_uuid(text).is_some()
                || personal_ids(text).any(|id| {
                    !id.parse::<PlayerRef>()
                        .is_ok_and(|player| subjects.contains(&player))
                })
        };
        let mut texts = self.columns.iter().filter(|c| c.kind == KeyKind::Text);
        if !texts.any(|c| key[&c.name].as_str().is_some_and(&hidden)) && !any(value, &hidden) {
            return Ok(());
        }
        // Do not name the field. Its name can be the one of a player.
        let text = format!(
            "A record of {} holds the ID of a person outside its player fields. Mark the field in players or leave the ID out",
            self.id()
        );
        // After a click the player only learns that it failed.
        tracing::warn!(part = %self.group.1, "{text}. Nothing was saved.");
        Err(ApiError::new(ErrorCode::InvalidInput, text).into())
    }
}

fn any(value: &Value, test: &impl Fn(&str) -> bool) -> bool {
    match value {
        Value::String(text) => test(text),
        Value::Array(items) => items.iter().any(|item| any(item, test)),
        Value::Object(fields) => fields
            .iter()
            .any(|(name, item)| test(name) || any(item, test)),
        _ => false,
    }
}

fn marked(
    value: &Value,
    path: &str,
    subjects: &mut BTreeSet<PlayerRef>,
    visits: &mut usize,
) -> Result<()> {
    let bad = || invalid("Check the marked player fields in this record");
    *visits = visits.checked_sub(1).ok_or_else(bad)?;
    if path.is_empty() || path == "/*" {
        if let Some(items) = value.as_array() {
            for item in items {
                subjects.insert(player(item)?);
            }
        } else if path.is_empty() {
            subjects.insert(player(value)?);
        } else {
            return Err(bad());
        }
        if subjects.len() > 256 {
            return Err(invalid("Name at most 256 players in one record"));
        }
        return Ok(());
    }

    let tail = path.strip_prefix('/').ok_or_else(bad)?;
    let (segment, rest) = tail.split_at(tail.find('/').unwrap_or(tail.len()));
    if segment == "*" {
        for item in value.as_array().ok_or_else(bad)? {
            marked(item, rest, subjects, visits)?;
        }
    } else {
        let field = segment.replace("~1", "/").replace("~0", "~");
        if let Some(child) = value.as_object().ok_or_else(bad)?.get(&field) {
            marked(child, rest, subjects, visits)?;
        }
    }
    Ok(())
}
