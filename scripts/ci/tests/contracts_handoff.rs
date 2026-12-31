mod support;

use std::process::Command;
use support::{binary, git};

const BINARY: &str = "ci-contracts-cli";

#[test]
fn cli_accepts_strip_at_most_once_and_only_during_preparation() {
    let temp = tempfile::tempdir().unwrap();
    let binary = binary(BINARY, option_env!("CARGO_BIN_EXE_ci-contracts-cli"));
    for args in [
        &["verify", "artifact", "--strip"][..],
        &["prepare", "artifact", "--strip", "--strip"][..],
        &["prepare", "artifact", "--unknown"][..],
    ] {
        let output = Command::new(&binary)
            .args(args)
            .current_dir(temp.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));
        assert!(!temp.path().join("artifact").exists());
    }
}

#[test]
fn cli_requires_the_actual_workflow_checkout_before_reading_the_artifact() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "--quiet"]);
    git(
        temp.path(),
        &["commit", "--quiet", "--allow-empty", "-m", "fixture"],
    );
    let binary = binary(BINARY, option_env!("CARGO_BIN_EXE_ci-contracts-cli"));
    let output = Command::new(binary)
        .args(["verify", "artifact"])
        .current_dir(temp.path())
        .env("GITHUB_SHA", "0".repeat(40))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Checkout SHA differs from GITHUB_SHA")
    );
    assert!(!temp.path().join("artifact").exists());
}
