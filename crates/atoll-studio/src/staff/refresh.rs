//! Keep a refresh failure separate from the data that owns the mounted form.
//! Nothing is retained across a different query, removal or loss of access.
use atoll_types::{ApiError, ErrorCode, Timestamp};
use dioxus::prelude::*;

pub(crate) type Delay = Signal<Option<Timestamp>>;

pub(crate) fn warning(delay: Delay, what: &str) -> Element {
    rsx! {
        if let Some(at) = delay() {
            p { class: "ui-caption", role: "status",
                "Couldn’t update {what}. Refresh failed " atoll_ui::page::Ago { at: at.to_string() } "."
            }
        }
    }
}

struct Last<K, T> {
    good: Option<(K, T)>,
    since: Option<Timestamp>,
}

impl<K: PartialEq, T: Clone> Last<K, T> {
    fn update(
        &mut self,
        key: K,
        result: Result<T, ApiError>,
        now: Timestamp,
    ) -> Result<T, ApiError> {
        match result {
            Ok(value) => {
                self.good = Some((key, value.clone()));
                self.since = None;
                Ok(value)
            }
            Err(error) => {
                if !matches!(
                    error.code,
                    ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound
                ) && let Some((saved, value)) = &self.good
                    && *saved == key
                {
                    self.since.get_or_insert(now);
                    return Ok(value.clone());
                }
                self.good = None;
                self.since = None;
                Err(error)
            }
        }
    }
}

pub(crate) fn use_kept<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    load: impl FnMut() -> F + 'static,
) -> (Resource<Result<T, ApiError>>, Delay) {
    use_kept_by(|| (), load)
}

pub(crate) fn use_kept_by<
    K: PartialEq + 'static,
    T: Clone + 'static,
    F: Future<Output = Result<T, ApiError>> + 'static,
>(
    key: impl Fn() -> K + 'static,
    mut load: impl FnMut() -> F + 'static,
) -> (Resource<Result<T, ApiError>>, Delay) {
    let mut last = use_signal(|| Last {
        good: None,
        since: None,
    });
    let mut delay = use_signal(|| None);
    let read = use_resource(move || {
        let key = key();
        let request = load();
        async move {
            let result = request.await;
            let mut last = last.write();
            let visible = last.update(key, result, Timestamp::now());
            if *delay.peek() != last.since {
                delay.set(last.since);
            }
            visible
        }
    });
    (read, delay)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_failure_preserves_a_form_only_for_its_record_and_until_access_is_lost() {
        let now = Timestamp::now();
        let later = now.checked_add(std::time::Duration::from_secs(30)).unwrap();
        let fail = |code| Err(ApiError::new(code, "Failed"));
        for code in [
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
            ErrorCode::Unauthorized,
        ] {
            let mut last = Last {
                good: None,
                since: None,
            };
            last.update(1, Ok("a report"), now).unwrap();
            assert_eq!(
                last.update(1, fail(ErrorCode::RateLimited), now).unwrap(),
                "a report"
            );
            assert_eq!(
                last.update(1, fail(ErrorCode::Unavailable), later).unwrap(),
                "a report"
            );
            assert_eq!(last.since, Some(now));
            assert!(last.update(1, fail(code), later).is_err());
            assert!(last.update(1, fail(ErrorCode::Internal), later).is_err());
            last.update(1, Ok("new report"), later).unwrap();
            assert_eq!(last.since, None);
            assert!(last.update(2, fail(ErrorCode::Conflict), later).is_err());
        }
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod mounted {
    use super::*;
    use crate::route_tests::{interact, settle};

    #[component]
    fn Editor() -> Element {
        let mut reason = use_signal(String::new);
        let mut review = use_signal(|| false);
        rsx! {
            input { id: "reason", value: reason(), oninput: move |event| reason.set(event.value()) }
            button { id: "review", onclick: move |_| review.set(true), "Review" }
            if review() { p { "Confirm {reason}" } }
        }
    }

    fn desk() -> Element {
        let mut fault = use_signal(|| None);
        let (record, delay) = use_kept(move || async move {
            match fault() {
                Some(code) => Err(ApiError::new(code, "Report unavailable")),
                None => Ok("report"),
            }
        });
        rsx! {
            button { id: "fail", onclick: move |_| fault.set(Some(ErrorCode::RateLimited)), "Fail" }
            button { id: "retry", onclick: move |_| fault.set(None), "Recover" }
            button { id: "remove", onclick: move |_| fault.set(Some(ErrorCode::Forbidden)), "Revoke" }
            {warning(delay, "the report")}
            if let Some(Ok(_)) = &*record.read() { Editor {} }
            else if let Some(Err(_)) = &*record.read() { "Access removed" }
        }
    }

    #[tokio::test]
    async fn a_failed_refresh_and_recovery_keep_the_same_editor_and_confirmation() {
        let mut dom = VirtualDom::new(desk);
        dom.rebuild_in_place();
        settle(&mut dom, "the editor", |s| s.contains("id=\"reason\"")).await;
        interact(&mut dom, "reason", Some("Repeated messages"));
        interact(&mut dom, "review", None);
        interact(&mut dom, "fail", None);
        let stale = settle(&mut dom, "a refresh warning", |s| {
            s.contains("Refresh failed")
        })
        .await;
        assert!(stale.contains("Confirm Repeated messages"));
        interact(&mut dom, "retry", None);
        let recovered = settle(&mut dom, "fresh data", |s| !s.contains("Refresh failed")).await;
        assert!(recovered.contains("Confirm Repeated messages"));
        interact(&mut dom, "remove", None);
        let revoked = settle(&mut dom, "access removal", |s| s.contains("Access removed")).await;
        assert!(!revoked.contains("Repeated messages"));
    }
}
