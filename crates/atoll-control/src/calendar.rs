//! The calendar of a network. It says in which time zone a day begins, so
//! everything that starts over every day or every week does so for all
//! players at the same moment, on whichever machine the network runs.

use std::time::Duration;

use atoll_part::Pace;
use atoll_store::{ReadTransaction, Result, Table, WriteTransaction, WriteTx};
use atoll_types::{ApiError, ErrorCode, NetworkId, Timestamp};
use jiff::{civil::Weekday, tz::TimeZone};
use serde::{Deserialize, Serialize};

const CALENDARS: Table<NetworkId, Saved> = Table::new("network.calendar", 1);

#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
struct Saved {
    zone: Option<String>,
    // Seconds before the clock of the machine. Only a local network for
    // trying things out has any.
    #[serde(default)]
    ahead: u64,
}

/// One day or one week of a network, as the host saw it when a player took
/// an entry up.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Period {
    /// Such as `2026-12-31` or `2026-W53`. Two periods with one name are the
    /// same for every payment, also after a change of the time zone.
    pub name: String,
    /// The first moment after it.
    pub ends: Timestamp,
}

/// The days and weeks of one network at this moment.
#[derive(Clone, Debug)]
pub struct Calendar {
    zone: TimeZone,
    now: Timestamp,
}

fn load(tx: &impl ReadTransaction, network: NetworkId) -> Result<Saved> {
    let row = tx.get(CALENDARS, &network)?;
    Ok(row.map(|row| row.value).unwrap_or_default())
}

fn store(tx: &mut WriteTx, network: NetworkId, saved: &Saved) -> Result<()> {
    tx.put(CALENDARS, &network, saved, None)?;
    Ok(())
}

impl Calendar {
    /// Read the time zone and the clock. A network that never chose a time
    /// zone counts its days in UTC.
    pub fn read(tx: &impl ReadTransaction, network: NetworkId) -> Result<Self> {
        let saved = load(tx, network)?;
        let zone = saved.zone.and_then(|name| TimeZone::get(&name).ok());
        let now = Timestamp::now();
        Ok(Self {
            zone: zone.unwrap_or(TimeZone::UTC),
            now: now
                .checked_add(Duration::from_secs(saved.ahead))
                .unwrap_or(now),
        })
    }

    /// Name of the time zone, such as `Europe/Berlin`.
    pub fn zone(&self) -> &str {
        self.zone.iana_name().unwrap_or("UTC")
    }

    /// The moment that decides whether a day or a week is over.
    pub fn now(&self) -> Timestamp {
        self.now
    }

    /// The day or the week that it is now. Something that happens once has
    /// none.
    pub fn period(&self, pace: Pace) -> Result<Option<Period>> {
        let today = self
            .now
            .into_jiff()
            .to_zoned_datetime(self.zone.clone())
            .date();
        let (name, next) = match pace {
            Pace::Once => return Ok(None),
            Pace::Day => (today.to_string(), today.tomorrow()),
            Pace::Week => {
                let week = today.iso_week_date();
                let name = format!("{:04}-W{:02}", week.year(), week.week());
                (name, today.nth_weekday(1, Weekday::Monday))
            }
        };
        // Where clocks change at midnight, a day begins with the first moment
        // that carries its date.
        let ends = next
            .and_then(|day| day.to_zoned_datetime(self.zone.clone()))
            .ok()
            .and_then(|start| start.timestamp().try_into().ok());
        let ends = ends.ok_or_else(|| {
            ApiError::new(
                ErrorCode::Unavailable,
                "The clock of this machine is too far from the present",
            )
        })?;
        Ok(Some(Period { name, ends }))
    }
}

/// Choose the time zone in which a new day begins. What a player has already
/// taken up keeps its own end.
pub fn set_time_zone(
    tx: &mut WriteTx,
    network: NetworkId,
    name: &str,
) -> std::result::Result<(), ApiError> {
    if !time_zones().any(|zone| zone == name) {
        return Err(ApiError::new(
            ErrorCode::InvalidInput,
            "Choose a time zone by the name of its place, such as Europe/Berlin, or UTC",
        ));
    }
    let mut saved = load(tx, network)?;
    saved.zone = Some(name.to_owned());
    Ok(store(tx, network, &saved)?)
}

/// Names to choose from. Old names of the same places are left out.
pub fn time_zones() -> impl Iterator<Item = String> {
    const OLD: [&str; 8] = [
        "Etc/", "SystemV/", "US/", "Brazil/", "Canada/", "Chile/", "Mexico/", "posix/",
    ];
    let zones = jiff::tz::db().available().map(|name| name.to_string());
    zones.filter(|name| {
        name == "UTC" || name.contains('/') && !OLD.iter().any(|old| name.starts_with(old))
    })
}

