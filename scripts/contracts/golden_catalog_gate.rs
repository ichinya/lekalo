use crate::golden_catalog::{path, rows, word, REGISTRY, REGISTRY_ID, SCHEMA};
use crate::{files, logical, Gate, SUITE};
use lekalo_contract_gates::{
    read_json_at, separate_pattern_assertions, sha256, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const V1: &str = "tests/fixtures/suite/v1";
const COVERAGE: &str = "tests/fixtures/suite/v1/coverage/diagnostic-rules.json";
const MANIFEST: &str = "tests/fixtures/suite/v1/run-manifest.json";
const CHECKSUMS: &str = "tests/fixtures/suite/v1/checksums";

pub(super) fn suite_resource<'a>(
    root: &Path,
    name: &'a str,
    file: &str,
) -> Result<SchemaResource<'a>> {
    let mut document = read_json_at(root, &format!("{SUITE}/schema/{file}"))?;
    separate_pattern_assertions(
        &mut document,
        &[(
            r"^(?!.*(^|/)\.\./)(?!^/)[A-Za-z0-9._][A-Za-z0-9._/ -]*$",
            r"^[A-Za-z0-9._][A-Za-z0-9._/ -]*$",
            r"(?:^|/)\.\./",
        )],
    );
    Ok(SchemaResource {
        name,
        uri: format!("https://dev.lekalo/suite/{file}"),
        fragment: "",
        document,
    })
}

