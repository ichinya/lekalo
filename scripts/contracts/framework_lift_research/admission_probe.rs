use super::archive::{fresh_output, write_new};
use super::canonical::{digest, document};
use super::public_result::require;
use lekalo_contract_gates::{capture, checkout_binary, read_json, sha256, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

const CASES: &[(&str, &[&str])] = &[
    ("known-fixture-control", &[]),
    (
        "unknown-temperatureMicros",
        &["profile", "sampling", "temperatureMicros"],
    ),
    ("unknown-topPMicros", &["profile", "sampling", "topPMicros"]),
    (
        "unknown-maxOutputTokens",
        &["profile", "sampling", "maxOutputTokens"],
    ),
    ("unknown-pricing", &["profile", "pricing"]),
    ("unbounded-tokens", &["profile", "limits", "maxTokens"]),
];

pub(super) fn run(output: Option<&Path>) -> Result<Value> {
    let output = output.map(|path| fresh_output(path, &[])).transpose()?;
    let binary = checkout_binary()?;
    let template = read_json("tests/fixtures/framework-lift-campaign/golden/scheduled.json")?;
    let temporary = tempfile::tempdir()?;
    let mut rows = Vec::new();
    for (name, path) in CASES {
        let control = path.is_empty();
        let mut campaign = template.clone();
        let approval = campaign
            .as_object_mut()
            .ok_or("invalid probe fixture")?
            .shift_remove("approval")
            .ok_or("missing fixture approval")?;
        if !control {
            let modified = path.iter().try_fold(&mut campaign, |value, field| {
                value.get_mut(field).ok_or("missing fixture input")
            })?;
            *modified = if *name == "unbounded-tokens" {
                Value::Null
            } else {
                json!({"state": "unknown"})
            };
        }
        let content_digest = digest(&campaign);
        campaign["approval"] = approval;
        campaign["approval"]["contentDigest"] = json!(content_digest);
        let input = temporary.path().join(format!("{name}.json"));
        write_new(&input, document(&campaign).as_bytes())?;
        let completed = capture(
            Command::new(&binary)
                .args([
                    "--json",
                    "evaluation",
                    "validate",
                    "--family",
                    "campaign",
                    "--input",
                ])
                .arg(input),
            2 * 1024 * 1024,
        )?;
        let response: Value = serde_json::from_slice(if completed.stdout.is_empty() {
            &completed.stderr
        } else {
            &completed.stdout
        })?;
        let expected = i32::from(!control);
        require(
            completed.status.code() == Some(expected),
            "unexpected contract admission",
        )?;
        let diagnostics = response["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|diagnostic| {
                let mut projected = json!({"id": diagnostic["id"]});
                if let Some(detail) = diagnostic["data"].get("detail") {
                    projected["detail"] = detail.clone();
                }
                projected
            })
            .collect::<Vec<_>>();
        require(
            control
                || diagnostics.iter().any(|diagnostic| {
                    diagnostic["id"] == "evaluation.protocol-invalid"
                        && diagnostic["detail"] == "closed-contract"
                }),
            "campaign did not report a closed-contract diagnostic",
        )?;
        rows.push(json!({"name": name, "exit": expected, "diagnostics": diagnostics}));
    }
    let report = json!({
        "format": "lekalo-167-admission-probe/1",
        "kind": "synthetic-contract-probes-not-empirical-results",
        "contract": "0.6.4",
        "actualRecordArm": "NOTRUN",
        "actualCompare": "NOTRUN",
        "binarySha256": &sha256(fs::read(binary)?)[7..],
        "rows": rows,
    });
    if let Some(output) = output {
        let bytes = serde_json::to_string_pretty(&report)? + "\n";
        write_new(&output, bytes.as_bytes())?;
    }
    Ok(report)
}
