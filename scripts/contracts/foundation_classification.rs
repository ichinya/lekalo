use crate::{fixtures, foundation_diagnostics::registry_rules, schema_names};
use lekalo_contract_gates::{capture, checkout_binary, read_json, repository, Contracts, Result};
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::process::Command;

const CLASSIFICATION: &[(&str, bool)] = &[
    ("unknown-kind", false),
    ("unknown-subject", false),
    ("duplicate-subject", false),
    ("conflicting-kind", false),
    ("invalid-declassification", false),
    ("missing-approval", false),
    ("expired-declassification", true),
    ("self-approved", false),
    ("policy-missing", false),
    ("kind-rule-missing", false),
    ("sink-ceiling-exceeded", true),
    ("unclassified-sensitive-sink", true),
    ("custody-project", false),
    ("custody-model", false),
    ("custody-ir", false),
    ("malformed-review-ref", false),
];
const DATAFLOW: &[&str] = &[
    "exposed-private-field",
    "tenant-crossing",
    "unknown-flow",
    "low-confidence-sensitive",
    "missing-destination",
    "missing-approval",
    "destination-forbidden",
    "adapter-metadata-loss",
    "observed-incomplete",
];

fn verify_rule(
    registry: &BTreeMap<&str, &Value>,
    family: &str,
    name: &str,
    code_prefix: &str,
    index: usize,
    denied: bool,
) -> Result<()> {
    let id = format!("{family}.{name}");
    let rule = registry
        .get(id.as_str())
        .ok_or_else(|| format!("missing registry rule {id}"))?;
    assert_eq!(
        rule["code"],
        format!("LEK-{code_prefix}-{:03}", index + 1),
        "{id}"
    );
    assert_eq!(rule["lifecycle"], "active", "{id}");
    assert_eq!(rule["category"], "semantic", "{id}");
    assert_eq!(rule["default_severity"], "error", "{id}");
    let statuses = if denied {
        json!(["invalid", "denied"])
    } else {
        json!(["invalid"])
    };
    assert_eq!(rule["allowed_statuses"], statuses, "{id}");
    Ok(())
}

fn verify_predecessor(registry: &BTreeMap<&str, &Value>) -> Result<usize> {
    let predecessor = read_json("contracts/diagnostic-registry.v0.3.2.json")?;
    assert_eq!(predecessor["registry_version"], "0.3.2");
    let entries = predecessor["entries"].as_array().unwrap();
    for before in entries {
        let id = before["id"].as_str().unwrap();
        let after = registry
            .get(id)
            .ok_or_else(|| format!("removed predecessor rule {id}"))?;
        for field in [
            "code",
            "category",
            "default_severity",
            "allowed_statuses",
            "default_message",
            "data_fields",
            "lifecycle",
        ] {
            assert_eq!(
                serde_json::to_string(&before[field])?,
                serde_json::to_string(&after[field])?,
                "{id}: predecessor {field} drift"
            );
        }
    }
    // Count the additions in each family landed since registry v0.3.2.
    let additions: usize = [
        16, 9, 13, 1, 9, 5, 14, 8, 14, 15, 8, 1, 15, 8, 2, 9, 15, 17, 6, 8,
    ]
    .into_iter()
    .sum();
    assert_eq!(
        registry.len(),
        entries.len() + additions,
        "registry entry count"
    );
    Ok(entries.len())
}

fn check_references(name: &str, document: &Value, node: &Value) -> Result<()> {
    if let Some(fields) = node.as_object() {
        if let Some(reference) = fields
            .get("$ref")
            .and_then(Value::as_str)
            .filter(|value| value.starts_with("#/"))
        {
            let pointer = percent_decode_str(&reference[1..]).decode_utf8()?;
            if document.pointer(&pointer).is_none() {
                return Err(format!("{name}: dangling local reference {reference}").into());
            }
        }
        for child in fields.values() {
            check_references(name, document, child)?;
        }
    } else if let Some(items) = node.as_array() {
        for child in items {
            check_references(name, document, child)?;
        }
    }
    Ok(())
}

