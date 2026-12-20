//! Exercise the real global subscriber in an isolated test process.

use std::{error::Error, fs};

use atoll_observe::{InitError, LogFormat, ObserveConfig, init, try_init};

#[test]
fn json_includes_span_context_and_flushes_on_drop() -> Result<(), Box<dyn Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("diagnostics.jsonl");
    let config = ObserveConfig {
        filter: Some("info".into()),
        format: LogFormat::Json,
        log_file: Some(path.clone()),
    };
    let guard = init(config.clone());
    assert!(guard.status().is_ok());
    assert!(matches!(try_init(config), Err(InitError::AlreadyInstalled)));
    std::thread::spawn(|| {
        let _span = tracing::info_span!("deployment", generation = 7).entered();
        tracing::info!(ready = true, "started");
    })
    .join()
    .map_err(|_| "worker panicked")?;
    assert_eq!(guard.dropped_events(), 0);
    drop(guard);

    let event: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
    assert_eq!(event["level"], "INFO");
    assert_eq!(event["fields"]["ready"], true);
    assert_eq!(event["span"]["generation"], 7);
    Ok(())
}
