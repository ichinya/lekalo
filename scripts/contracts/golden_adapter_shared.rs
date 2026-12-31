use crate::{files, logical, Gate, SUITE};
use lekalo_contract_gates::{read_json_at, sha256, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const IR: &str = "tests/fixtures/adapter-conformance/inputs/ir-minimal.json";
const INVALID_IR: &str = "tests/fixtures/adapter-conformance/inputs/ir-invalid-refs.json";
const SOURCE_DIRECTORY: &str = "crates/lekalo-core/src/adapter_conformance";

fn include_path(literal: &str) -> Result<PathBuf> {
    let mut stack = PathBuf::from(SOURCE_DIRECTORY);
    for part in literal.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if !stack.pop() {
                    return Err(format!("include_str! escaped the repository: {literal}").into());
                }
            }
            name if !name.contains(['\\', ':']) => stack.push(name),
            _ => return Err(format!("non-portable include_str! path: {literal}").into()),
        }
    }
    Ok(stack)
}

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let mut gate = Gate::new("golden-adapter-shared");
    let catalog = read_json_at(root, &format!("{SUITE}/v1/catalog.json"))?;
    let evidence = catalog["importedEvidence"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let wanted = [
        (IR, "shared compiled IR"),
        (
            "tests/fixtures/adapter-conformance/inputs/scenario-txn-concurrency.json",
            "shared scenario IR",
        ),
        (
            "tests/fixtures/orchestration/project",
            "shared planner scenario corpus",
        ),
        (
            "tests/fixtures/trace/golden/planner.trace.json",
            "canonical trace golden",
        ),
    ];
    for (path, description) in wanted {
        if !evidence.iter().any(|row| row["path"] == path) {
            gate.errors.push(format!(
                "catalog-missing-shared-evidence: {path} ({description})"
            ));
        }
        if !root.join(path).exists() {
            gate.errors.push(format!("shared-evidence-missing: {path}"));
        }
    }

    let fixture = fs::read_to_string(root.join(SOURCE_DIRECTORY).join("fixture.rs"))?;
    let include = Regex::new(r#"include_str!\(\s*"([^"]+)"\s*\)"#)?;
    let mut includes = BTreeSet::new();
    let mut include_count = 0;
    for capture in include.captures_iter(&fixture) {
        include_count += 1;
        let path = root.join(include_path(&capture[1])?);
        let relative = logical(root, &path)?;
        if !path.exists() {
            gate.errors
                .push(format!("fixture-rs-include-missing: {relative}"));
        }
        includes.insert(relative);
    }
    if include_count == 0 {
        gate.errors.push("fixture-rs: no include_str! found".into());
    }
    for path in [IR, INVALID_IR] {
        if !includes.contains(path) {
            gate.errors.push(format!("fixture-rs-not-shared: {path}"));
        }
    }

    let shared = fs::read(root.join(IR))?;
    let digest = sha256(&shared);
    let registered = [
        IR,
        "tests/fixtures/graph/planner/ir.golden.json",
        "tests/fixtures/ir/valid-full-kinds/ir.golden.json",
    ];
    let mut found_source = false;
    for path in files(&root.join("tests/fixtures"))? {
        if path.extension().is_none_or(|value| value != "json") {
            continue;
        }
        if fs::metadata(&path)?.len() != shared.len() as u64 || fs::read(&path)? != shared {
            continue;
        }
        let relative = logical(root, &path)?;
        found_source |= relative == IR;
        if !registered.contains(&relative.as_str()) {
            gate.errors
                .push(format!("unregistered-shared-ir-copy: {relative}"));
        }
    }
    if !found_source {
        gate.errors
            .push("shared-ir-source-missing-from-copies".into());
    }

    let ir: Value = serde_json::from_slice(&shared)?;
    if ir["contract"] != "dev.lekalo.ir@0.2.16" {
        gate.errors.push(format!(
            "shared-ir-contract: {}",
            ir["contract"].as_str().unwrap_or("undefined")
        ));
    }
    let definitions = ir["definitions"].as_array().map_or(0, Vec::len);
    if definitions < 10 {
        gate.errors
            .push(format!("shared-ir-too-small: {definitions} definitions"));
    }
    Ok(gate.report(json!({
        "sharedEvidence": wanted.len(), "fixtureRsIncludes": include_count,
        "sharedIrDigest": digest, "sharedIrDefinitions": definitions,
    })))
}
