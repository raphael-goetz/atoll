use super::*;
use atoll_types::Timestamp;
use atoll_ui::{Connection, page::relative_time};

fn notice(connected: bool, throttled: bool, age: Option<u64>) -> Option<String> {
    if throttled {
        return Some("Too many requests. Close unused Studio tabs. Trying again.".into());
    }
    if connected && age.is_none_or(|s| s <= 30) {
        return None;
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
pub(super) fn ConnectionLine(connection: Connection, throttled: bool) -> Element {
    let session = use_context::<Session>();
    let started = use_hook(Timestamp::now);
    let mut last = use_signal(Timestamp::now);
    let mut now = use_signal(Timestamp::now);
    use_effect(move || {
        let _catalog = session.catalog.read();
        last.set(Timestamp::now());
    });
    use_future(move || async move {
        loop {
            live::wait(5_000).await;
            now.set(Timestamp::now());
        }
    });
    let age = now().duration_since(last()).map(|d| d.as_secs());
    let initial = matches!(&connection, Connection::Reconnecting { .. })
        && now()
            .duration_since(started)
            .is_none_or(|d| d.as_secs() < 5);
    let message = (!initial)
        .then(|| notice(connection.is_connected(), throttled, age))
        .flatten();
    rsx! {
        if let Some(message) = message {
            div { class: "ui-studio-notice", role: "status", "{message}" }
        }
    }
}

pub(super) fn use_waiting(session: Session) -> u64 {
    let summary = use_resource(move || async move {
        if session.network.is_none()
            || !session
                .catalog
                .read()
                .iter()
                .any(|op| op.name == crate::support::SUMMARY)
        {
            return 0;
        }
        let Ok(response) = (session.client)()
            .read::<serde_json::Value>(crate::support::SUMMARY, &serde_json::json!({}))
            .await
        else {
            return 0;
        };
        let counts = response.output;
        counts["open"].as_u64().unwrap_or_default().saturating_add(
            counts["conversations"]["unassigned"]
                .as_u64()
                .unwrap_or_default(),
        )
    });
    if session
        .catalog
        .read()
        .iter()
        .any(|op| op.name == crate::support::SUMMARY)
    {
        summary().unwrap_or_default()
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failed_or_stale_connection_needs_a_line() {
        assert_eq!(notice(true, false, Some(30)), None);
        assert!(notice(true, false, Some(31)).is_some());
        assert_eq!(
            notice(false, false, Some(120)).as_deref(),
            Some("No connection. This is what it looked like 2 minutes ago. Trying again.")
        );
        assert_eq!(
            notice(false, false, None).as_deref(),
            Some("No connection. Trying again.")
        );
        assert!(
            notice(false, true, None)
                .unwrap()
                .contains("Too many requests")
        );
    }
}
