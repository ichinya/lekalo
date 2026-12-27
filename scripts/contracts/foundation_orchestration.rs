use lekalo_contract_gates::{Contracts, Result, SchemaResource};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const CONTRACT: &str = "orchestration-report";
const FIXTURES: &str = "tests/fixtures/orchestration";
const IDENTITY: &str = "dev.lekalo.orchestration-report@0.2.16";
const REQUIRED: &[&str] = &[
    "generate.dry-run.golden.json",
    "generate.apply.golden.json",
    "verify.full.golden.json",
];

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().unwrap()
}

fn word(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn ordered(values: &[impl Ord]) -> bool {
    values.windows(2).all(|pair| pair[0] <= pair[1])
}

fn generation(document: &Value, errors: &mut Vec<String>) {
    let targets = rows(document, "targets");
    let names: Vec<_> = targets
        .iter()
        .map(|target| word(&target["target"]))
        .collect();
    if !ordered(&names) {
        errors.push("targets are not sorted by id".into());
    }
    if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
        errors.push("duplicate target ids".into());
    }
    let counts = &document["counts"];
    if counts["targets"] != targets.len() {
        errors.push("counts.targets disagrees with the target rows".into());
    }
    if ["planned", "applied", "failed"].into_iter().any(|state| {
        counts[state]
            != targets
                .iter()
                .filter(|target| target["state"] == state)
                .count()
    }) {
        errors.push("target counts disagree with the target states".into());
    }
    for target in targets {
        let id = word(&target["target"]);
        let writes = rows(target, "writes");
        let keys: Vec<_> = writes
            .iter()
            .map(|write| format!("{} {}", word(&write["path"]), word(&write["action"])))
            .collect();
        if !ordered(&keys) {
            errors.push(format!("{id}: writes are not in canonical order"));
        }
        for write in writes {
            let action = word(&write["action"]);
            if action == "delete" && !write["sha256"].is_null() {
                errors.push(format!("{id}: a deletion carries a content digest"));
            }
            if action != "delete" && write["sha256"].is_null() {
                errors.push(format!("{id}: {action} without a content digest"));
            }
        }
        let state = word(&target["state"]);
        if state == "failed" && !writes.is_empty() {
            errors.push(format!("{id}: a failed target lists writes"));
        }
        if state != "failed" && target["planId"].is_null() {
            errors.push(format!("{id}: a planned/applied target without a plan id"));
        }
        if state == "applied" && target["manifestDigest"].is_null() {
            errors.push(format!("{id}: an applied target without a manifest digest"));
        }
        if state != "applied" && !target["manifestDigest"].is_null() {
            errors.push(format!(
                "{id}: a non-applied target carries a manifest digest"
            ));
        }
    }
    if document["verdict"] == "ready" && counts["failed"].as_u64().unwrap() > 0 {
        errors.push("a ready verdict with failed targets".into());
    }
}

fn verification(document: &Value, errors: &mut Vec<String>) {
    let components = rows(document, "components");
    let ids: Vec<_> = components
        .iter()
        .map(|component| word(&component["id"]))
        .collect();
    if !ordered(&ids) {
        errors.push("components are not sorted by id".into());
    }
    let unique: BTreeSet<_> = ids.iter().copied().collect();
    if unique.len() != ids.len() {
        errors.push("duplicate component ids".into());
    }
    for (component, id) in components.iter().zip(ids) {
        let state = word(&component["state"]);
        if !matches!(state, "pass" | "absent") && component["reasonCode"].is_null() {
            errors.push(format!("{id}: non-pass without a reason code"));
        }
        if state == "pass" && !component["reasonCode"].is_null() {
            errors.push(format!("{id}: pass carries a reason code"));
        }
        if matches!(id, "scenarios.execution" | "native.gates")
            && (state != "unsupported" || component["required"] == true)
        {
            errors.push(format!("{id}: the declared absence must stay optional"));
        }
        if id == "model.validation" && component["severityCounts"].is_null() {
            errors.push("model.validation without severity counts".into());
        }
        if id == "artifact.drift" && component["verdictCounts"].is_null() {
            errors.push("artifact.drift without drift counts".into());
        }
        if id.starts_with("adapter.") && component["findings"].is_null() {
            errors.push(format!("{id}: adapter components report findings"));
        }
    }
    for required in ["model.validation", "artifact.drift"] {
        if !unique.contains(required) {
            errors.push(format!("missing the required {required} component"));
        }
    }
    let verdict = if components
        .iter()
        .any(|component| component["state"] == "fail")
    {
        "blocked"
    } else if components.iter().any(|component| {
        component["state"] == "degraded"
            || (component["required"] == true
                && matches!(word(&component["state"]), "unsupported" | "absent"))
    }) {
        "degraded"
    } else {
        "ready"
    };
    if document["verdict"] != verdict {
        errors.push(format!(
            "verdict {} != derived {verdict}",
            word(&document["verdict"])
        ));
    }
}

