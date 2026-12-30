//! Keep error reports bounded even when many faults are independent.

use std::fs;

use atoll_part::{check, parse, resolve};

const HEADER: &str = "format=1\nid='demo.owner'\nversion='1.0.0'\nhost='^1'\n";

#[test]
fn many_small_problems_leave_room_for_a_notice() {
    let part = parse(&format!(
        "{HEADER}[[provide]]\nkind='recipe'\nid='demo.action'\nfile='a.json'\n"
    ))
    .unwrap();
    let errors = resolve(&vec![part; 256]).unwrap_err();
    assert!(errors.len() <= 256);
    assert!(errors.iter().any(|e| e.message.contains("already belongs")));
    assert_eq!(
        errors
            .iter()
            .filter(|e| e.message.contains("More problems"))
            .count(),
        1
    );
}

#[test]
fn large_file_names_in_the_lock_cannot_multiply_the_error_budget() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("part.toml"), HEADER).unwrap();
    let mut lock = check(root).unwrap().lock;
    for i in 0..100 {
        lock.files
            .insert(format!("{i}-{}", "界".repeat(1024)), "a".repeat(64));
    }
    fs::write(root.join("part.lock"), serde_json::to_vec(&lock).unwrap()).unwrap();
    let errors = check(root).unwrap_err();
    assert!(errors.iter().any(|e| e.message.contains("More problems")));
    assert!(errors.iter().all(|e| e.message.len() <= 1024));
    assert!(
        errors
            .iter()
            .map(|e| e.file.len() + e.message.len())
            .sum::<usize>()
            <= 64 * 1024
    );
}
