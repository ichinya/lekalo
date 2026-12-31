mod support;

use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use support::{binary, git};

fn checker(root: &Path, args: &[&str]) -> Output {
    let path = binary(
        "ci-contract-versions",
        option_env!("CARGO_BIN_EXE_ci-contract-versions"),
    );
    Command::new(path)
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

fn success(root: &Path, args: &[&str]) -> Value {
    let output = checker(root, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn fail_with(root: &Path, args: &[&str], expected: &str) {
    let output = checker(root, args);
    assert_eq!(output.status.code(), Some(1));
    let diagnostic = String::from_utf8(output.stderr).unwrap();
    assert!(diagnostic.contains(expected), "{diagnostic}");
}

fn product(root: &Path, version: &str) {
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace.package]\nversion = \"{version}\"\n"),
    )
    .unwrap();
}

#[test]
fn unchanged_contracts_keep_their_versions_and_frozen_restores_use_path_history() {
    let checkout = tempfile::tempdir().unwrap();
    let root = checkout.path();
    let genesis = root.join("contracts/example.schema.v0.2.16.json");
    let successor = root.join("contracts/example.schema.v0.2.17.json");
    fs::create_dir(root.join("contracts")).unwrap();
    product(root, "0.2.16");
    fs::write(&genesis, "{}\n").unwrap();
    git(root, &["init", "--quiet"]);
    git(root, &["add", "Cargo.toml", "contracts"]);
    git(root, &["commit", "--quiet", "-m", "baseline"]);
    assert_eq!(
        success(root, &[]),
        json!({"ok": true, "product": "0.2.16", "contractArtifacts": 1, "base": "HEAD"})
    );

    product(root, "0.2.17");
    assert_eq!(success(root, &[])["product"], "0.2.17");
    fs::write(&genesis, "{\"changed\":true}\n").unwrap();
    fail_with(
        root,
        &[],
        "example.schema.v0.2.16.json: changed contract must use product 0.2.17",
    );
    fs::rename(&genesis, &successor).unwrap();
    assert_eq!(success(root, &[])["contractArtifacts"], 1);

    // Revisit an artifact from a genuinely older commit, absent at HEAD.
    git(root, &["add", "-A"]);
    git(root, &["commit", "--quiet", "-m", "retire genesis"]);
    fs::write(&genesis, "{}\n").unwrap();
    assert_eq!(success(root, &[])["contractArtifacts"], 1);
    fs::write(&genesis, "{\"not\":\"the genesis bytes\"}\n").unwrap();
    fail_with(
        root,
        &[],
        "example.schema.v0.2.16.json: changed contract must use product 0.2.17",
    );
    fs::remove_file(&genesis).unwrap();

    let nested = root.join("contracts");
    assert_eq!(success(&nested, &["--base", "HEAD^"])["base"], "HEAD^");
    fail_with(
        root,
        &["--base", "--output=should-not-be-written"],
        "rev-parse",
    );
    assert!(!root.join("should-not-be-written").exists());
    let unicode = root.join("contracts/проверка.schema.v0.2.16.json");
    fs::write(unicode, "{}\n").unwrap();
    fail_with(
        root,
        &[],
        "проверка.schema.v0.2.16.json: changed contract must use product 0.2.17",
    );
}