fn invariants(document: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    if document["identity"] != IDENTITY {
        errors.push("wrong contract identity".into());
    }
    match document["operation"].as_str() {
        Some("generate") => generation(document, &mut errors),
        Some("verify") => verification(document, &mut errors),
        _ => {}
    }
    errors
}

fn filenames(path: &Path) -> Result<Vec<String>> {
    let mut names = fs::read_dir(path)?
        .map(|entry| {
            Ok(entry?
                .file_name()
                .into_string()
                .map_err(|_| "non-UTF-8 fixture name")?)
        })
        .collect::<Result<Vec<_>>>()?;
    names.sort_unstable();
    Ok(names)
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let schemas = Contracts::compile(vec![SchemaResource::read(
        root,
        CONTRACT,
        "orchestration-report.schema.v0.2.16.json",
        None,
    )?])?;
    let directory = root.join(FIXTURES);
    let golden = filenames(&directory)?;
    let invalid_dir = directory.join("invalid");
    let invalid = filenames(&invalid_dir)?;
    let mut failures = Vec::new();
    let mut fail =
        |name: &str, reason: Value| failures.push(json!({"name": name, "reason": reason}));
    let mut goldens = 0;
    for name in golden.iter().filter(|name| name.ends_with(".json")) {
        goldens += 1;
        let label = format!("golden:{name}");
        let bytes = fs::read(directory.join(name))?;
        let document = match serde_json::from_slice::<Value>(&bytes) {
            Ok(document) => document,
            Err(error) => {
                fail(&label, json!(format!("invalid JSON: {error}")));
                continue;
            }
        };
        if schemas.validate(CONTRACT, &document).is_err() {
            fail(&label, schemas.rejection_details(CONTRACT, &document)?);
            continue;
        }
        for error in invariants(&document) {
            fail(&label, json!(error));
        }
    }
    for &file in REQUIRED {
        if !golden.iter().any(|name| name == file) {
            fail("coverage", json!(format!("{file} must be pinned")));
        }
    }
    for name in &invalid {
        let label = format!("invalid:{name}");
        let bytes = fs::read(invalid_dir.join(name))?;
        let document = match serde_json::from_slice::<Value>(&bytes) {
            Ok(document) => document,
            Err(error) => {
                fail(
                    &label,
                    json!(format!("fixture itself is not JSON: {error}")),
                );
                continue;
            }
        };
        if schemas.validate(CONTRACT, &document).is_ok() && invariants(&document).is_empty() {
            fail(
                &label,
                json!("the vector unexpectedly satisfies the closed wire"),
            );
        }
    }
    if goldens < 3 {
        fail(
            "coverage",
            json!("the three golden receipts must be pinned"),
        );
    }
    if invalid.is_empty() {
        fail("coverage", json!("no invalid vectors were checked"));
    }
    if !failures.is_empty() {
        return Err(
            serde_json::to_string_pretty(&json!({"ok": false, "failures": failures}))?.into(),
        );
    }
    Ok(json!({
        "ok": true, "checked": "orchestration-contracts-v1", "goldens": goldens, "invalid": invalid.len(),
    }))
}
