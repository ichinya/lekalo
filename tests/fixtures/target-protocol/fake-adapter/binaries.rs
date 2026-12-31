//! Cargo only exports CARGO_BIN_EXE_* to a package's own integration tests.
//! Build the independent adapters once per suite, outside transport deadlines.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub fn binary(name: &str) -> &'static Path {
    static BINARIES: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    let binaries = BINARIES.get_or_init(|| {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/target-protocol/fake-adapter/Cargo.toml");
        // Share Cargo's cache and build lock across suites in the same profile.
        let test = std::env::current_exe().unwrap();
        let target = test
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("adapter-fixture");
        // Let rustup apply the checkout's toolchain override to every crate,
        // even when a test binary runs directly outside `cargo test`.
        let output = Command::new("cargo")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "build",
                "--bins",
                "--locked",
                "--offline",
                "--message-format=json-render-diagnostics",
                "--manifest-path",
            ])
            .arg(manifest)
            .arg("--target-dir")
            .arg(target)
            .output()
            .expect("run Cargo for the test adapter");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
            .filter_map(|message| {
                let executable = message["executable"].as_str()?;
                Some((
                    message["target"]["name"].as_str()?.to_owned(),
                    PathBuf::from(executable),
                ))
            })
            .collect()
    });
    binaries
        .get(name)
        .unwrap_or_else(|| panic!("missing test adapter {name}"))
}