fn schemas(root: &Path) -> Result<Contracts> {
    let resources = [
        ("catalog", "catalog.schema.v1.0.0.json"),
        ("fixture", "fixture.schema.v1.0.0.json"),
        ("coverage", "coverage.schema.v0.6.4.json"),
        ("run-manifest", "run-manifest.schema.v1.0.0.json"),
    ]
    .into_iter()
    .map(|(name, file)| suite_resource(root, name, file))
    .collect::<Result<_>>()?;
    Contracts::compile(resources)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn descriptor_checks(
    root: &Path,
    gate: &mut Gate,
    schemas: &Contracts,
    catalog: &Value,
) -> Result<BTreeSet<String>> {
    use crate::golden_catalog::{RECIPES, RUNNERS};
    let entries = rows(catalog, "cases");
    let mut seen = BTreeSet::new();
    let mut declared = BTreeSet::new();
    for entry in entries {
        let id = word(&entry["caseId"]);
        let label = format!("case {id}");
        if !seen.insert(id) {
            gate.errors.push(format!("{label}: duplicate id"));
            continue;
        }
        let descriptor =
            path(&entry["descriptor"], &label).and_then(|path| read_json_at(root, &path));
        let descriptor = match descriptor {
            Ok(document) => document,
            Err(error) => {
                gate.errors
                    .push(format!("{label}: descriptor unreadable: {error}"));
                continue;
            }
        };
        if let Err(error) = schemas.validate("fixture", &descriptor) {
            gate.errors
                .push(format!("{label}: descriptor schema: {error}"));
            continue;
        }
        for (admitted, message) in [
            (descriptor["fixtureSchema"] == SCHEMA, "fixtureSchema"),
            (descriptor["caseId"] == id, "caseId drift"),
            (
                descriptor["revision"] == entry["revision"],
                "revision drift",
            ),
            (descriptor["origin"] == "synthetic", "origin"),
            (RUNNERS.contains(&word(&descriptor["runner"])), "runner"),
            (
                descriptor
                    .get("updateRecipe")
                    .is_none_or(|recipe| RECIPES.contains(&word(recipe))),
                "updateRecipe",
            ),
        ] {
            if !admitted {
                gate.errors.push(format!("{label}: {message}"));
            }
        }

        for (field, kind) in [("inputs", "input"), ("expected", "expected")] {
            for item in rows(&descriptor, field) {
                let path = match path(&item["path"], &format!("{label} {kind}")) {
                    Ok(path) => path,
                    Err(error) => {
                        gate.errors.push(format!("{label}: {error}"));
                        continue;
                    }
                };
                declared.insert(path.clone());
                let source = root.join(&path);
                if !source.exists() {
                    gate.errors.push(format!("{label}: {kind} missing: {path}"));
                } else if let Some(expected) = item["digest"].as_str() {
                    if sha256(fs::read(source)?) != expected {
                        gate.errors
                            .push(format!("{label}: {kind} digest drift: {path}"));
                    }
                }
            }
        }
    }
    if entries
        .windows(2)
        .any(|pair| word(&pair[0]["caseId"]) > word(&pair[1]["caseId"]))
    {
        gate.errors.push("cases-not-sorted-by-id".into());
    }
    for imported in rows(catalog, "importedEvidence") {
        let family = word(&imported["family"]);
        let path = match path(&imported["path"], &format!("imported {family}")) {
            Ok(path) => path,
            Err(error) => {
                gate.errors.push(error.to_string());
                continue;
            }
        };
        if !root.join(&path).exists() {
            gate.errors
                .push(format!("imported evidence missing: {path}"));
        }
        if !path.starts_with(&format!("tests/fixtures/{family}/")) {
            gate.errors
                .push(format!("imported evidence outside its family: {path}"));
        }
    }

    let provenance = read_json_at(root, "tests/fixtures/fixture-provenance.json")?;
    match rows(&provenance, "families")
        .iter()
        .find(|row| row["family"] == "suite")
    {
        None => gate
            .errors
            .push("provenance: suite family undeclared".into()),
        Some(row) if row["origin"] != "synthetic" => {
            gate.errors.push("provenance: suite origin".into())
        }
        Some(_) => {}
    }
    Ok(declared)
}

fn coverage_checks(
    root: &Path,
    gate: &mut Gate,
    schemas: &Contracts,
    registry: &Value,
    digest: &str,
    coverage: &Value,
) -> Result<()> {
    if registry["identity"] != REGISTRY_ID {
        gate.errors.push("registry identity pin".into());
    }
    if coverage["registryIdentity"] != REGISTRY_ID {
        gate.errors.push("coverage registry pin".into());
    }
    if coverage["registryDigest"] != digest {
        gate.errors.push("coverage registry digest".into());
    }
    if let Err(error) = schemas.validate("coverage", coverage) {
        gate.errors.push(format!("coverage-schema: {error}"));
    }
    if root.join(MANIFEST).exists() {
        if let Err(error) = schemas.validate("run-manifest", &read_json_at(root, MANIFEST)?) {
            gate.errors.push(format!("run-manifest-schema: {error}"));
        }
    }

    let registry_rows = rows(registry, "entries");
    let registered: BTreeMap<_, _> = registry_rows
        .iter()
        .map(|row| (word(&row["id"]), row))
        .collect();
    let rules = rows(coverage, "rules");
    let covered: Vec<_> = rules.iter().map(|row| word(&row["id"])).collect();
    if covered.windows(2).any(|pair| pair[0] > pair[1]) {
        gate.errors.push("coverage-not-sorted".into());
    }
    let covered_ids: BTreeSet<_> = covered.iter().copied().collect();
    if covered.len() != covered_ids.len() {
        gate.errors.push("coverage-duplicate-ids".into());
    }
    for entry in registry_rows {
        let id = word(&entry["id"]);
        if !covered_ids.contains(id) {
            gate.errors.push(format!("coverage-missing-rule: {id}"));
        }
    }
    for id in covered {
        if !registered.contains_key(id) {
            gate.errors.push(format!("coverage-unknown-rule: {id}"));
        }
    }
    for rule in rules {
        let id = word(&rule["id"]);
        let Some(entry) = registered.get(id) else {
            continue;
        };
        if rule["code"] != entry["code"] {
            gate.errors.push(format!("coverage-code-drift: {id}"));
        }
        if rule["category"] != entry["category"] {
            gate.errors.push(format!("coverage-category-drift: {id}"));
        }
        evidence(root, gate, rule, id)?;
    }
    Ok(())
}

fn evidence(root: &Path, gate: &mut Gate, rule: &Value, id: &str) -> Result<()> {
    match word(&rule["evidence"]) {
        "suite-pair" => {
            let item = word(&rule["suitePair"]);
            let slug = item.strip_prefix("diagnostic.").unwrap_or(item);
            let slug = slug.strip_suffix(".pair").unwrap_or(slug);
            let location = path(&json!(format!("{V1}/diagnostics/{slug}")), "suite pair")?;
            if item.is_empty() || item == "undefined" || !root.join(location).exists() {
                gate.errors
                    .push(format!("coverage-suite-pair-missing-dir: {id}"));
            }
        }
        "family-fixture" => {
            let items = rows(rule, "familyFixture");
            if items.is_empty() {
                gate.errors
                    .push(format!("coverage-family-missing-list: {id}"));
            }
            for item in items {
                match path(&item["path"], &format!("coverage {id}")) {
                    Ok(file) if !root.join(&file).exists() => gate
                        .errors
                        .push(format!("coverage-family-fixture-missing: {id}: {file}")),
                    Err(error) => gate.errors.push(error.to_string()),
                    _ => {}
                }
            }
        }
        "test-witness" => {
            let items = rows(rule, "testWitness");
            if items.is_empty() {
                gate.errors
                    .push(format!("coverage-witness-missing-list: {id}"));
            }
            for item in items {
                let gate_path = &item["gate"];
                if gate_path.as_str().is_none_or(|name| {
                    name.is_empty()
                        || name.contains("UNMAPPED")
                        || name.starts_with("node:")
                        || name.starts_with("cargo:")
                }) {
                    gate.errors.push(format!(
                        "coverage-witness-unresolved: {id}: {}",
                        word(gate_path)
                    ));
                    continue;
                }
                match path(gate_path, &format!("coverage {id}")) {
                    Ok(file) if !root.join(&file).exists() => gate
                        .errors
                        .push(format!("coverage-witness-missing: {id}: {file}")),
                    Err(error) => gate.errors.push(error.to_string()),
                    _ => {}
                }
            }
        }
        "interaction-only" => {
            if rule["note"]
                .as_str()
                .is_none_or(|note| note.encode_utf16().count() < 8)
            {
                gate.errors
                    .push(format!("coverage-interaction-needs-note: {id}"));
            }
        }
        _ => gate.errors.push(format!("coverage-unknown-evidence: {id}")),
    }
    Ok(())
}

fn kinds(root: &Path, gate: &mut Gate) -> Result<()> {
    let kinds = read_json_at(root, &format!("{V1}/coverage/kinds.json"))?;
    for kind in [
        "scalar",
        "enum",
        "value-object",
        "entity",
        "command",
        "query",
        "policy",
        "event",
        "effect",
        "endpoint",
        "scenario",
        "target-binding",
    ] {
        let Some(row) = rows(&kinds, "kinds").iter().find(|row| row["kind"] == kind) else {
            gate.errors.push(format!("kinds-missing: {kind}"));
            continue;
        };
        let witnesses = rows(row, "witnesses");
        if witnesses.is_empty() {
            gate.errors.push(format!("kinds-witness-missing: {kind}"));
        }
        for witness in witnesses {
            let path = path(&witness["path"], "path")?;
            if !root.join(&path).exists() {
                gate.errors
                    .push(format!("kinds-witness-missing-path: {kind}: {path}"));
            }
        }
    }
    Ok(())
}

fn orphans(
    root: &Path,
    gate: &mut Gate,
    cases: &[Value],
    declared: &BTreeSet<String>,
) -> Result<()> {
    let owned: BTreeSet<_> = cases
        .iter()
        .map(|entry| parent(word(&entry["descriptor"])))
        .chain(declared.iter().map(String::as_str))
        .collect();
    for file in files(&root.join(V1))? {
        let name = logical(root, &file)?;
        let metadata = name == format!("{V1}/catalog.json")
            || name == MANIFEST
            || name.starts_with(&format!("{V1}/coverage/"))
            || name.starts_with(&format!("{CHECKSUMS}/"));
        if metadata
            || owned.iter().any(|base| {
                name == *base
                    || name
                        .strip_prefix(base)
                        .is_some_and(|suffix| suffix.starts_with('/'))
            })
        {
            continue;
        }
        gate.errors.push(format!("orphan-suite-file: {name}"));
    }
    Ok(())
}

fn checksums(root: &Path, gate: &mut Gate, cases: &[Value]) -> Result<()> {
    let directory = root.join(CHECKSUMS);
    if !directory.exists() {
        gate.errors.push("checksums-directory-missing".into());
        return Ok(());
    }
    let mut sidecars = fs::read_dir(&directory)?.collect::<std::io::Result<Vec<_>>>()?;
    sidecars.sort_by_key(fs::DirEntry::file_name);
    let mut seen = BTreeSet::new();
    for file in sidecars {
        let filename = file.file_name();
        let name = filename.to_str().ok_or("invalid checksum filename")?;
        let Some(id) = name.strip_suffix(".json") else {
            gate.errors
                .push(format!("checksums-unexpected-file: {name}"));
            continue;
        };
        seen.insert(id.to_owned());
        let sidecar = match read_json_at(root, &format!("{CHECKSUMS}/{name}")) {
            Ok(document) => document,
            Err(error) => {
                gate.errors
                    .push(format!("checksums-unreadable: {name}: {error}"));
                continue;
            }
        };
        let Some(case) = cases.iter().find(|case| case["caseId"] == id) else {
            gate.errors.push(format!("checksums-unknown-case: {id}"));
            continue;
        };
        if sidecar["caseId"] != id {
            gate.errors.push(format!("checksums-identity: {id}"));
        }
        if sidecar["revision"] != case["revision"] {
            gate.errors.push(format!("checksums-revision-drift: {id}"));
        }
        let case_dir = parent(word(&case["descriptor"]));
        let entries = rows(&sidecar, "files");
        let listed: BTreeSet<_> = entries.iter().map(|row| word(&row["path"])).collect();
        for file in files(&root.join(case_dir))? {
            let name = logical(root, &file)?;
            if !listed.contains(name.as_str()) {
                gate.errors
                    .push(format!("checksums-unlisted-file: {id}: {name}"));
            }
        }
        for row in entries {
            let path = match path(&row["path"], &format!("checksums {id}")) {
                Ok(path) => path,
                Err(error) => {
                    gate.errors.push(error.to_string());
                    continue;
                }
            };
            let absolute = root.join(&path);
            if !path.starts_with(&format!("{case_dir}/")) {
                gate.errors
                    .push(format!("checksums-foreign-file: {id}: {path}"));
            } else if !absolute.exists() {
                gate.errors
                    .push(format!("checksums-missing-file: {id}: {path}"));
            } else if row["sha256"] != sha256(fs::read(absolute)?) {
                gate.errors
                    .push(format!("checksums-digest-drift: {id}: {path}"));
            }
        }
    }
    for case in cases {
        let id = word(&case["caseId"]);
        if !seen.contains(id) {
            gate.errors.push(format!("checksums-sidecar-missing: {id}"));
        }
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let schemas = schemas(root)?;
    let catalog = read_json_at(root, &format!("{V1}/catalog.json"))?;
    if schemas.validate("catalog", &catalog).is_err() {
        return Ok((
            false,
            json!({"ok": false, "gate": "golden-catalog", "errors": [{
                "reason": "catalog-schema", "errors": schemas.rejection_details("catalog", &catalog)?,
            }]}),
        ));
    }
    let mut gate = Gate::new("golden-catalog");
    let declared = descriptor_checks(root, &mut gate, &schemas, &catalog)?;
    let registry_bytes = fs::read(root.join(REGISTRY))?;
    let registry = serde_json::from_slice(&registry_bytes)?;
    let coverage = read_json_at(root, COVERAGE)?;
    coverage_checks(
        root,
        &mut gate,
        &schemas,
        &registry,
        &sha256(registry_bytes),
        &coverage,
    )?;
    kinds(root, &mut gate)?;
    let cases = rows(&catalog, "cases");
    orphans(root, &mut gate, cases, &declared)?;
    checksums(root, &mut gate, cases)?;

    let mut states = serde_json::Map::new();
    for rule in rows(&coverage, "rules") {
        let label = word(&rule["evidence"]);
        let count = states.entry(label).or_insert(json!(0));
        *count = json!(count.as_u64().unwrap() + 1);
    }
    Ok(gate.report(json!({
        "cases": cases.len(), "importedEvidence": rows(&catalog, "importedEvidence").len(),
        "registryRules": rows(&registry, "entries").len(), "coverageStates": states, "validator": "boon",
    })))
}
