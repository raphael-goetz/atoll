//! What a muted player reads, once when the mute starts and again for every
//! attempt to write.
use std::{borrow::Cow, collections::BTreeSet, time::Duration};

use atoll_moderation::edge::Mute;
use atoll_types::{Timestamp, moderation::EVERY_CHANNEL};

/// More channels than this are summed up as the chat.
const NAMED: usize = 3;

fn place(channel: &str, german: bool) -> Cow<'static, str> {
    Cow::Borrowed(match (channel, german) {
        ("public", false) => "public chat",
        ("public", true) => "im öffentlichen Chat",
        ("direct", false) => "private chat",
        ("direct", true) => "im privaten Chat",
        ("party", false) => "party chat",
        ("party", true) => "im Party-Chat",
        ("clan", false) => "clan chat",
        ("clan", true) => "im Clan-Chat",
        ("global", false) => "global chat",
        ("global", true) => "im globalen Chat",
        ("staff", false) => "staff chat",
        ("staff", true) => "im Team-Chat",
        (other, false) => return format!("the channel “{other}”").into(),
        (other, true) => return format!("im Kanal „{other}“").into(),
    })
}

fn places(channels: &BTreeSet<String>, german: bool) -> String {
    let all = if german { "im Chat" } else { "chat" };
    if channels.len() > NAMED || channels.contains(EVERY_CHANNEL) {
        return all.into();
    }
    let and = if german { " und " } else { " and " };
    let named: Vec<_> = channels.iter().map(|name| place(name, german)).collect();
    match named.as_slice() {
        [] => all.into(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{}{and}{last}", rest.join(", ")),
    }
}

/// The two largest units, for example "1 hour 5 minutes". A started minute
/// counts, so that a fresh mute shows the length somebody chose for it.
fn length(left: Duration, german: bool) -> String {
    let minutes = left.as_nanos().div_ceil(60_000_000_000).max(1);
    let (days, hours) = (minutes / 1440, minutes / 60 % 24);
    let units = if german {
        [
            ["Tag", "Tage"],
            ["Stunde", "Stunden"],
            ["Minute", "Minuten"],
        ]
    } else {
        [["day", "days"], ["hour", "hours"], ["minute", "minutes"]]
    };
    let parts: Vec<_> = [days, hours, minutes % 60]
        .into_iter()
        .zip(units)
        .skip_while(|(count, _)| *count == 0)
        .take(2)
        .filter(|(count, _)| *count > 0)
        .map(|(count, [one, many])| format!("{count} {}", if count == 1 { one } else { many }))
        .collect();
    parts.join(" ")
}

fn line(
    channels: &BTreeSet<String>,
    until: Option<Timestamp>,
    reason: &str,
    now: Timestamp,
    german: bool,
) -> String {
    let place = places(channels, german);
    let left = until
        .and_then(|end| end.duration_since(now))
        .map(|left| length(left, german));
    let text = match (left, german) {
        (Some(left), false) => format!("You can’t write in {place} for {left}"),
        (None, false) => format!("You can’t write in {place}"),
        (Some(left), true) => format!("Du kannst noch {left} lang nicht {place} schreiben"),
        (None, true) => format!("Du kannst nicht {place} schreiben"),
    };
    if reason.trim().is_empty() {
        format!("{text}.")
    } else {
        format!("{text}: {reason}")
    }
}

/// The message for a mute that has just started.
pub(super) fn started(mute: &Mute, now: Timestamp, german: bool) -> String {
    line(&mute.channels, mute.until, &mute.message, now, german)
}

/// The answer to an attempt to write in one channel. The mute that lasts
/// longest explains it. None if no mute of this player covers the channel.
pub(super) fn refused(
    mutes: &[Mute],
    channel: &str,
    now: Timestamp,
    german: bool,
) -> Option<String> {
    let mute = mutes
        .iter()
        .filter(|mute| mute.channels.contains(channel) || mute.channels.contains(EVERY_CHANNEL))
        .max_by_key(|mute| (mute.until.is_none(), mute.until))?;
    let tried = BTreeSet::from([channel.to_owned()]);
    Some(line(&tried, mute.until, &mute.message, now, german))
}

#[cfg(test)]
mod tests {
    use super::*;
    use atoll_types::moderation::SanctionId;

    fn mute(channels: &[&str], seconds: Option<u64>, message: &str, now: Timestamp) -> Mute {
        Mute {
            id: SanctionId::generate(),
            channels: channels.iter().map(|name| name.to_string()).collect(),
            message: message.into(),
            until: seconds.and_then(|s| now.checked_add(Duration::from_secs(s))),
        }
    }

    #[test]
    fn a_mute_names_the_place_the_time_and_the_reason_in_both_languages() {
        let now = Timestamp::now();
        let stop = mute(&["public"], Some(600), "Please stop spamming", now);
        assert_eq!(
            started(&stop, now, false),
            "You can’t write in public chat for 10 minutes: Please stop spamming"
        );
        assert_eq!(
            started(&stop, now, true),
            "Du kannst noch 10 Minuten lang nicht im öffentlichen Chat schreiben: Please stop spamming"
        );
        // A moment on the way does not cost a minute.
        let later = now.checked_add(Duration::from_millis(40)).unwrap();
        assert!(started(&stop, later, false).contains("for 10 minutes:"));
        let forever = mute(&["public", "party", "direct"], None, " ", now);
        assert_eq!(
            started(&forever, now, false),
            "You can’t write in private chat, party chat and public chat."
        );
        assert_eq!(
            started(&forever, now, true),
            "Du kannst nicht im privaten Chat, im Party-Chat und im öffentlichen Chat schreiben."
        );
        let most = mute(&["public", "party", "direct", "clan"], None, "Rest", now);
        assert_eq!(started(&most, now, false), "You can’t write in chat: Rest");
    }

    #[test]
    fn the_time_left_has_at_most_two_units() {
        for (seconds, english, german) in [
            (1, "1 minute", "1 Minute"),
            (61, "2 minutes", "2 Minuten"),
            (3_600, "1 hour", "1 Stunde"),
            (3_900, "1 hour 5 minutes", "1 Stunde 5 Minuten"),
            (86_400, "1 day", "1 Tag"),
            (7 * 86_400 + 7_260, "7 days 2 hours", "7 Tage 2 Stunden"),
            (86_400 + 300, "1 day", "1 Tag"),
        ] {
            let left = Duration::from_secs(seconds);
            assert_eq!(length(left, false), english);
            assert_eq!(length(left, true), german);
        }
    }

    #[test]
    fn an_attempt_is_answered_for_its_own_channel_by_the_longest_mute() {
        let now = Timestamp::now();
        let mutes = [
            mute(&["public"], Some(60), "Short", now),
            mute(&["public", "party"], Some(7_200), "Long", now),
        ];
        assert_eq!(
            refused(&mutes, "public", now, false).unwrap(),
            "You can’t write in public chat for 2 hours: Long"
        );
        assert_eq!(refused(&mutes, "direct", now, false), None);
        let endless = [mutes[1].clone(), mute(&["public"], None, "Endless", now)];
        assert_eq!(
            refused(&endless, "public", now, false).unwrap(),
            "You can’t write in public chat: Endless"
        );
    }

    #[test]
    fn a_mute_for_every_chat_covers_each_one_and_never_shows_its_technical_name() {
        let now = Timestamp::now();
        let every = mute(&[EVERY_CHANNEL], None, "Rest", now);
        assert_eq!(started(&every, now, false), "You can’t write in chat: Rest");
        assert_eq!(
            started(&every, now, true),
            "Du kannst nicht im Chat schreiben: Rest"
        );
        // Also a channel that an owner has made.
        for (channel, place) in [("global", "global chat"), ("trade", "the channel “trade”")] {
            assert_eq!(
                refused(std::slice::from_ref(&every), channel, now, false).unwrap(),
                format!("You can’t write in {place}: Rest")
            );
        }
    }
}
