use crate::golden_catalog::{rows, word, REGISTRY, SCHEMA, VERSION};
use crate::golden_publication::{current, publish, StagedWrite};
use crate::SUITE;
use lekalo_contract_gates::{read_json_at, sha256, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const EVIDENCE: &str = "scripts/contracts/golden_coverage_evidence.json";
const AUTHOR: &str = "scripts/contracts/golden_coverage_author.rs";
const SUITE_V1: &str = "tests/fixtures/suite/v1";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Evidence {
    family_fixture: BTreeMap<String, Vec<String>>,
    test_witness: BTreeMap<String, Vec<(String, String)>>,
    interaction_only: BTreeMap<String, String>,
    imported_evidence: Vec<Value>,
}

fn coverage(
    registry: &Value,
    digest: &str,
    evidence: &Evidence,
    pairs: &BTreeMap<String, String>,
) -> Result<Value> {
    let mut rules = Vec::new();
    for entry in rows(registry, "entries") {
        let id = word(&entry["id"]);
        let mut row = json!({"id": id, "code": entry["code"], "category": entry["category"]});
        if let Some(slug) = pairs.get(id) {
            row["evidence"] = json!("suite-pair");
            row["suitePair"] = json!(format!("diagnostic.{slug}.pair"));
        } else if let Some(paths) = evidence.family_fixture.get(id) {
            let fixtures: Vec<_> = paths
                .iter()
                .map(|path| {
                    let family = path.split('/').nth(2);
                    json!({"family": family, "path": path})
                })
                .collect();
            row["evidence"] = json!("family-fixture");
            row["familyFixture"] = json!(fixtures);
        } else if let Some(entries) = evidence.test_witness.get(id) {
            let witnesses: Vec<_> = entries
                .iter()
                .map(|(gate, note)| json!({"gate": gate, "note": note}))
                .collect();
            row["evidence"] = json!("test-witness");
            row["testWitness"] = json!(witnesses);
        } else if let Some(note) = evidence.interaction_only.get(id) {
            row["evidence"] = json!("interaction-only");
            row["note"] = json!(note);
        } else {
            return Err(format!("unmapped rule: {id} — record family-fixture, test-witness, suite-pair, or interaction-only evidence").into());
        }
        rules.push(row);
    }
    rules.sort_by(|left, right| word(&left["id"]).cmp(word(&right["id"])));
    Ok(json!({
        "coverageId": "dev.lekalo.fixture-coverage.diagnostic-rules",
        "fixtureSchema": SCHEMA, "registryIdentity": registry["identity"], "registryDigest": digest,
        "generatedBy": {"script": AUTHOR, "reviewed": true}, "rules": rules,
    }))
}

fn add_case(root: &Path, path: &str, labels: &[&str]) -> Result<Value> {
    let doc = read_json_at(root, path)?;
    Ok(json!({
        "caseId": doc["caseId"], "revision": doc["revision"], "descriptor": path, "labels": labels,
    }))
}

fn catalog(root: &Path, pairs: &[String], evidence: Evidence) -> Result<Value> {
    let mut cases = vec![add_case(
        root,
        &format!("{SUITE_V1}/minimal/project/fixture.json"),
        &["f01", "minimal"],
    )?];
    for slug in pairs {
        let file = format!("{SUITE_V1}/diagnostics/{slug}/fixture.json");
        if root.join(&file).exists() {
            cases.push(add_case(root, &file, &["f06", "diagnostic-pair"])?);
        }
    }
    cases.sort_by(|left, right| word(&left["caseId"]).cmp(word(&right["caseId"])));
    let runners: Vec<_> = [
        ("cli-validate", "cli-subprocess", "cargo-built-lekalo"),
        ("cli-load", "cli-subprocess", "cargo-built-lekalo"),
        ("cli-load-ir", "cli-subprocess", "cargo-built-lekalo"),
        ("cli-graph-export", "cli-subprocess", "cargo-built-lekalo"),
        (
            "node-scenario-runner",
            "node-in-process",
            "node-repo-script",
        ),
        ("static-recipe", "static", "none"),
    ]
    .into_iter()
    .map(|(id, kind, program)| json!({"id": id, "kind": kind, "program": program}))
    .collect();
    Ok(json!({
        "catalogId": "dev.lekalo.fixture-catalog", "fixtureSchema": SCHEMA, "version": VERSION,
        "status": "accepted", "suiteRoot": SUITE, "repositoryRoot": ".", "defaultTimeoutMs": 60000,
        "bytePolicy": {"newline": "lf-only", "pathProjection": "logical-repository-relative", "jsonMode": "producer-bytes"},
        "runners": runners, "cases": cases, "importedEvidence": evidence.imported_evidence,
    }))
}

pub(super) fn generate(root: &Path, check: bool) -> Result<Value> {
    let evidence: Evidence = serde_json::from_slice(&fs::read(root.join(EVIDENCE))?)?;
    let registry_bytes = fs::read(root.join(REGISTRY))?;
    let registry = serde_json::from_slice(&registry_bytes)?;
    let dir = root.join(SUITE_V1).join("diagnostics");
    let mut slugs = Vec::new();
    if dir.exists() {
        for entry in fs::read_dir(dir)? {
            let name = entry?
                .file_name()
                .into_string()
                .map_err(|_| "diagnostic pair name is not UTF-8")?;
            slugs.push(name);
        }
        slugs.sort_unstable();
    }
    let mut pairs = BTreeMap::new();
    for slug in &slugs {
        let path = format!("{SUITE_V1}/diagnostics/{slug}/expect.json");
        if root.join(&path).exists() {
            let expect = read_json_at(root, &path)?;
            pairs.insert(word(&expect["rule"]).to_owned(), slug.clone());
        }
    }
    let coverage = coverage(&registry, &sha256(registry_bytes), &evidence, &pairs)?;
    let catalog = catalog(root, &slugs, evidence)?;
    let mut staged = Vec::new();
    for (name, document) in [
        ("coverage/diagnostic-rules.json", &coverage),
        ("catalog.json", &catalog),
    ] {
        let path = root.join(SUITE_V1).join(name);
        let bytes = serde_json::to_string_pretty(document)? + "\n";
        if check {
            if fs::read(&path)? != bytes.as_bytes() {
                return Err(format!("{name}: generated suite metadata drift").into());
            }
        } else {
            let previous = current(&path)?;
            staged.push(StagedWrite::new(path, bytes.as_bytes(), previous)?);
        }
    }
    publish(staged)?;
    let rules = rows(&coverage, "rules");
    let mut counts = serde_json::Map::new();
    for label in [
        "suite-pair",
        "family-fixture",
        "test-witness",
        "interaction-only",
    ] {
        counts.insert(
            label.to_owned(),
            json!(rules.iter().filter(|row| row["evidence"] == label).count()),
        );
    }
    Ok(json!({
        "ok": true, "generator": "gen-suite-coverage", "rules": rules.len(),
        "counts": counts, "catalogCases": rows(&catalog, "cases").len(),
    }))
}
