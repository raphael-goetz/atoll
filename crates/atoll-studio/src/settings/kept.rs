//! Retain a scoped read while the host is unreachable. The caller owns the
//! lifetime of the selection. Changing the account or target must remount it.
use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_ui::page::Ago;
use dioxus::prelude::*;
use std::future::Future;

#[derive(Clone)]
struct Last<T> {
    answer: Option<T>,
    since: Option<Timestamp>,
}

impl<T: Clone> Last<T> {
    fn update(&mut self, result: Result<T, ApiError>) -> Result<T, ApiError> {
        match result {
            Ok(answer) => {
                self.since = None;
                self.answer = Some(answer.clone());
                Ok(answer)
            }
            Err(error)
                if matches!(
                    error.code,
                    ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::NotFound
                ) =>
            {
                self.answer = None;
                self.since = None;
                Err(error)
            }
            Err(error) => {
                if self.answer.is_some() {
                    self.since.get_or_insert_with(Timestamp::now);
                }
                self.answer.clone().ok_or(error)
            }
        }
    }
}

pub(crate) type Stale = Signal<Option<Timestamp>>;

pub(crate) fn use_kept<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    mut fetch: impl FnMut() -> F + 'static,
) -> (Resource<Result<T, ApiError>>, Stale) {
    let session = try_consume_context::<crate::workspace::Session>();
    let mut last = use_signal(|| Last {
        answer: None,
        since: None,
    });
    let mut stale = use_signal(|| None);
    let read = use_resource(move || {
        let response = fetch();
        async move {
            crate::live::wait_until_visible().await;
            let response = response.await;
            if let Some(session) = session
                && matches!(&response,Err(e) if e.code==ErrorCode::Unauthorized)
            {
                session.expired.call(());
            }
            let mut last = last.write();
            let result = last.update(response);
            stale.set(last.since);
            result
        }
    });
    (read, stale)
}

#[component]
pub(crate) fn RefreshNotice(since: Stale) -> Element {
    rsx! {
        if let Some(at) = since() {
            p { role:"status", "Couldn’t refresh. The first missed update was " Ago { at:at.to_string() } "." }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_keeps_the_last_answer_only_while_access_remains() {
        let mut last = Last {
            answer: None,
            since: None,
        };
        let fail = |code| Err(ApiError::new(code, "Refresh failed"));
        last.update(Ok(7)).unwrap();
        assert_eq!(last.update(fail(ErrorCode::Unavailable)).unwrap(), 7);
        let since = last.since.unwrap();
        assert_eq!(last.update(fail(ErrorCode::RateLimited)).unwrap(), 7);
        assert_eq!(last.since, Some(since));
        assert_eq!(last.update(Ok(9)).unwrap(), 9);
        assert!(last.since.is_none());
        assert!(last.update(fail(ErrorCode::Forbidden)).is_err());
        assert!(last.update(fail(ErrorCode::Unavailable)).is_err());
        assert!(last.answer.is_none());
    }
}
