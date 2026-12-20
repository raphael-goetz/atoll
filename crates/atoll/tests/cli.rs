//! Exercise the packaged CLI, including its JSON streams and process status.

#![cfg(test)]

use std::io::Write;
use std::process::{Command, Output, Stdio};

use atoll_ops::SystemInfoOutput;
use atoll_types::{AccountId, ApiError, ErrorCode, OperationId};
use serde_json::Value;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_atoll"))
        .args(args)
        .output()
        .unwrap()
}

fn check_info(output: Output) {
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    let info: SystemInfoOutput = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
    assert!(info.operation_count > 0);
}

#[test]
fn generic_and_generated_commands_return_typed_json() {
    check_info(run(&["ops", "call", "system.info"]));
    check_info(run(&["system", "info", "--json"]));
    check_info(run(&[
        "ops",
        "call",
        "system.info",
        "--input",
        "{}",
        "--dry-run",
    ]));
}

#[test]
fn discovers_the_same_descriptor_by_name() {
    let list = run(&["ops", "list"]);
    let describe = run(&["ops", "describe", "system.info"]);
    let operations: Vec<Value> = serde_json::from_slice(&list.stdout).unwrap();
    let descriptor: Value = serde_json::from_slice(&describe.stdout).unwrap();
    assert_eq!(descriptor["name"], "system.info");
    assert!(operations.contains(&descriptor));
}

#[test]
fn reads_json_from_stdin() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_atoll"))
        .args(["ops", "call", "system.info", "--input", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    check_info(child.wait_with_output().unwrap());
}

#[test]
fn operation_errors_go_to_stderr_with_stable_exit_categories() {
    for (args, category, code) in [
        (vec!["ops", "call", "unknown.name"], 4, ErrorCode::NotFound),
        (
            vec!["ops", "call", "system.info", "--input", "{"],
            2,
            ErrorCode::InvalidInput,
        ),
        (
            vec!["ops", "call", "system.info", "--input", r#"{"extra":true}"#],
            2,
            ErrorCode::InvalidInput,
        ),
        (
            vec!["ops", "call", "system.info", "--apply", "invalid"],
            2,
            ErrorCode::InvalidInput,
        ),
    ] {
        let output = run(&args);
        assert!(output.stdout.is_empty());
        assert_eq!(output.status.code(), Some(category));
        let error: ApiError = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error.code, code);
        assert!(error.details["trace_id"].is_string());
    }
}

#[test]
fn modes_are_mutually_exclusive() {
    let output = run(&["ops", "call", "system.info", "--dry-run", "--plan"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}

#[test]
fn owner_bootstrap_is_local_single_use_and_redacts_credentials() {
    let data = tempfile::tempdir().unwrap();
    let bootstrap = |handle: &str| {
        let password = OperationId::generate().to_string();
        let mut child = Command::new(env!("CARGO_BIN_EXE_atoll"))
            .args(["auth", "bootstrap", "--data-dir"])
            .arg(data.path())
            .args([
                "--handle",
                handle,
                "--display-name",
                "Test Operator",
                "--json",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{password}").unwrap();
        let output = child.wait_with_output().unwrap();
        for bytes in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(bytes);
            assert!(!text.contains(&password));
            assert!(!text.contains(handle));
            assert!(!text.contains("Test Operator"));
        }
        output
    };

    let first = bootstrap("first_owner");
    assert!(first.status.success());
    assert!(first.stderr.is_empty());
    let result: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(result.as_object().unwrap().len(), 1);
    serde_json::from_value::<AccountId>(result["account_id"].clone()).unwrap();

    let second = bootstrap("other_owner");
    assert_eq!(second.status.code(), Some(5));
    assert!(second.stdout.is_empty());
    let error: ApiError = serde_json::from_slice(&second.stderr).unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
}
