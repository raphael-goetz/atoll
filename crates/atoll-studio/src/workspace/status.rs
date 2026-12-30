use super::*;
use atoll_types::Timestamp;
use atoll_ui::page::relative_time;

fn notice(failure: Option<u64>, throttled: bool, age: Option<u64>) -> Option<String> {
    if failure.is_none_or(|seconds| seconds < 3) && age.is_none_or(|s| s <= 30) {
        return None;
    }
    if throttled {
        return Some("Too many requests. Studio will try again shortly.".into());
    }
    let when = age
        .map(|s| {
            format!(
                " This is what it looked like {}.",
                relative_time(s.min(i64::MAX as u64) as i64)
            )
        })
        .unwrap_or_default();
    Some(format!("No connection.{when} Trying again."))
}

/// A successful catalog refresh is the heartbeat on pages with no event
/// stream. The subscription cursor is never interpreted as an event time.
#[component]
pub(super) fn ConnectionLine(
    failed: Option<Timestamp>,
    throttled: bool,
    heartbeat: Signal<live::Heartbeat>,
) -> Element {
    let started = use_hook(Timestamp::now);
    let mut now = use_signal(Timestamp::now);
    use_future(move || async move {
        loop {
            live::wait(5_000).await;
            now.set(Timestamp::now());
        }
    });
    let age = now()
        .duration_since(heartbeat.read().at.unwrap_or(started))
        .map(|d| d.as_secs());
    let failure = failed
        .and_then(|at| now().duration_since(at))
        .map(|d| d.as_secs());
    let message = notice(failure, throttled, age);
    rsx! {
        if let Some(message) = message {
            div { class: "ui-studio-notice", role: "status", "{message}" }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failed_or_stale_connection_needs_a_line() {
        assert_eq!(notice(None, false, Some(30)), None);
        assert!(notice(None, false, Some(31)).is_some());
        assert_eq!(notice(Some(2), false, Some(15)), None);
        assert_eq!(notice(Some(2), true, Some(15)), None);
        assert_eq!(
            notice(Some(3), false, Some(120)).as_deref(),
            Some("No connection. This is what it looked like 2 minutes ago. Trying again.")
        );
        assert_eq!(
            notice(Some(3), false, None).as_deref(),
            Some("No connection. Trying again.")
        );
        assert_eq!(
            notice(Some(3), true, Some(40)).as_deref(),
            Some("Too many requests. Studio will try again shortly.")
        );
    }
}
