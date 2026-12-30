//! Keep a refresh failure separate from the data that owns the mounted form.
//! Nothing is retained across a different query, removal or loss of access.
use super::Kept;
use atoll_types::{ApiError, ErrorCode, Timestamp};
use dioxus::prelude::*;

pub(crate) type Read<T> = (Resource<Result<T, ApiError>>, Delay);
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

/// The host answers a limited number of requests of one account at a time, and
/// a page that opens by its address can ask for more. Ask again a moment later
/// instead of leaving a hole in the page. Only for reads.
pub(crate) async fn patient<T>(
    mut ask: impl AsyncFnMut() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    for millis in [200, 600, 1_500] {
        match ask().await {
            Err(error) if error.code == ErrorCode::RateLimited && error.retryable => {
                pause(millis).await;
            }
            answer => return answer,
        }
    }
    ask().await
}

async fn pause(millis: u32) {
    #[cfg(all(test, not(target_arch = "wasm32")))]
    tokio::time::sleep(std::time::Duration::from_millis(u64::from(millis / 10))).await;
    #[cfg(not(all(test, not(target_arch = "wasm32"))))]
    super::wait(millis).await;
}

struct Last<K, T> {
    key: Option<K>,
    snapshot: Kept<T>,
    since: Option<Timestamp>,
}

impl<K: PartialEq, T: Clone> Last<K, T> {
    fn update(
        &mut self,
        key: K,
        result: Result<T, ApiError>,
        now: Timestamp,
    ) -> Result<T, ApiError> {
        if self.key.as_ref() != Some(&key) {
            self.snapshot = Kept::default();
            self.since = None;
        }
        self.key = Some(key);
        self.snapshot.update(result.clone());
        if self.snapshot.stale_since().is_some() {
            self.since.get_or_insert(now);
            return self.snapshot.value.clone().map_or(result, Ok);
        }
        self.since = None;
        result
    }
}

pub(crate) fn use_kept<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    mut load: impl FnMut() -> F + 'static,
) -> Read<T> {
    let session = try_consume_context::<crate::workspace::Session>();
    use_read(
        || (),
        |_| Kept::default(),
        move |_| {
            let request = Box::pin(load());
            async move {
                let result = request.await;
                if let Some(session) = session {
                    session.checked(std::any::type_name::<F>(), &result);
                }
                result
            }
        },
    )
}

/// Reuse a list on mount, including its age if the first refresh fails.
pub(crate) fn use_display<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    query: impl Fn() -> super::memory::Query + 'static,
    mut load: impl FnMut() -> F + 'static,
) -> Read<T> {
    use_read(query, super::memory::Query::last, move |query| {
        let query = query.clone();
        let pending = Box::pin(load());
        async move { query.run(pending).await }
    })
}

pub(crate) fn use_read<
    K: Clone + PartialEq + 'static,
    T: Clone + 'static,
    F: Future<Output = Result<T, ApiError>> + 'static,
>(
    key: impl Fn() -> K + 'static,
    initial: impl FnOnce(&K) -> Kept<T>,
    load: impl FnMut(&K) -> F + 'static,
) -> Read<T> {
    use_revocable(key, initial, load).0
}

/// A subscription can deny access between HTTP reads. Cancel the request
/// and erase the private snapshot before exposing the failure or retry.
pub(crate) fn use_revocable<
    K: Clone + PartialEq + 'static,
    T: Clone + 'static,
    F: Future<Output = Result<T, ApiError>> + 'static,
>(
    key: impl Fn() -> K + 'static,
    initial: impl FnOnce(&K) -> Kept<T>,
    mut load: impl FnMut(&K) -> F + 'static,
) -> (Read<T>, Callback<ApiError>) {
    let selected = key();
    let mut active = use_hook(|| CopyValue::new(selected.clone()));
    let mut last = use_signal(|| Last {
        snapshot: Kept::default(),
        key: None,
        since: None,
    });
    let mut delay = use_signal(|| None);
    let mut read = use_resource(move || {
        let key = active.read().clone();
        let request = load(&key);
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
    // A changed filter must not relabel the old rows, even for one frame.
    // Seeding the value leaves the resource pending for fresh-only callers.
    if last.peek().key.as_ref() != Some(&selected) {
        // A prop change need not fire a signal read inside the resource.
        // Cancel its task synchronously before accepting the next filter.
        if *active.read() != selected {
            active.set(selected.clone());
            read.restart();
        }
        let snapshot = initial(&selected);
        if snapshot.value.is_some() || read.peek().is_some() {
            read.set(snapshot.value.clone().map(Ok));
        }
        if delay.peek().is_some() {
            delay.set(None);
        }
        last.set(Last {
            key: Some(selected),
            snapshot,
            since: None,
        });
    }
    let revoke = use_callback(move |error| {
        read.cancel();
        let mut last = last.write();
        last.snapshot = Kept::default();
        last.since = None;
        delay.set(None);
        read.set(Some(Err(error)));
    });
    ((read, delay), revoke)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_new_filter_never_shows_the_last_filters_rows() {
        fn probe() -> Element {
            let mut selected = use_signal(|| 0u8);
            let (read, _) = use_read(
                move || *selected.read(),
                |key| Kept {
                    value: ["first", "second"].get(usize::from(*key)).copied(),
                    ..Kept::default()
                },
                |_| std::future::pending::<Result<&'static str, ApiError>>(),
            );
            let label = read().and_then(Result::ok).unwrap_or("empty");
            rsx! { button { id:"choose",onclick:move |_| selected += 1,"{label}" } }
        }
        let mut dom = VirtualDom::new(probe);
        dom.rebuild_in_place();
        for expected in ["first", "second", "empty"] {
            assert!(dioxus::ssr::render(&dom).contains(expected));
            if expected != "empty" {
                crate::route_tests::interact(&mut dom, "choose", None);
            }
        }
    }

    #[tokio::test]
    async fn a_read_waits_for_a_busy_host_and_for_nothing_else() {
        let answer = |code, retryable| {
            let mut error = ApiError::new(code, "Failed");
            error.retryable = retryable;
            Err::<u8, _>(error)
        };
        let mut asked = 0;
        let read = patient(async || {
            asked += 1;
            if asked < 3 {
                answer(ErrorCode::RateLimited, true)
            } else {
                Ok(5)
            }
        });
        assert_eq!(read.await, Ok(5));
        assert_eq!(asked, 3);
        for (code, retryable, times) in [
            (ErrorCode::RateLimited, true, 4),
            (ErrorCode::RateLimited, false, 1),
            (ErrorCode::Unavailable, true, 1),
            (ErrorCode::Forbidden, false, 1),
        ] {
            let mut asked = 0;
            let read = patient(async || {
                asked += 1;
                answer(code, retryable)
            });
            assert_eq!(read.await.unwrap_err().code, code);
            assert_eq!(asked, times);
        }
    }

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
                key: None,
                snapshot: Kept::default(),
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
