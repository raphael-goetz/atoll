//! The moment when a new day begins in the network. A type whose entries start
//! over can have a message for everybody who is online then.

use std::{sync::Arc, time::Duration};

use atoll_control::calendar::{Calendar, Period};
use atoll_kraken::Kraken;
use atoll_part::{Pace, Rhythm};
use atoll_proxy::Words;
use atoll_store::{Result, Storage};
use tokio::{task::spawn_blocking, time::sleep};

use super::{Host, effects};

/// Somebody can choose another time zone, and a machine can sleep over
/// midnight, so look at least this often.
const LOOK: Duration = Duration::from_secs(60);

/// The names of a day and of its week, which sort by time.
#[derive(Clone, Debug, Default)]
struct Today {
    day: String,
    week: String,
}

impl Today {
    /// What starts over since that look at the calendar. Another time zone can
    /// bring yesterday back, which is no new day.
    fn since(&self, before: &Self) -> Vec<Pace> {
        let begun = [
            (Pace::Day, self.day > before.day),
            (Pace::Week, self.week > before.week),
        ];
        let begun = begun.into_iter().filter(|(_, begun)| *begun);
        begun.map(|(pace, _)| pace).collect()
    }
}

impl Host {
    /// Today in this network, and how long it lasts from now on.
    fn today(&self) -> Result<(Today, Duration)> {
        let calendar = self.store.read(|tx| Calendar::read(tx, self.network))?;
        let day = calendar.period(Pace::Day)?;
        let week = calendar.period(Pace::Week)?;
        let left = day
            .as_ref()
            .and_then(|day| day.ends.duration_since(calendar.now()));
        let name = |period: Option<Period>| period.map(|own| own.name).unwrap_or_default();
        let today = Today {
            day: name(day),
            week: name(week),
        };
        Ok((today, left.unwrap_or(LOOK)))
    }

    /// Follow the calendar for as long as the network runs.
    pub(in crate::up) async fn follow_days(self: Arc<Self>) {
        let mut known = None::<Today>;
        loop {
            let left = match self.today() {
                Ok((today, left)) => {
                    let before = known.replace(today.clone());
                    let begun = before.map(|before| today.since(&before));
                    if let Some(begun) = begun.filter(|begun| !begun.is_empty()) {
                        let host = self.clone();
                        let told = spawn_blocking(move || host.announce(&begun)).await;
                        if let Ok(Err(error)) = told {
                            tracing::warn!(%error, "Nobody has heard of the new day");
                        }
                    }
                    left
                }
                Err(error) => {
                    tracing::warn!(%error, "The calendar of the network was not read");
                    LOOK
                }
            };
            sleep(left.clamp(Duration::from_millis(100), LOOK)).await;
        }
    }

    fn announce(&self, begun: &[Pace]) -> Result<()> {
        let news = self.news(begun)?;
        if news.is_empty() {
            return Ok(());
        }
        for claim in self.switches.occupied() {
            for words in &news {
                self.switches.tell(claim.member.player.0, words.clone());
            }
        }
        Ok(())
    }

    /// The messages of all parts for a new day or week. A part whose published
    /// entries stay as they are has nothing to say.
    pub(super) fn news(&self, begun: &[Pace]) -> Result<Vec<Words>> {
        let active = self.active()?;
        let mut news = Vec::new();
        for owner in active.parts() {
            for (family, definition) in &owner.documents.definitions {
                if let Some(rhythm) = &definition.rhythm
                    && let Some(message) = &rhythm.message
                    && self.starts_over(family, rhythm, begun)?
                {
                    news.push(effects::message(owner, message)?);
                }
            }
        }
        Ok(news)
    }

    fn starts_over(&self, family: &str, rhythm: &Rhythm, begun: &[Pace]) -> Result<bool> {
        let cms = Kraken::new(self.store.clone(), self.network);
        let Some(manifest) = cms.active_release(crate::up::seed::ENVIRONMENT)? else {
            return Ok(false);
        };
        let rows = manifest.content.values();
        for row in rows.filter(|row| row.schema == family && !row.tombstone) {
            let own = row.reference();
            let entry = cms.get(own.id, Some(own.revision))?;
            let pace = entry.and_then(|entry| rhythm.pace(&entry.payload));
            if pace.is_some_and(|pace| begun.contains(&pace)) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_day_begins_once_and_never_backwards() {
        let on = |day: &str, week: &str| Today {
            day: day.into(),
            week: week.into(),
        };
        let sunday = on("2027-01-03", "2026-W53");
        let monday = on("2027-01-04", "2027-W01");
        assert!(sunday.since(&sunday).is_empty() && sunday.since(&monday).is_empty());
        assert_eq!(monday.since(&sunday), [Pace::Day, Pace::Week]);
        let tuesday = on("2027-01-05", "2027-W01");
        assert_eq!(tuesday.since(&monday), [Pace::Day]);
    }
}