fn all_local_references() -> Result<()> {
    for name in fixtures("contracts")?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
    {
        let wire = fs::read(repository().join("contracts").join(&name))?;
        if let Ok(document) = serde_json::from_slice::<Value>(&wire) {
            check_references(&name, &document, &document)?;
        }
    }
    Ok(())
}

fn live_report(schemas: &Contracts) -> Result<bool> {
    let binary = checkout_binary()?;
    match binary.try_exists() {
        Ok(false) => return Ok(false),
        Err(error) => return Err(error.into()),
        Ok(true) => {}
    }
    let project = repository().join("tests/fixtures/classification/valid/planner");
    let output = capture(
        Command::new(binary)
            .current_dir(&project)
            .args(["dataflow", "report", "--attachment"])
            .arg(project.join("lekalo/classification.json"))
            .arg("--policy")
            .arg(project.join("lekalo/classification-policy.json"))
            .arg("--json"),
        4 * 1024 * 1024,
    )?;
    assert!(
        output.status.success(),
        "dataflow report failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let envelope: Value = serde_json::from_slice(&output.stdout)?;
    schemas.validate("report", &envelope["report"])?;
    Ok(true)
}

fn embedded_registry() -> Result<()> {
    let directory = repository().join("crates/lekalo-core/src/diagnostics");
    let source = fs::read_to_string(directory.join("registry.rs"))?;
    assert!(
        source.contains("diagnostic-registry.v0.6.4.json"),
        "embedded registry changed"
    );
    let version = fs::read_to_string(directory.join("version.rs"))?;
    for token in [
        r#"REGISTRY_VERSION: &str = "0.6.4""#,
        r#"REGISTRY_IDENTITY: &str = "dev.lekalo.diagnostic-registry@0.6.4""#,
        r#"REGISTRY_SCHEMA_VERSION: &str = "lekalo/diagnostic-registry/v0.6.4""#,
    ] {
        assert!(
            version.contains(token),
            "missing registry version constant {token}"
        );
    }
    Ok(())
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[
        ("registry", "diagnostic-registry.schema.v0.6.4.json"),
        ("report", "data-flow-report.schema.v0.4.0.json"),
    ])?;
    let registry = read_json("contracts/diagnostic-registry.v0.6.4.json")?;
    schemas.validate("registry", &registry)?;
    let rules = registry_rules(&registry);
    let predecessor = verify_predecessor(&rules)?;
    for (index, (name, denied)) in CLASSIFICATION.iter().enumerate() {
        verify_rule(&rules, "classification", name, "CLS", index, *denied)?;
    }

    let report = read_json("contracts/data-flow-report.schema.v0.4.0.json")?;
    assert_eq!(
        report["$defs"]["gate"]["properties"]["reason"]["enum"],
        json!([
            "not-required",
            "destination-declared",
            "approval-present",
            "missing-destination",
            "missing-approval",
            "destination-forbidden",
            "unknown-flow",
            "sink-ceiling-exceeded",
            "unclassified-subject",
        ]),
        "dataflow gate reasons"
    );
    all_local_references()?;
    let live = live_report(&schemas)?;
    for (index, name) in DATAFLOW.iter().enumerate() {
        verify_rule(&rules, "dataflow", name, "DFL", index, true)?;
    }
    let nfr_count = rules
        .values()
        .filter(|entry| entry["code"].as_str().unwrap().starts_with("LEK-NFR-"))
        .count();
    assert_eq!(nfr_count, 13, "NFR rule count");
    embedded_registry()?;

    Ok(json!({
        "ok": true, "validator": "boon", "registryEntries": rules.len(), "predecessorEntries": predecessor,
        "classificationRules": CLASSIFICATION.len(), "dataflowRules": DATAFLOW.len(),
        "reportSchemaCompiled": true, "reportLiveValidated": live,
        "reportLiveSkipped": (!live).then_some("binary-missing"),
    }))
}
