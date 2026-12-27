//! Retain a scoped read while the host is unreachable. The caller owns the
//! lifetime of the selection. Changing the account or target must remount it.
use atoll_types::{ApiError, ErrorCode, Timestamp};
use atoll_ui::page::Ago;
use dioxus::prelude::*;
use std::future::Future;

use crate::live::Kept;

/// Existing forms use Resource::restart and expect either their last good
/// value or a blocking error. The frame decides when that value expires.
fn retain<T: Clone>(last: &mut Kept<T>, result: Result<T, ApiError>) -> Result<T, ApiError> {
    last.update(result.clone());
    result.or_else(|error| last.value.clone().ok_or(error))
}

pub(crate) type Stale = Signal<Option<Timestamp>>;

pub(crate) fn use_kept<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    mut fetch: impl FnMut() -> F + 'static,
) -> (Resource<Result<T, ApiError>>, Stale) {
    let session = try_consume_context::<crate::workspace::Session>();
    let mut last = use_signal(Kept::default);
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
            let result = retain(&mut last, response);
            if last.stale_since().is_some() {
                stale.write().get_or_insert_with(Timestamp::now);
            } else {
                stale.set(None);
            }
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
        let mut last = Kept::default();
        let fail = |code| Err(ApiError::new(code, "Refresh failed"));
        retain(&mut last, Ok(7)).unwrap();
        assert_eq!(retain(&mut last, fail(ErrorCode::Unavailable)).unwrap(), 7);
        let since = last.stale_since().unwrap();
        assert_eq!(retain(&mut last, fail(ErrorCode::RateLimited)).unwrap(), 7);
        assert_eq!(last.stale_since(), Some(since));
        assert_eq!(retain(&mut last, Ok(9)).unwrap(), 9);
        assert!(last.stale_since().is_none());
        assert!(retain(&mut last, fail(ErrorCode::Forbidden)).is_err());
        assert!(retain(&mut last, fail(ErrorCode::Unavailable)).is_err());
        assert!(last.value.is_none());
    }
}
