//! Human-readable game clocks. Keep the template's original integer unit at
//! the boundary. All fractions are exact multiples of one twentieth.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Unit {
    Ticks,
    Seconds,
    Minutes,
}

impl Unit {
    pub(super) fn at(path: &str) -> Option<Self> {
        let name = path.strip_prefix("/values/numbers/")?;
        match name {
            "time_limit" | "countdown" | "interval" | "progress" => Some(Self::Ticks),
            _ if name.ends_with("_ticks") => Some(Self::Ticks),
            _ if name.ends_with("_seconds") || name.ends_with("_cooldown") => Some(Self::Seconds),
            _ if name.ends_with("_minutes") => Some(Self::Minutes),
            _ => None,
        }
    }

    fn scale(self) -> u64 {
        match self {
            Self::Ticks => 1,
            Self::Seconds => 20,
            Self::Minutes => 1200,
        }
    }

    pub(super) fn display(self, value: i64) -> String {
        let ticks = i128::from(value) * i128::from(self.scale());
        let minutes = ticks / 1200;
        let seconds = ticks % 1200 / 20;
        let fraction = (ticks % 20) * 5;
        let seconds = if fraction == 0 {
            seconds.to_string()
        } else {
            let time = format!("{seconds}.{fraction:02}");
            time.trim_end_matches('0').to_owned()
        };
        match (minutes, seconds.as_str()) {
            (0, _) => format!("{seconds} s"),
            (_, "0") => format!("{minutes} min"),
            _ => format!("{minutes} min {seconds} s"),
        }
    }

    pub(super) fn parse(self, text: &str) -> Result<u64, &'static str> {
        let ticks = ticks(text).ok_or("Enter a time like 2 min 30 s or 2:30.")?;
        if !ticks.is_multiple_of(self.scale()) {
            return Err(if self == Self::Minutes {
                "Use whole minutes for this rule."
            } else {
                "Use whole seconds for this rule."
            });
        }
        Ok(ticks / self.scale())
    }
}

pub(super) fn label(name: &str, original: &str) -> String {
    match name {
        "interval" => "Time between points for one player".into(),
        "progress" => "Time between clock updates".into(),
        "wish_seconds" => "Choose a side (0 skips the question)".into(),
        _ => original
            .split_once(" (")
            .map_or(original, |(text, _)| text)
            .into(),
    }
}

fn ticks(text: &str) -> Option<u64> {
    let text = text.trim();
    let (minutes, seconds) = if let Some((m, s)) = text.split_once("min") {
        (
            m.trim().parse::<u64>().ok()?,
            if s.trim().is_empty() { "0" } else { s },
        )
    } else if let Some((m, s)) = text.split_once(':') {
        (m.trim().parse().ok()?, s)
    } else {
        (0, text)
    };
    let seconds = seconds.trim().strip_suffix('s').unwrap_or(seconds).trim();
    let (whole, part) = seconds.split_once('.').unwrap_or((seconds, ""));
    let whole = whole.parse::<u64>().ok()?;
    if (text.contains(':') || text.contains("min")) && whole >= 60 {
        return None;
    }
    let hundredths = match part.trim_end_matches('0') {
        "" => 0,
        s if s.len() == 1 => s.parse::<u64>().ok()? * 10,
        s if s.len() == 2 => s.parse().ok()?,
        _ => return None,
    };
    if !hundredths.is_multiple_of(5) {
        return None;
    }
    minutes
        .checked_mul(1200)?
        .checked_add(whole.checked_mul(20)?)?
        .checked_add(hundredths / 5)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_four_templates_keep_their_declared_units_and_fractions() {
        for (name, stored, shown) in [
            ("time_limit", 12000, "10 min"),
            ("countdown", 60, "3 s"),
            ("interval", 10, "0.5 s"),
            ("progress", 0, "0 s"),
            ("hunt_minutes", 6, "6 min"),
            ("hide_seconds", 75, "1 min 15 s"),
            ("runner_cooldown", 10, "10 s"),
            ("heartbeat_fast_ticks", 9, "0.45 s"),
        ] {
            let unit = Unit::at(&format!("/values/numbers/{name}")).unwrap();
            assert_eq!(unit.display(stored), shown);
            assert_eq!(unit.parse(shown), Ok(stored as u64));
        }
        for tick in 0..=1201 {
            assert_eq!(
                Unit::Ticks.parse(&Unit::Ticks.display(tick)),
                Ok(tick as u64)
            );
        }
        assert_eq!(Unit::Ticks.parse("2:03.05"), Ok(2461));
        assert_eq!(Unit::Seconds.parse("60"), Ok(60));
        assert_eq!(Unit::Minutes.parse("3 min"), Ok(3));
        assert!(Unit::Minutes.parse("3:01").is_err());
        assert!(Unit::Seconds.parse("0.5 s").is_err());
        for bad in [
            "",
            "-2",
            "0:60",
            "0.01 s",
            "one minute",
            "18446744073709551615 min",
        ] {
            assert!(Unit::Ticks.parse(bad).is_err());
        }
    }
}
