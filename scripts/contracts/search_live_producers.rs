use super::{cards, contains, keys, reason, rows, Gate, INPUTS};
use lekalo_contract_gates::{read_json_at, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const FOCUS: &str = "def:planner.focus_task";
const EFFECTS: &str = "evidence/effects.detected.json";
const DIAGNOSTICS: &str = "evidence/diagnostics.json";
const PROBE: &str = "evidence/probe-manifest.json";

fn find(gate: &mut Gate, args: &[&str]) -> Result<Value> {
    gate.query(&[&["find"][..], args].concat(), true)?.json()
}

fn positive(gate: &mut Gate) -> Result<()> {
    let error = find(gate, &["--error", "planner.store_unavailable"])?;
    gate.check(
        "f11-error-signatures",
        error["selection"] == "multiple" && keys(&error)?.contains(&FOCUS),
    )?;
    let missing = find(gate, &["--error", "planner.nonexistent_error"])?;
    gate.check(
        "f11-error-negative",
        missing["status"] == "valid" && missing["selection"] == "none",
    )?;

    let diagnostics = find(gate, &["--kind", "diagnostic"])?;
    gate.check(
        "f11-diagnostic-cards",
        diagnostics["selection"] == "multiple"
            && rows(&diagnostics["items"]).len() >= 2
            && cards(&diagnostics).all(|card| card["kind"] == "diagnostic"),
    )?;
    let rule = find(gate, &["--diagnostic", "planner.focus-concurrency"])?;
    gate.check(
        "f11-diagnostic-rule",
        rule["selection"] == "multiple"
            && contains(&keys(&rule)?, &["diag:focus-concurrency-001", FOCUS]),
    )?;

    let profile = find(gate, &["--profile", "focus-critical"])?;
    gate.check(
        "f11-profile-membership",
        profile["selection"] == "multiple"
            && contains(&keys(&profile)?, &[FOCUS, "def:planner.refocus_task"]),
    )?;
    let absent = find(gate, &["--profile", "no-such-profile"])?;
    gate.check(
        "f11-profile-negative",
        absent["status"] == "valid" && absent["selection"] == "none",
    )?;
    let ownership = find(gate, &["--ownership", "project"])?;
    gate.check(
        "f11-ownership-facts",
        ownership["selection"] != "none" && keys(&ownership)?.contains(&FOCUS),
    )
}

fn probe(
    gate: &mut Gate,
    manifest: &Value,
    document: &Value,
    filename: &str,
    check: &str,
    rule: Option<&str>,
    detail: Option<&str>,
) -> Result<()> {
    let mut manifest = manifest.clone();
    let source = format!("evidence/{filename}");
    manifest["inputs"] = json!([{"kind":"diagnostics", "path":source, "identity":"dev.lekalo.search-diagnostics@0.8.0"}]);
    fs::write(gate.project.join(&source), serde_json::to_vec(document)?)?;
    fs::write(gate.project.join(PROBE), serde_json::to_vec(&manifest)?)?;
    let output = gate.run(&[
        "--json",
        "find",
        "--kind",
        "command",
        "--project",
        ".",
        "--inputs",
        PROBE,
    ])?;
    let result = output.json()?;
    let diagnostic = &result["diagnostics"][0];
    gate.check(
        check,
        output.code() == Some(1)
            && rule.is_none_or(|id| diagnostic["id"] == id)
            && detail.is_none_or(|value| diagnostic["data"]["detail"] == value),
    )
}

fn closed_decoders(gate: &mut Gate) -> Result<()> {
    let base = read_json_at(&gate.project, INPUTS)?;
    let diagnostics = read_json_at(&gate.project, DIAGNOSTICS)?;
    let mut extra = diagnostics.clone();
    extra["findings"][0]["unfamiliar"] = json!(true);
    probe(
        gate,
        &base,
        &extra,
        "diag-hostile.json",
        "f11-diagnostics-closed-decode",
        Some("search.input-invalid"),
        None,
    )?;
    let mut forged = diagnostics;
    forged["metadata"]["findingCount"] = json!(99);
    probe(
        gate,
        &base,
        &forged,
        "diag-hostile.json",
        "f11-diagnostics-forged-count",
        Some("search.input-invalid"),
        None,
    )?;
    for path in [PROBE, "evidence/diag-hostile.json"] {
        fs::remove_file(gate.project.join(path))?;
    }
    Ok(())
}

fn custody_controls(gate: &mut Gate, fixture: &Path) -> Result<()> {
    let mut effects = read_json_at(&gate.project, EFFECTS)?;
    effects["modelVersion"] = json!("99.0.0");
    fs::write(gate.project.join(EFFECTS), serde_json::to_vec(&effects)?)?;
    let foreign = gate.query(
        &["find", "--writes", "planner.user_task_planning.focused_at"],
        true,
    )?;
    gate.check(
        "r4-effects-model-version-parity",
        foreign.code() == Some(1)
            && foreign.json()?["diagnostics"][0]["id"] == "search.input-invalid",
    )?;
    fs::copy(fixture.join(EFFECTS), gate.project.join(EFFECTS))?;

    let observed = find(gate, &["--ownership", "observed"])?;
    let candidates = keys(&observed)?;
    gate.check(
        "r4-ownership-observed",
        observed["selection"] == "multiple"
            && candidates.contains(&"def:planner.user_task_planning")
            && candidates
                .iter()
                .all(|key| key.contains("user_task_planning")),
    )?;
    let missing = gate.query(
        &["--no-cache", "find", "--error", "planner.task_not_found"],
        false,
    )?;
    let document = missing.json()?;
    gate.check(
        "r4-missing-domain-disclosure",
        missing.code() == Some(0)
            && reason(&document, "search.coverage-incomplete")
            && document["selection"] != "unique",
    )?;

    let manifest = json!({"schemaVersion":"lekalo/search-inputs/v0.8.0", "identity":"dev.lekalo.search-inputs@0.8.0", "projectId":"planner", "inputs":[]});
    let diagnostics = read_json_at(&gate.project, DIAGNOSTICS)?;
    let mut ghost = diagnostics.clone();
    ghost["findings"][0]["subject"] = json!("planner.does_not_exist");
    probe(
        gate,
        &manifest,
        &ghost,
        "diag-ghost.json",
        "r4-ghost-diagnostic-subject",
        None,
        Some("subject-unknown"),
    )?;
    let mut conflicting = diagnostics;
    conflicting["metadata"]["findingCount"] = json!(3);
    conflicting["findings"].as_array_mut().ok_or("missing diagnostic findings")?.push(json!({
        "id":"focus-concurrency-001", "rule":"planner.different-rule", "subject":"planner.focus_task",
        "severity":"warning", "disposition":"active",
    }));
    probe(
        gate,
        &manifest,
        &conflicting,
        "diag-conflict.json",
        "r4-conflicting-diagnostic-identity",
        None,
        Some("identity-conflict"),
    )?;
    for path in [
        PROBE,
        "evidence/diag-ghost.json",
        "evidence/diag-conflict.json",
    ] {
        fs::remove_file(gate.project.join(path))?;
    }
    Ok(())
}

pub(super) fn verify(gate: &mut Gate, fixture: &Path) -> Result<()> {
    positive(gate)?;
    closed_decoders(gate)?;
    custody_controls(gate, fixture)
}
