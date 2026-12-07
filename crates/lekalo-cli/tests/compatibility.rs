//! Issue #9 CLI regression: `lekalo compatibility` projects the embedded
//! registry deterministically in human and JSON renderings.

use std::path::Path;
use std::process::{Command, Output};

/// The versioning fixture root holding the golden projection.
const GOLDEN: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/versioning/compatibility.product-1.3.1.golden.json"
);

fn lekalo(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .args(args)
        .output()
        .expect("run the real lekalo binary")
}

fn assert_exit(output: &Output, expected: i32) {
    assert_eq!(output.status.code(), Some(expected), "{output:?}");
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn json_projection_is_byte_identical_to_the_golden_in_both_flag_orders() {
    let golden = std::fs::read_to_string(Path::new(GOLDEN)).expect("golden fixture");
    for args in [
        vec!["--json", "compatibility"],
        vec!["compatibility", "--json"],
    ] {
        let output = lekalo(&args);
        assert_exit(&output, 0);
        assert!(output.stderr.is_empty());
        assert_eq!(
            stdout_text(&output),
            golden,
            "registry projection is golden"
        );
        assert!(golden.ends_with('\n'));
        assert!(!golden.contains("\r"));
    }
}

#[test]
fn human_projection_is_one_stable_line() {
    let output = lekalo(&["compatibility"]);
    assert_exit(&output, 0);
    assert!(output.stderr.is_empty());
    assert_eq!(
        stdout_text(&output),
        "compatibility: model current 0.8.0 (0.2.16..0.8.0), ir current 0.8.0, \
         protocol current 0.3.2\n"
    );
}

#[test]
fn the_projection_reports_exactly_the_three_families_in_order() {
    let output = lekalo(&["compatibility", "--json"]);
    assert_exit(&output, 0);
    let value: serde_json::Value =
        serde_json::from_str(stdout_text(&output).trim()).expect("envelope parses");
    assert_eq!(value["status"], "valid");
    assert_eq!(value["registryVersion"], "1.3.1");
    let families = value["families"].as_array().expect("families array");
    assert_eq!(families.len(), 3);
    assert_eq!(families[0]["family"], "model");
    assert_eq!(families[0]["current"], "0.8.0");
    assert_eq!(families[0]["min"], "0.2.16");
    assert_eq!(families[0]["max"], "0.8.0");
    assert_eq!(families[0]["versions"][0]["state"], "supported");
    assert_eq!(families[1]["family"], "ir");
    assert_eq!(families[1]["current"], "0.8.0");
    assert_eq!(families[2]["family"], "protocol");
    assert_eq!(families[2]["current"], "0.3.2");
    assert_eq!(families[2]["versions"].as_array().map(Vec::len), Some(10));
    assert_eq!(families[2]["versions"][0]["version"], "0.3.2");
    assert_eq!(families[2]["versions"][1]["version"], "0.6.4");
    assert_eq!(families[2]["versions"][2]["version"], "0.8.0");
    assert_eq!(families[2]["versions"][3]["version"], "0.9.0");
    assert_eq!(families[2]["versions"][4]["version"], "0.9.1");
    assert_eq!(families[2]["versions"][5]["version"], "1.1.0");
    assert_eq!(families[2]["versions"][6]["version"], "1.2.0");
    assert_eq!(families[2]["versions"][7]["version"], "1.3.0");
    assert_eq!(families[2]["versions"][8]["version"], "1.3.1");
    assert_eq!(families[2]["versions"][9]["version"], "1.4.0");
}
