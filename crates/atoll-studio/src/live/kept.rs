//! Keep a mounted form and its data through a failed refresh. Scope the
//! owner to one record and one permission boundary (for example with key).

use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_ui::{Button, ButtonVariant, page::Ago};
use dioxus::prelude::*;

#[derive(Clone, Debug)]
pub(crate) struct Kept<T> {
    pub(crate) value: Option<T>,
    pub(crate) error: Option<ApiError>,
    pub(crate) last_success: Option<Timestamp>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            value: None,
            error: None,
            last_success: None,
        }
    }
}

impl<T> Kept<T> {
    /// A retry changes nothing until it completes. On a local loss of access
    /// or change of record, drop this state instead of reusing it.
    pub(crate) fn update(&mut self, result: Result<T, ApiError>) {
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.last_success = Some(Timestamp::now());
                self.error = None;
            }
            Err(error) => {
                if matches!(
                    error.code,
                    ErrorCode::Forbidden | ErrorCode::Unauthorized | ErrorCode::NotFound
                ) {
                    self.value = None;
                    self.last_success = None;
                }
                self.error = Some(error);
            }
        }
    }

    /// Show the refresh notice only over an existing answer. On an initial
    /// failure the page supplies its ordinary error and retry instead.
    pub(crate) fn stale_since(&self) -> Option<Timestamp> {
        self.error.as_ref().and(self.last_success)
    }
}

/// Like use_resource, follows signals read by the loader. Retrying cancels
/// the previous request, without cloning the value or unmounting its editor.
pub(crate) fn use_kept<T: 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    load: impl FnMut() -> F + 'static,
) -> (Signal<Kept<T>>, Callback<()>) {
    let (kept, mut request) = use_check(load);
    let retry = use_callback(move |()| request.restart());
    (kept, retry)
}

/// Checks and mounted editors use an empty initial state on every visit.
pub(crate) fn use_check<T: 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    mut load: impl FnMut() -> F + 'static,
) -> (Signal<Kept<T>>, Resource<()>) {
    let session = try_consume_context::<crate::workspace::Session>();
    use_snapshot(Kept::default, move || {
        let pending = Box::pin(load());
        async move {
            let result = pending.await;
            if let Some(session) = session {
                session.checked(std::any::type_name::<F>(), &result);
            }
            result
        }
    })
}

pub(crate) fn use_listing<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    query: super::memory::Query,
    mut load: impl FnMut() -> F + 'static,
) -> (Signal<Kept<T>>, Resource<()>) {
    let first = query.clone();
    use_snapshot(
        move || first.last(),
        move || {
            let query = query.clone();
            // Catalog reads can contain several large nested futures.
            // Keep them off the native test thread's stack.
            let read = Box::pin(load());
            async move { query.run(read).await }
        },
    )
}

fn use_snapshot<T: 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    initial: impl FnOnce() -> Kept<T>,
    mut load: impl FnMut() -> F + 'static,
) -> (Signal<Kept<T>>, Resource<()>) {
    let mut kept = use_signal(initial);
    let request = use_resource(move || {
        let pending = load();
        async move {
            let result = pending.await;
            kept.write().update(result);
        }
    });
    (kept, request)
}

#[component]
pub(crate) fn RefreshNotice(last_success: Timestamp, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "ui-row",
            span { role: "status",
                "Couldn’t refresh. Showing what was there "
                Ago { at: last_success.to_string() }
                "."
            }
            Button { label: "Try again", variant: ButtonVariant::Quiet, on_press: on_retry }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: ErrorCode) -> Result<String, ApiError> {
        Err(ApiError::new(code, "Couldn’t load the record."))
    }

    #[test]
    fn keeps_the_answer_and_its_age_until_retry_succeeds_or_permission_ends() {
        let mut data = Kept::default();
        data.update(failure(ErrorCode::Unavailable));
        assert!(data.stale_since().is_none() && data.value.is_none());
        for denied in [
            ErrorCode::Unauthorized,
            ErrorCode::Forbidden,
            ErrorCode::NotFound,
        ] {
            data.update(Ok("first".into()));
            let at = data.last_success.unwrap();
            for code in [
                ErrorCode::Unavailable,
                ErrorCode::Conflict,
                ErrorCode::RateLimited,
                ErrorCode::Internal,
                ErrorCode::InvalidInput,
            ] {
                data.update(failure(code));
                assert_eq!(data.stale_since(), Some(at));
                assert_eq!(data.value.as_deref(), Some("first"));
                assert_eq!(data.error.as_ref().unwrap().code, code);
            }
            data.update(Ok("new".into()));
            assert!(data.error.is_none() && data.stale_since().is_none());
            assert_eq!(data.value.as_deref(), Some("new"));
            data.update(failure(denied));
            assert!(data.value.is_none() && data.last_success.is_none());
            assert_eq!(data.error.as_ref().unwrap().code, denied);
        }
    }
}
