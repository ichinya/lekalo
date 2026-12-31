mod support;

use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::process::Command;
use support::{binary, git};

#[test]
fn cli_publishes_and_installs_the_verified_producer_attempt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "--quiet"]);
    git(
        root,
        &["commit", "--quiet", "--allow-empty", "-m", "fixture"],
    );
    let source_sha = git(root, &["rev-parse", "HEAD"]);
    let (image, image_os, suffix) = match std::env::consts::OS {
        "windows" => ("windows-latest", "win25", ".exe"),
        "macos" => ("macos-latest", "macos26", ""),
        _ => ("ubuntu-26.04", "ubuntu26", ""),
    };
    let source = root.join("source");
    let cli = format!("lekalo{suffix}");
    fs::create_dir_all(source.join("release")).unwrap();
    fs::write(source.join("release").join(&cli), "fixture-cli").unwrap();
    let services: Value =
        serde_json::from_str(include_str!("../../../external-tools.lock.json")).unwrap();
    let services = services["services"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|service| {
            service["binary"]
                .as_str()
                .map(|binary| format!("{binary}{suffix}"))
                .or_else(|| service["script"].as_str().map(str::to_owned))
        })
        .collect::<BTreeSet<_>>();
    let service_dir = source.join("external-services/debug");
    fs::create_dir_all(&service_dir).unwrap();
    for service in services {
        fs::write(service_dir.join(&service), service).unwrap();
    }

    let binary = binary(
        "ci-runtime-artifacts",
        option_env!("CARGO_BIN_EXE_ci-runtime-artifacts"),
    );
    let command = |mode: &str| {
        let mut command = Command::new(&binary);
        command
            .args([mode, "artifact"])
            .current_dir(root)
            .env("GITHUB_SHA", &source_sha)
            .env("GITHUB_RUN_ID", "1234")
            .env("RUNTIME_IMAGE", image)
            .env("ImageOS", image_os)
            .env("RUNTIME_PROFILE", "release");
        command
    };
    let receipt_file = root.join("outputs");
    let packed = command("prepare")
        .env("GITHUB_RUN_ATTEMPT", "1")
        .env_remove("RUNTIME_PRODUCER_ATTEMPT")
        .env("CARGO_TARGET_DIR", &source)
        .env("GITHUB_OUTPUT", &receipt_file)
        .output()
        .unwrap();
    assert!(
        packed.status.success(),
        "{}",
        String::from_utf8_lossy(&packed.stderr)
    );
    let result: Value = serde_json::from_slice(&packed.stdout).unwrap();
    let digest = result["manifestSha256"].as_str().unwrap();
    assert_eq!(
        fs::read_to_string(receipt_file).unwrap(),
        format!("manifest-sha256={digest}\nproducer-attempt=1\n")
    );

    let verify = || {
        command("verify")
            .env("GITHUB_RUN_ATTEMPT", "2")
            .env("RUNTIME_PRODUCER_ATTEMPT", "1")
            .env("RUNTIME_MANIFEST_SHA256", digest)
            .output()
            .unwrap()
    };
    let packed_cli = root.join("artifact").join(&cli);
    fs::write(&packed_cli, "corrupt-cli").unwrap();
    let corrupt = verify();
    assert_eq!(corrupt.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&corrupt.stderr).contains("digest mismatch"));
    let destination = root.join("target");
    assert!(fs::read_dir(&destination).unwrap().next().is_none());
    fs::write(&packed_cli, "fixture-cli").unwrap();
    let valid = verify();
    assert!(
        valid.status.success(),
        "{}",
        String::from_utf8_lossy(&valid.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&valid.stdout).unwrap()["producerAttempt"],
        "1"
    );
    assert_eq!(
        fs::read(destination.join("release").join(cli)).unwrap(),
        b"fixture-cli"
    );
}
