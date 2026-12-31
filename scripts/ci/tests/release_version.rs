mod support;

use std::fs;
use std::path::Path;
use std::process::Command;
use support::binary;

#[test]
fn release_command_checks_the_versions_in_the_actual_workspace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let workspace = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let version = workspace
        .lines()
        .find_map(|line| {
            line.strip_prefix("version = \"")
                .and_then(|value| value.strip_suffix('"'))
        })
        .expect("workspace version");
    let executable = binary(
        "lekalo-release",
        option_env!("CARGO_BIN_EXE_lekalo-release"),
    );
    let run = |tag: &str| {
        Command::new(&executable)
            .arg("check-version")
            .current_dir(root)
            .env("RELEASE_TAG", tag)
            .env("RELEASE_SOURCE_DIR", root)
            .output()
            .unwrap()
    };
    let good = run(&format!("v{version}"));
    assert!(
        good.status.success(),
        "{}",
        String::from_utf8_lossy(&good.stderr)
    );
    assert!(String::from_utf8_lossy(&good.stdout).contains("Cargo package versions match"));
    let invalid = run("v0.0.0");
    assert_eq!(invalid.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("version differs from the release tag")
    );
}
