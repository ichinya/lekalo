use crate::{foundation_context_budget_cli, schema_names_at};
use lekalo_contract_gates::{read_json_at, Contracts, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const GOLDEN: &str = "tests/fixtures/context-budget/golden/planner.over-budget.json";
const FIXTURES: &str = "tests/fixtures/context-budget/golden";
pub(super) const REPORT: &str = "report";
pub(super) const POLICY: &str = "policy";
pub(super) const COMPARISON: &str = "comparison";
const PROFILE: &str = "profile";
const SCHEMAS: &[(&str, &str)] = &[
    (REPORT, "context-budget-report.schema.v0.6.3.json"),
    (PROFILE, "context-budget-profile.schema.v0.6.3.json"),
    (POLICY, "context-budget-policy.schema.v0.6.3.json"),
    (COMPARISON, "context-budget-comparison.schema.v0.6.3.json"),
];
const RULES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "context.input-invalid",
        "LEK-CONTEXT-001",
        "infrastructure",
        "error",
        "invalid",
    ),
    (
        "context.profile-unsupported",
        "LEK-CONTEXT-002",
        "compatibility",
        "error",
        "unsupported-version",
    ),
    (
        "context.closure-incomplete",
        "LEK-CONTEXT-003",
        "semantic",
        "warning",
        "valid",
    ),
    (
        "context.artifact-evidence-incomplete",
        "LEK-CONTEXT-004",
        "semantic",
        "warning",
        "valid",
    ),
    (
        "context.baseline-incomparable",
        "LEK-CONTEXT-005",
        "compatibility",
        "warning",
        "valid",
    ),
    (
        "context.budget-exceeded",
        "LEK-CONTEXT-006",
        "semantic",
        "warning",
        "valid",
    ),
    (
        "context.baseline-regression",
        "LEK-CONTEXT-007",
        "semantic",
        "warning",
        "valid",
    ),
    (
        "context.policy-denied",
        "LEK-CONTEXT-008",
        "security",
        "error",
        "denied",
    ),
];

pub(super) fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(
            json!({"ok": false, "gate": "context-budget", "reason": reason})
                .to_string()
                .into(),
        );
    }
    Ok(())
}

pub(super) fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn amount(value: &Value) -> Result<u64> {
    value
        .as_u64()
        .ok_or_else(|| "missing nonnegative token count".into())
}

pub(super) fn required(subject: &Value) -> Result<u64> {
    amount(&subject["metrics"]["minimumRequiredSemanticTokens"]["value"])
}

fn verify_registry(root: &Path) -> Result<usize> {
    let registry = read_json_at(root, "contracts/diagnostic-registry.v0.6.4.json")?;
    let entries = rows(&registry["entries"]);
    for &(id, code, category, severity, status) in RULES {
        let entry = entries
            .iter()
            .find(|row| row["id"] == id)
            .ok_or_else(|| format!("missing context rule {id}"))?;
        require(
            entry["code"] == code
                && entry["category"] == category
                && entry["default_severity"] == severity
                && entry["lifecycle"] == "active"
                && entry["allowed_statuses"] == json!([status]),
            &format!("{id} registry entry drift"),
        )?;
    }
    for (path, tokens) in [
        (
            "diagnostics/registry.rs",
            &["diagnostic-registry.v0.6.4.json"][..],
        ),
        (
            "diagnostics/version.rs",
            &["REGISTRY_VERSION: &str = \"0.6.4\""][..],
        ),
        (
            "context_budget/version.rs",
            &[
                "FAMILY: &str = \"dev.lekalo.context-budget-report\"",
                "VERSION: &str = \"0.6.3\"",
                "IDENTITY: &str = \"dev.lekalo.context-budget-report@0.6.3\"",
                "SCHEMA_VERSION: &str = \"lekalo/context-budget-report/v0.6.3\"",
                "METRIC_VERSION: &str = \"context-budget-semantics/1\"",
            ][..],
        ),
    ] {
        let source = fs::read_to_string(root.join("crates/lekalo-core/src").join(path))?;
        for token in tokens {
            require(source.contains(token), &format!("{path} missing {token}"))?;
        }
    }
    Ok(entries.len())
}

pub(super) fn verify_accounting(subject: &Value) -> Result<()> {
    require(
        subject["assessment"] == "over-budget",
        "expected an over-budget subject",
    )?;
    let required = required(subject)?;
    require(
        required.checked_sub(200) == Some(amount(&subject["overByTokens"]["value"])?),
        "over-budget token delta",
    )?;

    let ledger = rows(&subject["requiredFacts"])
        .iter()
        .try_fold(0u128, |total, row| {
            amount(&row["tokens"]).map(|value| total + u128::from(value))
        })?;
    require(
        ledger == u128::from(required),
        "required fact ledger reconciliation",
    )?;

    let mut total = 0u128;
    let mut charged_subject = false;
    for row in rows(&subject["breakdown"]) {
        let shared = amount(&row["sharedRequiredTokens"])?;
        total += u128::from(amount(&row["exclusiveRequiredTokens"])?) + u128::from(shared);
        if row["dependency"] == subject["id"] {
            charged_subject |= shared > 0;
        } else {
            require(
                shared == 0,
                "shared tokens billed to an unrelated dependency",
            )?;
        }
    }
    require(charged_subject, "shared tokens missing on subject row")?;
    require(
        total == u128::from(required),
        "breakdown token reconciliation",
    )
}

pub(super) fn refuse(schemas: &Contracts, schema: &str, value: &Value, label: &str) -> Result<()> {
    require(schemas.validate(schema, value).is_err(), label)
}

pub(super) fn verify_consumer(root: &Path, schemas: &Contracts) -> Result<()> {
    let profile = read_json_at(root, &format!("{FIXTURES}/consumer.profile.json"))?;
    let policy = read_json_at(root, &format!("{FIXTURES}/consumer.policy.json"))?;
    schemas.validate(PROFILE, &profile)?;
    schemas.validate(POLICY, &policy)?;
    let mut zero = profile.clone();
    zero["profiles"][0]["budget"]["contextWindowTokens"] = json!(0);
    refuse(schemas, PROFILE, &zero, "zero profile window accepted")?;
    let mut extra = profile;
    extra["profiles"][0]["surprise"] = json!(true);
    refuse(schemas, PROFILE, &extra, "unknown profile field accepted")?;
    let mut advisory = policy.clone();
    advisory["mode"] = json!("advisory");
    refuse(schemas, POLICY, &advisory, "advisory policy accepted")?;
    let mut empty = policy;
    empty["failOn"] = json!([]);
    refuse(schemas, POLICY, &empty, "empty failOn accepted")
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let schemas = schema_names_at(root, SCHEMAS)?;
    let registry_entries = verify_registry(root)?;
    let golden = read_json_at(root, GOLDEN)?;
    require(
        golden["schemaVersion"] == "lekalo/context-budget-report/v0.6.3",
        "golden schema version",
    )?;
    schemas.validate(REPORT, &golden)?;
    verify_accounting(&golden["subjects"][0])?;
    foundation_context_budget_cli::verify(root, &schemas, &golden)?;
    Ok(json!({
        "ok": true, "validator": "boon", "registryEntries": registry_entries,
        "contextRules": RULES.len(), "liveChecked": true, "golden": GOLDEN,
    }))
}
