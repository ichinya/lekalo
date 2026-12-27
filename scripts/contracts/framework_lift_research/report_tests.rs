use super::*;
use std::fs;

fn published(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../research/results")
        .join(name);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn compare_study(version: &str, observed: &Value, admission: &Value, report: &Value) {
    let recipe_bytes = recipe(version).unwrap();
    let recipe: Value = serde_json::from_str(recipe_bytes).unwrap();
    let comparisons = paired_statistics(
        array(observed, "rows").unwrap(),
        array(observed, "profiles").unwrap(),
    )
    .unwrap();
    assert_eq!(report["rows"], observed["rows"]);
    assert_eq!(report["totals"], observed["totals"]);
    assert_eq!(report["comparisons"], comparisons);
    assert_eq!(
        report["totals"]["strictSuccesses"],
        admission["parity"]["strictSuccesses"]
    );
    assert_eq!(
        report["totals"]["total"],
        admission["parity"]["totalTokens"]
    );
    let admitted = array(admission, "profiles").unwrap().iter().map(|row| json!({
        "profile": row["profile"], "resultDigest": row["resultDigest"], "evidenceStatus": row["evidenceStatus"],
    })).collect::<Vec<_>>();
    assert_eq!(report["sources"]["admissionResults"], json!(admitted));
    assert_eq!(report["recipe"]["sha256"], raw_sha(recipe_bytes));
    let campaign = allowed(
        &recipe,
        text(&report["sources"], "originalManifestSha256").unwrap(),
        text(&report["sources"], "admissionManifestSha256").unwrap(),
    )
    .unwrap();
    assert_eq!(campaign["id"], report["campaign"]);
    assert_eq!(
        campaign["campaignSha256"],
        report["sources"]["campaignSha256"]
    );
    let spec: Value = serde_json::from_str(SPEC).unwrap();
    assert_eq!(report["interpretation"], spec[version]["interpretation"]);
    let forbidden =
        Regex::new(r"(?i)C:\\|C:/Users|account[_-]?id|access[_-]?token|api[_-]?key").unwrap();
    assert!(!forbidden.is_match(&report.to_string()));
}

#[test]
fn original_report_keeps_the_incomplete_attempt_and_exact_paired_changes() {
    let observed = published("2026-10-26-read-once.json");
    let admission = published("2026-10-26-admission-v11.json");
    let report = published("2026-10-27-public-fixture-research.json");
    compare_study("1", &observed, &admission, &report);
    assert_eq!(observed["admission"]["recordArm"], "NOTRUN");
    assert_eq!(
        report["evidence"],
        "empirical-local-receipts-recorded-unverified"
    );
    let statistics = &report["comparisons"];
    assert_eq!(statistics[0]["pairs"], 2);
    assert_eq!(statistics[0]["successes"], json!({"A": 2, "B": 1}));
    let devin = &statistics[0]["metrics"];
    assert_eq!(devin["total"]["sums"], json!({"A": 399062, "B": 467113}));
    assert_eq!(
        devin["total"]["relativeChangeBvsA"],
        rational(68051, 399062)
    );
    assert_eq!(
        devin["total"]["pairedDeltas"],
        json!([
            {"repetition": 1, "BminusA": 24251}, {"repetition": 2, "BminusA": 43800}
        ])
    );
    assert_eq!(
        devin["uncachedInput"]["relativeChangeBvsA"],
        rational(-4273, 6901)
    );
    assert_eq!(
        statistics[1]["metrics"]["total"]["sums"],
        json!({"A": 339221, "B": 442706})
    );
    assert_eq!(report["limitations"], observed["limitations"]);

    let profiles = array(&observed, "profiles").unwrap();
    let mut broken = array(&observed, "rows").unwrap().to_vec();
    broken.push(broken[0].clone());
    assert!(paired_statistics(&broken, profiles)
        .unwrap_err()
        .to_string()
        .contains("one scheduled A"));
    broken.pop();
    broken[0]["state"] = json!("not-run");
    assert!(paired_statistics(&broken, profiles)
        .unwrap_err()
        .to_string()
        .contains("unattempted"));
}

#[test]
fn compact_report_keeps_native_failures_and_measured_instruction_reads() {
    let report = published("2026-10-27-compact-context-research.json");
    let admission = published("2026-10-27-compact-admission-v11.json");
    compare_study("2", &report, &admission, &report);
    assert_eq!(report["format"], "lekalo-public-fixture-research/2");
    assert_eq!(
        report["evidence"],
        "empirical-local-receipts-recorded-unverified"
    );
    assert_eq!(report["totals"]["attempted"], 8);
    assert_eq!(report["totals"]["completed"], 8);
    assert_eq!(report["totals"]["strictSuccesses"], 6);
    assert_eq!(report["totals"]["total"], 1839202);
    assert_eq!(report["totals"]["cost"]["state"], "unknown");
    assert_eq!(admission["recordedArms"], 8);
    assert_eq!(
        report["comparisons"][0]["successes"],
        json!({"A": 2, "B": 2})
    );
    assert_eq!(
        report["comparisons"][1]["successes"],
        json!({"A": 1, "B": 1})
    );
    assert_eq!(
        report["limitations"],
        serde_json::from_str::<Value>(SPEC).unwrap()["2"]["limitations"]
    );
    let observations = array(&report, "workflowObservations").unwrap();
    let mut failed = Vec::new();
    for row in array(&report, "rows").unwrap() {
        let id = text(row, "id").unwrap();
        assert_eq!(
            count(&row["input"]).unwrap() + count(&row["output"]).unwrap(),
            count(&row["total"]).unwrap()
        );
        assert!(count(&row["cachedInput"]).unwrap() <= count(&row["input"]).unwrap());
        let observation = observations
            .iter()
            .find(|observation| observation["id"] == id)
            .unwrap();
        assert_eq!(
            observation["providerReceiptSha256"],
            row["completionEvidence"]["provider"]
        );
        assert_eq!(observation["unverifiedSemanticMarkers"], 0);
        assert_eq!(observation["unexplainedMarkedSourceRepeats"], 0);
        if row["success"] == false {
            failed.push((id, count(&row["holdoutPassed"]).unwrap()));
        }
        if id == "codex-gpt6-luna-medium-a2" {
            assert_eq!(
                row["reasoningOutput"],
                json!({"state": "known", "value": 0})
            );
        }
        if id == "codex-gpt6-luna-medium-b2" {
            assert_eq!(
                observation["failedHoldoutAssertions"],
                json!(["update-undefined-preserves"])
            );
        }
    }
    assert_eq!(
        failed,
        [
            ("codex-gpt6-luna-medium-b2", 19),
            ("codex-gpt6-luna-medium-a2", 17)
        ]
    );
    let instructions = observations
        .iter()
        .filter(|row| row["fullInstructionReadDetected"] == true)
        .map(|row| text(row, "id").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(instructions, ["devin-swe2-high-b1", "devin-swe2-high-b2"]);
}

#[test]
fn only_caller_pins_in_the_reviewed_recipe_can_publish() {
    let missing = Path::new("missing");
    for (version, reason) in [
        ("1", "not in the reviewed public-fixture allowlist"),
        ("2", "not in the reviewed public-fixture allowlist"),
        ("../private", "unsupported research recipe version"),
    ] {
        let error = publish(
            missing,
            &"0".repeat(64),
            missing,
            &"1".repeat(64),
            missing,
            version,
        )
        .unwrap_err();
        assert!(error.to_string().contains(reason));
    }
}

#[test]
fn destination_is_fresh_and_physically_outside_the_archive() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("archive");
    let alias = temp.path().join("alias");
    fs::create_dir(&archive).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&archive, &alias).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&alias)
            .arg(&archive)
            .output()
            .unwrap();
        assert!(made.status.success());
    }
    for output in [archive.join("new.json"), alias.join("new-dir/report.json")] {
        assert!(fresh_output(&output, &[&archive])
            .unwrap_err()
            .to_string()
            .contains("outside evidence archives"));
    }
    let existing = temp.path().join("existing.json");
    fs::write(&existing, "preserve").unwrap();
    assert!(fresh_output(&existing, &[&archive])
        .unwrap_err()
        .to_string()
        .contains("must be new"));
    fresh_output(&temp.path().join("report.json"), &[&archive]).unwrap();
    assert_eq!(fs::read_dir(archive).unwrap().count(), 0);
    assert_eq!(fs::read_to_string(existing).unwrap(), "preserve");
}

