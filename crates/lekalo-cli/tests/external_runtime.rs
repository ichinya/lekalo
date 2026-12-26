//! Keep the platform launch diagnostics and provisioned adapter integrations
//! in cli_suite. Native package and wire checks live in external_protocol.
use std::path::Path;
use std::process::Command;

#[test]
fn unknown_external_runtimes_and_portable_contracts() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("node")
        .args(["--test", "scripts/test-external-runtime.mjs"])
        .current_dir(workspace)
        .env("LEKALO_BIN", env!("CARGO_BIN_EXE_lekalo"))
        .output()
        .expect("Node and Git are required by the runtime protocol acceptance tests");
    assert!(
        output.status.success(),
        "runtime acceptance failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
