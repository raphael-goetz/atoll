//! Retain a scoped read while the host is unreachable. The caller owns the
//! lifetime of the selection. Changing the account or target must remount it.
use atoll_types::{ApiError, ErrorCode};
use atoll_ui::page::Ago;
use dioxus::prelude::*;
use std::future::Future;

use crate::live::reads;

pub(crate) type Stale = reads::Delay;

/// The shared reading, which also ends the session when the host says so.
pub(crate) fn use_kept<T: Clone + 'static, F: Future<Output = Result<T, ApiError>> + 'static>(
    mut fetch: impl FnMut() -> F + 'static,
) -> reads::Read<T> {
    let session = try_consume_context::<crate::workspace::Session>();
    reads::use_kept(move || {
        let response = fetch();
        async move {
            crate::live::wait_until_visible().await;
            let response = response.await;
            if let Some(session) = session
                && matches!(&response,Err(e) if e.code==ErrorCode::Unauthorized)
            {
                session.expired.call(());
            }
            response
        }
    })
}

#[component]
pub(crate) fn RefreshNotice(since: Stale) -> Element {
    rsx! {
        if let Some(at) = since() {
            p { role:"status", "Couldn’t refresh. The first missed update was " Ago { at:at.to_string() } "." }
        }
    }
}