#[test]
fn exposure_verifies_signed_bytes_and_distinguishes_usage_units() {
    let body = "no-policies\n";
    let marker = format!(
        "@@semantic-content {}\r\n",
        json!({"bytes": body.len(), "digest": raw_sha(body)})
    );
    let observations = [
        format!("{marker}{}", body.replace('\n', "\r\n")),
        "# Work with Lekalo in this project\nRead source once per version and needed range\n"
            .into(),
        "confined src/**/*.ts path required".into(),
    ];
    let result = exposure_summary(&observations, &[20, 100], "devin-agent-step").unwrap();
    assert_eq!(
        result,
        json!({
            "usageUnitKind": "devin-agent-step", "usageUnitCount": 2,
            "largestUsageUnitOutputTokens": {"state": "known", "value": 100},
            "fullInstructionReadDetected": true, "confinedReaderRefusals": 1,
            "semanticBytesLowerBound": 12, "unverifiedSemanticMarkers": 0,
        })
    );
    let broken = exposure_summary(
        &[format!("{marker}truncated")],
        &[],
        "codex-turn-completed-aggregate",
    )
    .unwrap();
    assert_eq!(broken["semanticBytesLowerBound"], 0);
    assert_eq!(broken["unverifiedSemanticMarkers"], 1);
    assert_eq!(broken["largestUsageUnitOutputTokens"]["state"], "unknown");
    assert_eq!(broken["fullInstructionReadDetected"], false);
}
