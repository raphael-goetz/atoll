//! Gregorian calendar days in the four-digit ISO date field domain.
//! The caller supplies "today" in the relevant time zone, including for SSR.

use std::fmt;

pub(super) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub(super) const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// First weekday of each calendar row and target of Home.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeekStart {
    /// Start weeks on Monday.
    #[default]
    Monday,
    /// Start weeks on Tuesday.
    Tuesday,
    /// Start weeks on Wednesday.
    Wednesday,
    /// Start weeks on Thursday.
    Thursday,
    /// Start weeks on Friday.
    Friday,
    /// Start weeks on Saturday.
    Saturday,
    /// Start weeks on Sunday.
    Sunday,
}

/// A Gregorian day without a time or offset. Years run from 0001 to 9999.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CivilDate {
    pub(super) year: u16,
    pub(super) month: u8,
    pub(super) day: u8,
}

impl fmt::Display for CivilDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn days(year: u16, month: u8) -> u8 {
    match month {
        2 if year.is_multiple_of(400) || year.is_multiple_of(4) && !year.is_multiple_of(100) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl CivilDate {
    /// Check that all three components describe a real day.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        ((1..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=days(year, month)).contains(&day))
        .then_some(Self { year, month, day })
    }

    /// Parse exactly YYYY-MM-DD. Reject invalid dates and signed numbers.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != 10
            || !text.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 4 | 7) {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
        {
            return None;
        }
        Self::new(
            text[..4].parse().ok()?,
            text[5..7].parse().ok()?,
            text[8..].parse().ok()?,
        )
    }

    pub(super) fn first(self) -> Self {
        Self { day: 1, ..self }
    }

    pub(super) fn length(self) -> u8 {
        days(self.year, self.month)
    }

    pub(super) fn month_name(self) -> &'static str {
        MONTHS[usize::from(self.month - 1)]
    }

    pub(super) fn column(self, start: WeekStart) -> u8 {
        // 0001-01-01 was a Monday. Count elapsed days including leap days.
        let y = u32::from(self.year - 1);
        let before = (1..self.month)
            .map(|m| u32::from(days(self.year, m)))
            .sum::<u32>();
        let day = y * 365 + y / 4 - y / 100 + y / 400 + before + u32::from(self.day - 1);
        ((day + 7 - start as u32) % 7) as u8
    }

    pub(super) fn shift_month(self, offset: i32) -> Self {
        let index = i32::from(self.year - 1) * 12 + i32::from(self.month - 1);
        let target = (index + offset).clamp(0, 9999 * 12 - 1);
        let year = (target / 12 + 1) as u16;
        let month = (target % 12 + 1) as u8;
        Self {
            year,
            month,
            day: self.day.min(days(year, month)),
        }
    }

    // One keyboard move crosses at most one month boundary.
    pub(super) fn shift_weekday(self, offset: i8) -> Self {
        let day = self.day as i8 + offset;
        if day < 1 {
            let prev = self.shift_month(-1);
            let day = if prev == self {
                1
            } else {
                (prev.length() as i8 + day) as u8
            };
            Self { day, ..prev }
        } else if day as u8 > self.length() {
            let next = self.shift_month(1);
            let day = if next == self {
                self.length()
            } else {
                day as u8 - self.length()
            };
            Self { day, ..next }
        } else {
            Self {
                day: day as u8,
                ..self
            }
        }
    }
}

/// Inclusive ordered endpoints of a calendar selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateRange {
    pub(super) start: CivilDate,
    pub(super) end: CivilDate,
}

impl DateRange {
    /// Order either direction of selection, including a one-day range.
    pub fn new(a: CivilDate, b: CivilDate) -> Self {
        Self {
            start: a.min(b),
            end: a.max(b),
        }
    }

    /// First included day.
    pub fn start(self) -> CivilDate {
        self.start
    }

    /// Last included day.
    pub fn end(self) -> CivilDate {
        self.end
    }

    pub(super) fn contains(self, date: CivilDate) -> bool {
        (self.start..=self.end).contains(&date)
    }
}

