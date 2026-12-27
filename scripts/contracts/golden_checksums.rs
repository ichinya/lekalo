use crate::golden_catalog::{Case, Suite};
use crate::{files, logical, write_json, Gate, SUITE};
use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) fn sidecar(
    root: &Path,
    case: &Case,
    replacements: &BTreeMap<String, Vec<u8>>,
) -> Result<Value> {
    let directory = Path::new(&case.path)
        .parent()
        .ok_or("missing case directory")?;
    let mut digests = BTreeMap::new();
    for file in files(&root.join(directory))? {
        let path = logical(root, &file)?;
        let digest = match replacements.get(&path) {
            Some(bytes) => sha256(bytes),
            None => sha256(fs::read(file)?),
        };
        digests.insert(path, digest);
    }
    let inside_case = format!(
        "{}/",
        directory.to_str().ok_or("case directory is not UTF-8")?
    );
    for (name, bytes) in replacements {
        if name.starts_with(&inside_case) && !digests.contains_key(name) {
            digests.insert(name.clone(), sha256(bytes));
        }
    }
    let mut sorted: Vec<_> = digests.into_iter().collect();
    sorted.sort_by(|(left, _), (right, _)| left.split('/').cmp(right.split('/')));
    let rows: Vec<_> = sorted
        .into_iter()
        .map(|(path, digest)| json!({"path": path, "sha256": digest}))
        .collect();
    Ok(json!({"caseId": case.id, "revision": case.revision, "algorithm": "sha256", "files": rows}))
}

pub(super) fn write(root: &Path) -> Result<(bool, Value)> {
    let mut gate = Gate::new("golden-checksums");
    let suite = Suite::load(root)?;
    if !suite.errors.is_empty() {
        gate.errors = suite.errors;
        return Ok(gate.report(json!({})));
    }
    let checksums = root.join(SUITE).join("v1/checksums");
    let mut planned = Vec::new();
    let mut entries = 0;
    let replacements = BTreeMap::new();
    for case in &suite.cases {
        let document = sidecar(root, case, &replacements)?;
        entries += document["files"].as_array().unwrap().len();
        planned.push((checksums.join(format!("{}.json", case.id)), document));
    }
    for (path, document) in &planned {
        write_json(path, document)?;
    }
    Ok(gate.report(json!({"sidecars": planned.len(), "entries": entries})))
}
