use crate::golden_catalog::{rows, word, Suite, SCHEMA};
use crate::golden_run::{binary, stage_projects, validation, Validation};
use crate::{files, logical, write_json, Gate, SUITE};
use lekalo_contract_gates::{read_json_at, sha256, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

const LANES: &[&str] = &["cold-1", "cold-2", "warm-cache"];
const ROW_FIELDS: &[&str] = &[
    "caseId",
    "revision",
    "project",
    "status",
    "exit",
    "reasonCodes",
    "stdoutDigest",
    "stderrDigest",
];

fn failure(name: &str, errors: impl serde::Serialize) -> (bool, Value) {
    (false, json!({"ok": false, "gate": name, "errors": errors}))
}

pub(super) fn snapshot(root: &Path) -> Result<BTreeMap<String, String>> {
    files(&root.join(SUITE).join("v1"))?
        .into_iter()
        .map(|path| Ok((logical(root, &path)?, sha256(fs::read(path)?))))
        .collect()
}

fn label(row: &Value, key: &str) -> String {
    row.get(key)
        .map_or_else(|| "undefined".into(), Value::to_string)
}

fn pinned(row: &Value) -> Value {
    json!({
        "caseId": row["caseId"], "revision": row["revision"], "status": row["status"],
        "exit": row["exit"], "outputDigest": row["stdoutDigest"], "reasonCodes": row["reasonCodes"],
    })
}

pub(super) fn verify(root: &Path, write: bool) -> Result<(bool, Value)> {
    let name = if write {
        "golden-run-manifest"
    } else {
        "golden-determinism"
    };
    let mut gate = Gate::new(name);
    let suite = Suite::load(root)?;
    if !suite.errors.is_empty() {
        return Ok(failure(name, suite.errors));
    }
    let binary = binary(root)?;
    if !binary.is_file() {
        return Ok(failure(
            name,
            [json!({"reason": "binary-missing", "hint": "cargo build -p lekalo-cli --locked"})],
        ));
    }

    let before = if write {
        BTreeMap::new()
    } else {
        snapshot(root)?
    };
    let prefix = if write {
        "lekalo-golden-manifest-"
    } else {
        "lekalo-golden-det-"
    };
    let work = tempfile::Builder::new().prefix(prefix).tempdir()?;
    let directory = fs::canonicalize(work.path())?;
    let lanes = if write { &LANES[..2] } else { LANES };
    let mut captured = Vec::new();
    for &lane in lanes {
        let lane_root = directory.join(lane);
        fs::create_dir(&lane_root)?;
        let mut outcomes = Vec::new();
        for case in &suite.cases {
            let sandbox = lane_root.join(case.id.replace('.', "-"));
            let projects = stage_projects(root, case, &sandbox, None)?;
            let timeout = Duration::from_millis(
                case.descriptor["timeoutMs"]
                    .as_u64()
                    .unwrap_or(suite.timeout_ms),
            );
            let mut case_rows = Vec::new();
            for (role, project) in projects {
                let checked = validation(&binary, case, &role, &project, &sandbox, timeout)?;
                let Validation {
                    status,
                    exit,
                    reason_codes,
                    wanted,
                    passed,
                    stdout_digest,
                    stderr_digest,
                } = match checked {
                    Ok(value) => value,
                    Err(text) if write => {
                        return Ok(failure(
                            name,
                            [json!({
                                "reason": "unparseable-envelope", "caseId": case.id, "text": text,
                            })],
                        ))
                    }
                    Err(text) => {
                        case_rows = vec![json!({"caseId": case.id, "project": project,
                            "error": format!("unparseable: {text}")})];
                        break;
                    }
                };
                if write && !passed {
                    return Ok(failure(
                        name,
                        [json!({
                            "reason": "expectation-violation", "caseId": case.id, "project": project,
                            "got": {"status": status, "exit": exit, "reasonCodes": reason_codes},
                            "want": wanted,
                        })],
                    ));
                }
                case_rows.push(json!({
                    "caseId": case.id, "revision": case.revision, "project": project, "ok": passed,
                    "status": status, "exit": exit, "reasonCodes": reason_codes,
                    "stdoutDigest": stdout_digest, "stderrDigest": stderr_digest,
                }));
            }
            outcomes.extend(case_rows);
        }
        captured.push(outcomes);
    }
    if write {
        return author(root, name, lanes, &captured, suite.cases.len());
    }

    let reference = &captured[0];
    for (&lane, sample) in lanes.iter().zip(&captured) {
        if sample.len() != reference.len() {
            gate.errors.push(format!(
                "{lane}: row count {} != cold-1 {}",
                sample.len(),
                reference.len()
            ));
        }
        for (reference, sample) in reference.iter().zip(sample) {
            let project = format!(
                "{}/{}",
                word(&reference["caseId"]),
                word(&reference["project"])
            );
            for &key in ROW_FIELDS {
                if reference.get(key) != sample.get(key) {
                    gate.errors.push(format!(
                        "{lane}: {project}: {key} drift ({} vs {})",
                        label(reference, key),
                        label(sample, key)
                    ));
                }
            }
            if reference["ok"] != true || sample["ok"] != true {
                gate.errors
                    .push(format!("{lane}: {project}: expectation not met"));
            }
        }
    }
    if reference.is_empty() {
        gate.errors.push("no case rows executed".into());
    }
    let after = snapshot(root)?;
    for (path, digest) in &before {
        if after.get(path) != Some(digest) {
            gate.errors
                .push(format!("tracked fixture polluted: {path}"));
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            gate.errors
                .push(format!("untracked fixture appeared: {path}"));
        }
    }

    let manifest = format!("{SUITE}/v1/run-manifest.json");
    if root.join(&manifest).exists() {
        let committed = read_json_at(root, &manifest)?;
        let pinned = rows(&committed, "runs")
            .iter()
            .find(|row| row["lane"] == "cold-1")
            .map_or([].as_slice(), |run| rows(run, "outcomes"));
        if pinned.len() != reference.len() {
            gate.errors.push(format!(
                "committed manifest rows {} != executed {}",
                pinned.len(),
                reference.len()
            ));
        }
        for (index, (expected, observed)) in pinned.iter().zip(reference).enumerate() {
            if ["caseId", "revision", "status", "exit"]
                .into_iter()
                .any(|key| expected[key] != observed[key])
                || expected["outputDigest"] != observed["stdoutDigest"]
                || rows(expected, "reasonCodes") != rows(observed, "reasonCodes")
            {
                gate.errors.push(format!(
                    "committed manifest drift at row {index}: {}",
                    word(&expected["caseId"])
                ));
            }
        }
    } else {
        gate.errors
            .push("committed run-manifest.json missing under suite v1".into());
    }
    Ok(gate.report(json!({
        "lanes": lanes, "rows": reference.len(), "cases": suite.cases.len(),
        "manifestDigest": sha256(serde_json::to_string(reference)?),
    })))
}

fn author(
    root: &Path,
    name: &'static str,
    lanes: &[&str],
    captured: &[Vec<Value>],
    cases: usize,
) -> Result<(bool, Value)> {
    let first = &captured[0];
    let second = &captured[1];
    // Compare the exact row shape committed by this writer. Determinism
    // additionally compares the two output streams against its live lanes.
    for index in 0..first.len().max(second.len()) {
        let a = first.get(index);
        let b = second.get(index);
        let one = a.map_or(Value::Null, pinned);
        let two = b.map_or(Value::Null, pinned);
        if one != two {
            return Ok(failure(
                name,
                [json!({
                    "reason": "lane-divergence", "row": index, "cold1": one.to_string(), "cold2": two.to_string(),
                })],
            ));
        }
    }

    let runs: Vec<_> = lanes
        .iter()
        .zip(captured)
        .map(|(lane, outcomes)| {
            let outcomes: Vec<_> = outcomes.iter().map(pinned).collect();
            json!({"lane": lane, "rootPolicy": "independent-sandbox", "outcomes": outcomes})
        })
        .collect();
    let document = json!({
        "manifestId": "dev.lekalo.fixture-run-manifest", "fixtureSchema": SCHEMA,
        "startedAtPolicy": "deterministic-logical-lane",
        "platformPolicy": {"normalizePaths": "logical-repository-relative", "normalizeNewlines": "lf-only"},
        "runs": runs,
    });
    write_json(&root.join(SUITE).join("v1/run-manifest.json"), &document)?;
    Ok(Gate::new(name).report(json!({"cases": cases, "rows": first.len(), "lanes": lanes})))
}