/// Selection limits shared by text entry and grid navigation. Bounds are
/// inclusive. A disabled day cannot be selected or crossed by a range.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DateRules {
    /// Earliest selectable date.
    pub min: Option<CivilDate>,
    /// Latest selectable date.
    pub max: Option<CivilDate>,
    /// Exceptions within the allowed interval.
    pub disabled_dates: Vec<CivilDate>,
    /// First column, Monday by default.
    pub week_start: WeekStart,
}

impl DateRules {
    /// Validate a nonempty date draft for submission.
    pub fn validate(&self, text: &str) -> Result<CivilDate, &'static str> {
        let date = CivilDate::parse(text).ok_or("Enter a real date in YYYY-MM-DD format.")?;
        if self.min.is_some_and(|min| date < min) || self.max.is_some_and(|max| date > max) {
            return Err("Choose a date within the allowed period.");
        }
        if self.disabled_dates.contains(&date) {
            return Err("This date is unavailable. Choose another day.");
        }
        Ok(date)
    }

    /// Check both endpoints and every included date against these rules.
    pub fn allows(&self, range: DateRange) -> bool {
        self.min.is_none_or(|min| range.start >= min)
            && self.max.is_none_or(|max| range.end <= max)
            && !self.disabled_dates.iter().any(|d| range.contains(*d))
    }

    pub(super) fn clamp(&self, mut date: CivilDate) -> CivilDate {
        if let Some(min) = self.min {
            date = date.max(min);
        }
        if let Some(max) = self.max {
            date = date.min(max);
        }
        date
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn month_lengths_and_iso_boundaries() {
        assert_eq!(
            (1..=12).map(|m| days(2025, m)).collect::<Vec<_>>(),
            [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
        );
        for invalid in [
            "0000-01-01",
            "2024-13-01",
            "2024-04-31",
            "2024-00-10",
            "2024-01-00",
            "2024-1-01",
            "1900-02-29",
            "2023-02-29",
            "2025-+2-03",
            "🗺️---",
        ] {
            assert_eq!(CivilDate::parse(invalid), None);
        }
        for valid in ["0001-01-01", "2000-02-29", "2024-02-29", "9999-12-31"] {
            assert_eq!(CivilDate::parse(valid).unwrap().to_string(), valid);
        }
    }

    #[test]
    fn week_columns_and_calendar_boundaries() {
        let first = CivilDate::parse("2024-01-01").unwrap();
        assert_eq!(first.column(WeekStart::Monday), 0);
        assert_eq!(first.column(WeekStart::Sunday), 1);
        assert_eq!(first.shift_weekday(-1).column(WeekStart::Sunday), 0);
        assert_eq!(first.shift_weekday(-7).to_string(), "2023-12-25");
        assert_eq!(
            first.shift_weekday(-1).shift_weekday(7).to_string(),
            "2024-01-07"
        );
        let leap = CivilDate::parse("2024-01-31").unwrap().shift_month(1);
        assert_eq!(leap.to_string(), "2024-02-29");
        assert_eq!(leap.shift_month(12).to_string(), "2025-02-28");
        assert_eq!(leap.shift_weekday(1).to_string(), "2024-03-01");
        assert_eq!(
            CivilDate::parse("0001-01-01")
                .unwrap()
                .shift_weekday(-1)
                .to_string(),
            "0001-01-01"
        );
        assert_eq!(
            CivilDate::parse("9999-12-31")
                .unwrap()
                .shift_weekday(1)
                .to_string(),
            "9999-12-31"
        );
    }

    #[test]
    fn reversed_ranges_order_bounds_and_reject_blocked_interiors() {
        let a = CivilDate::parse("2024-02-28").unwrap();
        let b = CivilDate::parse("2024-03-01").unwrap();
        let rules = DateRules {
            min: Some(a),
            max: Some(b),
            disabled_dates: vec![a.shift_weekday(1)],
            ..DateRules::default()
        };
        assert_eq!(rules.clamp(a.shift_month(-1)), a);
        assert_eq!(rules.clamp(b.shift_month(1)), b);
        assert_eq!(rules.validate("2024-02-28"), Ok(a));
        assert!(rules.validate("2024-02-29").is_err());
        assert!(rules.validate("2024-03-02").is_err());
        assert!(rules.allows(DateRange::new(b, b)));
        assert_eq!(DateRange::new(b, a), DateRange::new(a, b));
        assert!(!rules.allows(DateRange::new(b, a)));
    }
}
