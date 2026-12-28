//! Reads over many rows. They run on a blocking worker, where dropping the
//! request does not stop them, so they ask between their rows whether somebody
//! still waits for the answer.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use atoll_store::{Snapshot, Storage, Store};
use atoll_types::{ApiError, ErrorCode};

/// Set while somebody waits for the answer.
pub struct Open(Arc<AtomicBool>);

struct Waiting(Arc<AtomicBool>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl Open {
    /// A request that is or is not waited for, for tests and direct callers.
    pub fn new(open: bool) -> Self {
        Self(Arc::new(AtomicBool::new(open)))
    }

    /// Fails once the request is gone. Call it between rows.
    pub fn check(&self) -> Result<(), ApiError> {
        if self.0.load(Ordering::Relaxed) {
            Ok(())
        } else {
            Err(ApiError::new(
                ErrorCode::Unavailable,
                "Nobody waits for this answer any more",
            ))
        }
    }
}

/// Run a read over many rows on a blocking worker. It ends with its request.
pub async fn scan<T: Send + 'static>(
    store: Store,
    read: impl FnOnce(&Snapshot, &Open) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let open = Open::new(true);
    let _waiting = Waiting(open.0.clone());
    tokio::task::spawn_blocking(move || {
        store
            .read(|tx| Ok(read(tx, &open)?))
            .map_err(ApiError::from)
    })
    .await
    .map_err(|_| ApiError::new(ErrorCode::Internal, "Read worker stopped"))?
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    #[tokio::test]
    async fn a_read_ends_with_its_request() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (began, running) = tokio::sync::oneshot::channel();
        let (go_on, wait) = mpsc::channel::<()>();
        let (ended, end) = tokio::sync::oneshot::channel();
        let request = tokio::spawn(scan(store, move |_, open| {
            assert!(open.check().is_ok());
            began.send(()).unwrap();
            wait.recv().unwrap();
            let checked = open.check();
            ended.send(checked.clone()).unwrap();
            checked
        }));
        running.await.unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        go_on.send(()).unwrap();
        assert_eq!(end.await.unwrap().unwrap_err().code, ErrorCode::Unavailable);
    }
}
