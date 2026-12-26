use super::*;

// A late transition changes the peak inside its minute and the combined
// summaries of that hour and day. Later buckets need no rewrite: they store
// differences relative to their own starting population.
type Slice = (Scope, i64);
pub(super) const CHANGES: Table<Slice, BTreeMap<u32, i64>> = Table::new("insights.changes", 1);
pub(super) const MINUTES: Table<Slice, BTreeMap<u8, Flow>> = Table::new("insights.minutes", 1);

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(super) struct Flow {
    pub(super) delta: i64,
    pub(super) peak: i64,
}

impl Flow {
    // At offset zero the first transition takes effect immediately. In all
    // other cases the population carried in also belongs to this bucket.
    fn combine(mut parts: impl Iterator<Item = (u32, Self)>) -> Self {
        let Some((offset, mut first)) = parts.next() else {
            return Self::default();
        };
        if offset != 0 {
            first.peak = first.peak.max(0);
        }
        parts.fold(first, |mut combined, (_, next)| {
            combined.peak = combined.peak.max(combined.delta + next.peak);
            combined.delta += next.delta;
            combined
        })
    }

    pub(super) fn summary(parts: &BTreeMap<u8, Self>) -> Self {
        Self::combine(parts.iter().map(|(&at, &part)| (u32::from(at), part)))
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Population {
    pub(super) online: i64,
    pub(super) last: i64,
}

pub(super) fn project(
    tx: &mut impl WriteTransaction,
    scope: Scope,
    at: Timestamp,
    fact: Fact,
    hour: &mut Bucket,
    day: &mut Bucket,
) -> Result<()> {
    let second = at.into_jiff().as_second();
    let midnight = second.div_euclid(DAY) * DAY;
    let previous = tx.get(LIVE, &scope)?.map(|r| r.value);
    let expired_at = previous.as_ref().filter(|v| v.online == 0).map(|p| p.last);
    let mut population = previous.unwrap_or_default();
    let delta = match fact {
        Fact::Enter { player, .. } => {
            day.unique.add(tx, scope, midnight, player)?;
            1
        }
        Fact::Leave {
            player, started_at, ..
        } => {
            if started_at.into_jiff().as_second() < midnight {
                day.unique.departed += 1;
                if second != midnight || at.into_jiff().subsec_nanosecond() != 0 {
                    day.unique.add(tx, scope, midnight, player)?;
                }
            }
            -1
        }
        _ => 0,
    };
    population.online += delta;
    population.last = population.last.max(second);
    schedule(
        tx,
        Entry::Population(scope),
        expired_at,
        (population.online == 0).then_some(population.last),
    )?;
    tx.put(LIVE, &scope, &population, None)?;
    if delta == 0 {
        return Ok(());
    }

    // Keep only a second of fine-grained transitions per row. Combining the
    // remaining summaries touches at most 60 seconds, 60 minutes and 24 hours.
    let slice = (scope, second);
    let mut changes = if let Some(row) = tx.get(CHANGES, &slice)? {
        row.value
    } else {
        schedule(tx, Entry::Changes(slice), None, Some(second))?;
        BTreeMap::new()
    };
    let offset = at.into_jiff().subsec_nanosecond() as u32;
    let change = changes.entry(offset).or_default();
    *change += delta;
    // A transfer closes and reopens at the same instant.
    if *change == 0 {
        changes.remove(&offset);
    }
    tx.put(CHANGES, &slice, &changes, None)?;
    let flow = Flow::combine(
        changes
            .iter()
            .map(|(&at, &delta)| (at, Flow { delta, peak: delta })),
    );
    let minute = (scope, second.div_euclid(60) * 60);
    let mut seconds = if let Some(row) = tx.get(MINUTES, &minute)? {
        row.value
    } else {
        schedule(tx, Entry::Minutes(minute), None, Some(second))?;
        BTreeMap::new()
    };
    seconds.insert(second.rem_euclid(60) as u8, flow);
    tx.put(MINUTES, &minute, &seconds, None)?;
    hour.parts.insert(
        (second.rem_euclid(HOUR) / 60) as u8,
        Flow::summary(&seconds),
    );
    day.parts.insert(
        (second.rem_euclid(DAY) / HOUR) as u8,
        Flow::summary(&hour.parts),
    );
    Ok(())
}

// HyperLogLog with 2^14 registers in small pages. Only one page changes per
// arrival. A register is a leading-zero count, never an identity or digest.
const REGISTERS: f64 = 16_384.0;
type Page = (Scope, i64, u16);
pub(super) const SKETCH: Table<Page, [u8; 32]> = Table::new("insights.distinct", 1);

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Distinct {
    occupied: u32,
    sum: f64,
    departed: i64,
}

impl Distinct {
    fn add(
        &mut self,
        tx: &mut impl WriteTransaction,
        scope: Scope,
        day: i64,
        player: PlayerId,
    ) -> Result<()> {
        let hash = blake3::hash(&serde_json::to_vec(&(scope, day, player))?);
        let b = hash.as_bytes();
        let slot = u16::from_be_bytes([b[0], b[1]]) & 0x3fff;
        let rank = u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]])
            .leading_zeros() as u8
            + 1;
        let page = (scope, day, slot / 32);
        let mut registers = if let Some(row) = tx.get(SKETCH, &page)? {
            row.value
        } else {
            schedule(tx, Entry::Sketch(page), None, Some(day))?;
            [0; 32]
        };
        let old = &mut registers[usize::from(slot % 32)];
        if rank > *old {
            if *old == 0 {
                self.occupied += 1;
            } else {
                self.sum -= 2_f64.powi(-i32::from(*old));
            }
            self.sum += 2_f64.powi(-i32::from(rank));
            *old = rank;
            tx.put(SKETCH, &page, &registers, None)?;
        }
        Ok(())
    }

    pub(super) fn estimate(&self, midnight: i64) -> u64 {
        // A player has at most one live generation. Those online for the
        // whole day cannot be in the sketch of arrivals and departures.
        // A transfer or reconnect moves the player into that sketch once.
        let continuous = (midnight - self.departed).max(0) as u64;
        let empty = REGISTERS - f64::from(self.occupied);
        let alpha = 0.7213 / (1.0 + 1.079 / REGISTERS);
        let raw = alpha * REGISTERS * REGISTERS / (self.sum + empty);
        let observed = if raw <= 2.5 * REGISTERS && empty > 0.0 {
            (REGISTERS * (REGISTERS / empty).ln()).round() as u64
        } else {
            raw.round() as u64
        };
        continuous + observed
    }
}
