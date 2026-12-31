use crate::golden_catalog::{path, rows, word, REGISTRY, REGISTRY_ID};
use crate::{Gate, SUITE};
use lekalo_contract_gates::{capture_for, read_json_at, sha256, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let mut gate = Gate::new("golden-diagnostic-coverage");
    let bytes = fs::read(root.join(REGISTRY))?;
    let registry: Value = serde_json::from_slice(&bytes)?;
    if registry["identity"] != REGISTRY_ID {
        gate.errors.push("registry identity".into());
        return Ok(gate.report(json!({})));
    }
    let coverage = read_json_at(root, &format!("{SUITE}/v1/coverage/diagnostic-rules.json"))?;
    if coverage["registryIdentity"] != registry["identity"] {
        gate.errors.push("coverage registry pin".into());
        return Ok(gate.report(json!({})));
    }
    if coverage["registryDigest"] != sha256(bytes) {
        gate.errors.push("coverage registry digest".into());
        return Ok(gate.report(json!({})));
    }

    let active: Vec<_> = rows(&registry, "entries")
        .iter()
        .filter(|entry| entry["lifecycle"] == "active")
        .map(|entry| word(&entry["id"]))
        .collect();
    let rules = rows(&coverage, "rules");
    let covered: BTreeSet<_> = rules.iter().map(|rule| word(&rule["id"])).collect();
    for &id in &active {
        if !covered.contains(id) {
            gate.errors.push(format!("uncovered-active-rule: {id}"));
        }
    }
    for rule in rules {
        let id = word(&rule["id"]);
        if !active.contains(&id) {
            gate.errors.push(format!("stale-index-row: {id}"));
        }
    }

    let mut executed = 0;
    for rule in rules.iter().filter(|rule| rule["evidence"] == "suite-pair") {
        let id = word(&rule["id"]);
        let slug = rule["suitePair"].as_str().map(|name| {
            let name = name.strip_prefix("diagnostic.").unwrap_or(name);
            name.strip_suffix(".pair").unwrap_or(name)
        });
        let Some(slug) = slug.filter(|slug| !slug.is_empty()) else {
            gate.errors.push(format!("suite-pair-unparseable: {id}"));
            continue;
        };
        let project_path = path(
            &json!(format!("{SUITE}/v1/diagnostics/{slug}")),
            "suite pair",
        )?;
        let base = root.join(project_path);
        let expect = base.join("expect.json");
        if !expect.is_file() {
            gate.errors.push(format!("suite-pair-missing: {id}"));
            continue;
        }
        let expect: Value = serde_json::from_slice(&fs::read(expect)?)?;
        if expect["rule"] != id {
            gate.errors.push(format!(
                "suite-pair-rule-drift: {id}: {}",
                word(&expect["rule"])
            ));
        }
        for polarity in ["trigger", "non-trigger"] {
            if !base.join(polarity).join("lekalo/project.yaml").exists() {
                gate.errors
                    .push(format!("suite-pair-project-missing: {id}/{polarity}"));
            }
        }
        executed += 1;
    }

    match capture_for(
        Command::new(env::current_exe()?)
            .args(["run", "--verify"])
            .current_dir(root),
        16 * 1024 * 1024,
        Duration::from_secs(600),
    ) {
        Ok(output) if output.status.success() => {}
        Ok(output) => {
            let detail = if output.stdout.is_empty() {
                output.stderr
            } else {
                output.stdout
            };
            let detail: String = String::from_utf8_lossy(&detail).chars().take(400).collect();
            gate.errors
                .push(format!("suite-pair-execution-failed: {detail}"));
        }
        Err(error) => gate
            .errors
            .push(format!("suite-pair-execution-failed: {error}")),
    }

    let mut codes = BTreeSet::new();
    for rule in rules {
        let code = word(&rule["code"]);
        if !codes.insert(code) {
            gate.errors.push(format!("duplicate-code-in-index: {code}"));
        }
    }
    let interaction = Regex::new("(?i)host|OS|process|wall-clock|concurrent")?;
    for rule in rules
        .iter()
        .filter(|rule| rule["evidence"] == "interaction-only")
    {
        if !interaction.is_match(word(&rule["note"])) {
            gate.errors
                .push(format!("interaction-note-vague: {}", word(&rule["id"])));
        }
    }
    let count = |evidence: &str| {
        rules
            .iter()
            .filter(|rule| rule["evidence"] == evidence)
            .count()
    };
    Ok(gate.report(json!({
        "activeRules": active.len(), "suitePairs": executed, "familyFixture": count("family-fixture"),
        "testWitness": count("test-witness"), "interactionOnly": count("interaction-only"),
    })))
}
