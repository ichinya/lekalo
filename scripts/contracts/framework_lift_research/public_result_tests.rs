use super::*;
use std::fs;

#[test]
fn the_published_rows_preserve_subsets_all_attempts_and_the_incomplete_native_pass() {
    let source = include_str!("../../research/results/2026-10-26-read-once.json");
    let report: Value = serde_json::from_str(source).unwrap();
    let rows = array(&report, "rows").unwrap();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows.iter().filter(|row| row["complete"] == true).count(), 7);
    assert_eq!(
        rows.iter().filter(|row| row["nativePass"] == true).count(),
        8
    );
    assert_eq!(
        rows.iter().find(|row| row["complete"] == false).unwrap()["id"],
        "devin-swe2-high-b1"
    );
    for row in rows {
        assert_eq!(
            count(&row["total"]).unwrap(),
            count(&row["input"]).unwrap() + count(&row["output"]).unwrap()
        );
        assert!(count(&row["cachedInput"]).unwrap() <= count(&row["input"]).unwrap());
        assert_eq!(
            count(&row["uncachedInput"]).unwrap(),
            count(&row["input"]).unwrap() - count(&row["cachedInput"]).unwrap()
        );
        assert_eq!(row["holdoutPassed"], 20);
        assert_eq!(row["holdoutTotal"], 20);
    }
    for key in COUNTS {
        assert_eq!(
            sum(rows, key).unwrap(),
            count(&report["totals"][key]).unwrap()
        );
    }
    assert_eq!(report["totals"]["total"], 1648102);
    assert_eq!(report["totals"]["cost"]["state"], "unknown");
    assert_eq!(report["admission"]["recordArm"], "NOTRUN");
    assert_eq!(report["admission"]["compare"], "NOTRUN");
    assert!(
        !Regex::new(r"(?i)C:\\|C:/Users|@example|api[_-]?key|access[_-]?token|account[_-]?id")
            .unwrap()
            .is_match(source)
    );
}

#[test]
fn manifest_pin_and_file_integrity_precede_public_disclosure() {
    use crate::archive::raw_sha;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let manifest = root.join("SHA256-MANIFEST.json");
    fs::write(&manifest, "{}").unwrap();
    let refused = |pin: &str, reason: &str| {
        let output = temp.path().join("refused.json");
        assert!(crate::public(root, pin, Some(&output))
            .unwrap_err()
            .to_string()
            .contains(reason));
        assert!(!output.exists());
    };
    refused("0", "explicit manifest digest required");
    refused(&"0".repeat(64), "manifest drift");

    let verify = |file: &str, bytes: &[u8], reason: &str| {
        let manifest_bytes = json!({"algorithm": "sha256", "files": [
            {"path": file, "sha256": raw_sha(bytes), "bytes": bytes.len()}
        ]})
        .to_string();
        fs::write(&manifest, &manifest_bytes).unwrap();
        refused(&raw_sha(manifest_bytes), reason);
    };
    verify("../outside", b"", "unsafe archive path");
    fs::write(root.join("receipt.json"), "changed").unwrap();
    verify("receipt.json", b"initial", "archive content drift");
}

#[test]
fn importer_refuses_frozen_sources_and_output_aliases_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    let alias = root.join("alias");
    fs::create_dir(&source).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&alias)
            .arg(&source)
            .output()
            .unwrap();
        assert!(made.status.success());
    }
    for output in [source.join("new-import"), alias.join("nested/new-import")] {
        assert!(crate::import::run(&source, &"0".repeat(64), &output)
            .unwrap_err()
            .to_string()
            .contains("outside evidence archives"));
    }
    assert_eq!(fs::read_dir(&source).unwrap().count(), 0);
    let manifest = source.join("SHA256-MANIFEST.json");
    let out = root.join("output");
    fs::write(&manifest, "{}").unwrap();
    assert!(crate::import::run(&source, &"0".repeat(64), &out)
        .unwrap_err()
        .to_string()
        .contains("manifest drift"));
    assert_eq!(fs::read_to_string(manifest).unwrap(), "{}");
    assert!(!out.exists());
}