/// Start with the time zone of this machine. A network keeps the first one
/// until somebody chooses another, also when it moves to a new machine.
pub fn adopt_time_zone(tx: &mut WriteTx, network: NetworkId) -> Result<()> {
    let mut saved = load(tx, network)?;
    if saved.zone.is_some() {
        return Ok(());
    }
    let zone = TimeZone::try_system().ok();
    let zone = zone.as_ref().and_then(TimeZone::iana_name);
    let known = zone.filter(|name| time_zones().any(|zone| zone == *name));
    saved.zone = Some(known.unwrap_or("UTC").to_owned());
    store(tx, network, &saved)
}

/// Let a local network live some time ahead of its machine, to try out what
/// a new day or week brings. Zero goes back to the real time.
pub fn look_ahead(tx: &mut WriteTx, network: NetworkId, by: Duration) -> Result<()> {
    let mut saved = load(tx, network)?;
    if saved.ahead == by.as_secs() {
        return Ok(());
    }
    saved.ahead = by.as_secs();
    store(tx, network, &saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(zone: &str, now: &str) -> Calendar {
        Calendar {
            zone: TimeZone::get(zone).unwrap(),
            now: now.parse().unwrap(),
        }
    }

    fn day(zone: &str, now: &str) -> (String, String) {
        let day = at(zone, now).period(Pace::Day).unwrap().unwrap();
        (day.name, day.ends.to_string())
    }

    #[test]
    fn a_day_ends_at_midnight_of_the_network_also_when_the_clocks_change() {
        let berlin = |now| day("Europe/Berlin", now);
        let expected = |name: &str, ends: &str| (name.to_owned(), ends.to_owned());
        assert_eq!(
            berlin("2026-12-31T22:59:59Z"),
            expected("2026-12-31", "2026-12-31T23:00:00Z")
        );
        assert_eq!(
            berlin("2026-12-31T23:00:00Z"),
            expected("2027-01-01", "2027-01-01T23:00:00Z")
        );
        // The last Sunday in March has 23 hours, the one in October 25.
        assert_eq!(
            berlin("2027-03-27T23:00:00Z"),
            expected("2027-03-28", "2027-03-28T22:00:00Z")
        );
        assert_eq!(
            berlin("2027-10-30T22:00:00Z"),
            expected("2027-10-31", "2027-10-31T23:00:00Z")
        );
        // In Cairo the clocks skip midnight. That day begins at one o'clock.
        assert_eq!(
            day("Africa/Cairo", "2027-04-29T21:59:59Z"),
            expected("2027-04-29", "2027-04-29T22:00:00Z")
        );
        assert_eq!(
            day("Africa/Cairo", "2027-04-29T22:00:00Z"),
            expected("2027-04-30", "2027-04-30T21:00:00Z")
        );
    }

    #[test]
    fn a_week_begins_on_monday_and_carries_the_year_of_its_thursday() {
        let week = |now| {
            at("Europe/Berlin", now)
                .period(Pace::Week)
                .unwrap()
                .unwrap()
        };
        let last = week("2027-01-03T22:59:59Z");
        assert_eq!(
            (last.name.as_str(), last.ends.to_string()),
            ("2026-W53", "2027-01-03T23:00:00Z".to_owned())
        );
        assert_eq!(week("2026-12-28T00:00:00Z"), last);
        let first = week("2027-01-03T23:00:00Z");
        assert_eq!(first.name, "2027-W01");
        assert!(
            at("UTC", "2027-01-01T00:00:00Z")
                .period(Pace::Once)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn people_choose_a_place_and_the_first_start_takes_the_one_of_the_machine() {
        use atoll_store::{Storage, Store};
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let network = NetworkId::generate();
        let zone = || {
            store
                .read(|tx| Ok(Calendar::read(tx, network)?.zone().to_owned()))
                .unwrap()
        };
        assert_eq!(zone(), "UTC");
        store.write(|tx| adopt_time_zone(tx, network)).unwrap();
        let machine = zone();
        assert!(time_zones().any(|name| name == machine));
        for wrong in ["", "Berlin", "Europe/Nowhere", "Etc/GMT+3", "+02:00"] {
            let result = store.write(|tx| Ok(set_time_zone(tx, network, wrong)?));
            assert!(result.is_err(), "{wrong}");
        }
        store
            .write(|tx| {
                set_time_zone(tx, network, "Asia/Tokyo")?;
                // A later start keeps what somebody has chosen.
                adopt_time_zone(tx, network)
            })
            .unwrap();
        assert_eq!(zone(), "Asia/Tokyo");
        let names: Vec<_> = time_zones().collect();
        assert!((300..600).contains(&names.len()), "{}", names.len());
    }
}
