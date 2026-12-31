use crate::{
    diagnostic_registry::{entries, entries_mut, id, union, Registry},
    harness::{load_contracts, read_json, repository, Contracts, Result},
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

const FAMILIES: &[(&str, &str)] = &[
    ("change-request", "REQUEST"),
    ("change-catalog", "CATALOG"),
    ("change-policy", "POLICY"),
    ("change-plan", "PLAN"),
    ("change-receipt", "RECEIPT"),
    ("change-history", "HISTORY"),
];

fn versioned_schemas() -> Result<Contracts> {
    let mut names: Vec<_> = FAMILIES.iter().map(|(name, _)| *name).collect();
    names.push("diagnostic-registry");
    let schemas = load_contracts(repository(), &names)?;
    let version =
        fs::read_to_string(repository().join("crates/lekalo-core/src/change/version.rs"))?;
    for (family, constant) in FAMILIES {
        let schema = read_json(&format!("contracts/{family}.schema.v0.8.0.json"))?;
        let discriminator = format!("lekalo/{family}/v0.8.0");
        assert_eq!(
            schema["properties"]["schemaVersion"]["const"], discriminator,
            "{family} discriminator"
        );
        assert_eq!(
            schema["$id"],
            format!("https://dev.lekalo/{family}.schema.v0.8.0.json")
        );
        if let Some(identity) = schema["properties"].get("identity") {
            assert_eq!(identity["const"], format!("dev.lekalo.{family}@0.8.0"));
        }
        let pin = format!(r#"pub const {constant}_SCHEMA_VERSION: &str = "{discriminator}";"#);
        assert!(version.contains(&pin), "{pin}");
    }
    Ok(schemas)
}

fn catalog(schemas: &Contracts) -> Result<usize> {
    let catalog = read_json("contracts/change-catalog.v0.8.0.json")?;
    schemas.validate("change-catalog", &catalog)?;
    let operations = catalog["operations"].as_array().unwrap();
    let operation = |entry: &Value| entry["operation"].as_str().unwrap().to_owned();
    assert!(
        operations
            .windows(2)
            .all(|pair| operation(&pair[0]) < operation(&pair[1])),
        "catalog order"
    );
    let implemented: Vec<_> = operations
        .iter()
        .filter(|entry| entry["status"] == "implemented")
        .map(operation)
        .collect();
    assert_eq!(
        implemented,
        [
            "binding:add",
            "command-effect:add",
            "command-effect:remove",
            "definition:add",
            "entity-field:add",
            "entity-field:remove",
            "entity-field:rename",
            "enum-case:add",
            "enum-case:change",
            "migration:apply",
            "module:move",
            "operation-error:set",
            "operation-input:set",
            "operation-output:set",
            "ownership:set",
            "query-effect:add",
            "query-effect:remove",
            "requirement:link",
            "requirement:unlink",
            "symbol:move",
        ]
    );
    let request = read_json("contracts/change-request.schema.v0.8.0.json")?;
    let mut discriminators: Vec<_> = request["$defs"]["operation"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|variant| variant["properties"]["operation"]["const"].as_str())
        .filter(|value| !value.is_empty())
        .collect();
    discriminators.sort_unstable();
    assert_eq!(
        discriminators,
        operations.iter().map(operation).collect::<Vec<_>>(),
        "catalog and request parity"
    );
    Ok(operations.len())
}

fn goldens(schemas: &Contracts) -> Result<()> {
    let golden = |name| read_json(&format!("tests/fixtures/change/golden/{name}.json"));
    let request = golden("request-add-field")?;
    schemas.validate("change-request", &request)?;
    assert_eq!(request["schemaVersion"], "lekalo/change-request/v0.8.0");
    let plan = golden("plan-preview")?;
    schemas.validate("change-plan", &plan)?;
    assert_eq!(plan["status"], "valid");
    assert_eq!(plan["mode"], "preview");
    assert_eq!(plan["complete"], true);
    assert_eq!(plan["fileEdits"].as_array().unwrap().len(), 1);
    assert!(plan["fileDiff"][0]["patch"]
        .as_array()
        .unwrap()
        .iter()
        .any(|line| line["kind"] == "insert"));
    assert!(plan["inputs"]
        .as_array()
        .unwrap()
        .windows(2)
        .all(|pair| pair[0]["path"].as_str() <= pair[1]["path"].as_str()));
    let receipt = golden("receipt-committed")?;
    schemas.validate("change-receipt", &receipt)?;
    assert_eq!(receipt["state"], "committed");
    assert_eq!(receipt["replayed"], false);
    assert_eq!(receipt["transaction"]["state"], "committed");
    let history = golden("change-history")?;
    schemas.validate("change-history", &history)?;
    let records = history["records"].as_array().unwrap();
    assert_eq!(history["nextSequence"], records.len() + 1);
    let mut seen = BTreeSet::new();
    for (index, record) in records.iter().enumerate() {
        assert_eq!(record["sequence"], index + 1);
        assert!(
            seen.insert(record["keyDigest"].as_str().unwrap()),
            "duplicate history key"
        );
    }
    Ok(())
}

fn controls(schemas: &Contracts) -> Result<()> {
    let policy = json!({
        "schemaVersion": "lekalo/change-policy/v0.8.0",
        "identity": "dev.lekalo.change-policy@0.8.0",
        "allowBreakingClasses": ["wire-breaking"],
    });
    schemas.validate("change-policy", &policy)?;
    for (key, value) in [
        ("allowBreakingClasses", json!(["additive"])),
        ("force", json!(true)),
    ] {
        let mut invalid = policy.clone();
        invalid[key] = value;
        schemas.rejects("change-policy", &invalid);
    }
    for operation in [
        json!({"operation": "entity-field:add", "entity": "tasks.task", "force": true}),
        json!({"operation": "entity-field:teleport", "entity": "tasks.task"}),
    ] {
        schemas.rejects(
            "change-request",
            &json!({
                "schemaVersion": "lekalo/change-request/v0.8.0", "operations": [operation],
            }),
        );
    }
    Ok(())
}

fn registry(schemas: &Contracts) -> Result<(usize, usize)> {
    let registry = Registry::load()?;
    let successor = &registry.successor;
    assert_eq!(successor["registry_version"], "0.8.0");
    assert_eq!(
        successor["schema_version"],
        "lekalo/diagnostic-registry/v0.8.0"
    );
    assert_eq!(
        successor["identity"],
        "dev.lekalo.diagnostic-registry@0.8.0"
    );
    union(&registry.predecessor, successor)?;
    let mut expanded = successor.clone();
    let rows = entries_mut(&mut expanded);
    for (family, count, prefix) in [("tasklink", 8, "LEK-TL-"), ("module-api", 14, "LEK-MAPI-")] {
        if rows
            .iter()
            .any(|entry| id(entry).starts_with(&format!("{family}.")))
        {
            continue;
        }
        for index in 0..count {
            let mut entry = entries(successor)[0].clone();
            entry["id"] = json!(format!("{family}.r10-{index}"));
            entry["code"] = json!(format!("{prefix}{}", 900 + index));
            rows.push(entry);
        }
    }
    rows.sort_by(|left, right| id(left).cmp(id(right)));
    union(&registry.predecessor, &expanded)?;
    registry.assert_replacement_refused("zz-regression.replacement");
    let expected = [
        ("change.commit-failed", "LEK-CHANGE-009"),
        ("change.compatibility-denied", "LEK-CHANGE-004"),
        ("change.history-invalid", "LEK-CHANGE-012"),
        ("change.idempotency-conflict", "LEK-CHANGE-006"),
        ("change.operation-unsupported", "LEK-CHANGE-002"),
        ("change.precondition-failed", "LEK-CHANGE-005"),
        ("change.recovery-required", "LEK-CHANGE-010"),
        ("change.request-invalid", "LEK-CHANGE-001"),
        ("change.required-evidence-unavailable", "LEK-CHANGE-011"),
        ("change.source-preservation-unavailable", "LEK-CHANGE-007"),
        ("change.subject-conflict", "LEK-CHANGE-003"),
        ("change.write-boundary-denied", "LEK-CHANGE-008"),
    ];
    registry.assert_family_codes("change.", &expected);
    schemas.validate("diagnostic-registry", successor)?;
    let wiring =
        fs::read_to_string(repository().join("crates/lekalo-core/src/diagnostics/registry.rs"))?;
    assert!(wiring.contains("diagnostic-registry.v0.8.0.json"));
    let version =
        fs::read_to_string(repository().join("crates/lekalo-core/src/diagnostics/version.rs"))?;
    assert!(version.contains(r#"pub const CHANGE_REGISTRY_VERSION: &str = "0.8.0";"#));
    Ok((entries(successor).len(), expected.len()))
}

pub fn run() -> Result<Value> {
    let schemas = versioned_schemas()?;
    let operations = catalog(&schemas)?;
    goldens(&schemas)?;
    controls(&schemas)?;
    let (registry_entries, change_rules) = registry(&schemas)?;
    Ok(json!({
        "ok": true, "gate": "test-change-contracts.mjs", "contracts": FAMILIES.len(),
        "catalogOperations": operations, "registryEntries": registry_entries,
        "changeRules": change_rules, "goldens": 4,
    }))
}
