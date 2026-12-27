use crate::golden_catalog::Suite;
use crate::{files, logical, write_json, Gate, SUITE};
use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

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
    for case in &suite.cases {
        let directory = Path::new(&case.path)
            .parent()
            .ok_or("missing case directory")?;
        let rows = files(&root.join(directory))?
            .into_iter()
            .map(|file| {
                Ok(json!({"path": logical(root, &file)?, "sha256": sha256(fs::read(file)?)}))
            })
            .collect::<Result<Vec<_>>>()?;
        entries += rows.len();
        let data = json!({"caseId": case.id, "revision": case.revision, "algorithm": "sha256", "files": rows});
        planned.push((checksums.join(format!("{}.json", case.id)), data));
    }
    for (path, document) in &planned {
        write_json(path, document)?;
    }
    Ok(gate.report(json!({"sidecars": planned.len(), "entries": entries})))
}
