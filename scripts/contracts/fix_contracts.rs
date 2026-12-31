use crate::{
    diagnostic_registry::{entries, Registry},
    harness::{load_contracts, read_json, repository, Result},
};
use serde_json::{json, Value};

pub const FIX_SCHEMAS: &[&str] = &[
    "change-request",
    "change-plan",
    "change-receipt",
    "legacy-diagnostic",
    "fix-recipe",
    "fix-result",
];
const EXPECTED_RULES: &[(&str, &str)] = &[
    ("fix.class-denied", "LEK-FIX-010"),
    ("fix.confirmation-required", "LEK-FIX-005"),
    ("fix.conflict", "LEK-FIX-004"),
    ("fix.format-required", "LEK-FIX-009"),
    ("fix.manual-only", "LEK-FIX-008"),
    ("fix.post-validation-failed", "LEK-FIX-007"),
    ("fix.precondition-failed", "LEK-FIX-003"),
    ("fix.recipe-invalid", "LEK-FIX-001"),
    ("fix.recipe-unavailable", "LEK-FIX-002"),
    ("fix.scope-denied", "LEK-FIX-006"),
];

pub fn golden(name: &str) -> Result<Value> {
    read_json(&format!("tests/fixtures/fix/golden/{name}.json"))
}

pub fn run() -> Result<Value> {
    for name in ["fix-recipe", "fix-result"] {
        let schema = read_json(&format!("contracts/{name}.schema.v0.8.0.json"))?;
        let discriminator = format!("lekalo/{name}/v0.8.0");
        assert_eq!(schema["title"], discriminator);
        assert_eq!(
            schema["$id"],
            format!("https://dev.lekalo/{name}.schema.v0.8.0.json")
        );
        assert_eq!(
            schema["properties"]["schemaVersion"]["const"],
            discriminator
        );
        assert_eq!(
            schema["properties"]["identity"]["const"],
            format!("dev.lekalo.{name}@0.8.0")
        );
    }
    let schemas = load_contracts(
        repository(),
        &[FIX_SCHEMAS, &["diagnostic-registry"]].concat(),
    )?;
    let preview = golden("safe-preview")?;
    schemas.validate("fix-result", &preview)?;
    let recipe = &preview["recipes"][0];
    schemas.validate("fix-recipe", recipe)?;
    assert_eq!(preview["state"], "preview");
    assert_eq!(preview["dryRun"], true);
    assert!(preview.get("receipt").is_some_and(Value::is_null));
    assert_eq!(preview["plan"]["complete"], true);
    assert_eq!(preview["plan"]["semanticDiff"]["equal"], true);
    assert_eq!(preview["plan"]["fileEdits"].as_array().unwrap().len(), 3);
    let digest = recipe["preconditions"]["sourceFingerprint"]
        .as_str()
        .unwrap();
    let hex = digest.strip_prefix("sha256:").unwrap();
    assert_eq!(hex.len(), 64);
    assert!(hex
        .bytes()
        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(
        preview["diagnostics"][0]["fixes"][0]["fix_id"],
        "core.canonical-format"
    );
    for (field, value) in [
        ("class", "automatic"),
        ("version", "latest"),
        ("schemaVersion", "lekalo/fix-recipe/v9"),
        ("patch", "arbitrary source patch"),
    ] {
        let mut invalid = recipe.clone();
        invalid[field] = json!(value);
        schemas.rejects("fix-recipe", &invalid);
    }
    let mut invalid = recipe.clone();
    invalid["owner"] = json!("adapter.node-typescript");
    invalid["id"] = json!("adapter.node-typescript.fake-safe");
    schemas.rejects("fix-recipe", &invalid);
    for name in ["safe", "stale", "conflict", "rollback"] {
        let document = golden(name)?;
        assert!(
            document.as_object().unwrap().len() >= 3,
            "{name} golden invariants"
        );
        assert!(
            !document.to_string().contains("false"),
            "{name} golden invariants must be positive proofs"
        );
    }
    let registry = Registry::load()?;
    registry.assert_admitted_family("fix.", EXPECTED_RULES.len())?;
    registry.assert_family_codes("fix.", EXPECTED_RULES);
    schemas.validate("diagnostic-registry", &registry.successor)?;
    let entries_in_family = registry.family("fix.");
    let format = entries_in_family
        .iter()
        .find(|entry| entry["id"] == "fix.format-required")
        .unwrap();
    assert_eq!(format["allowed_fix_ids"], json!(["core.canonical-format"]));
    registry.assert_replacement_refused("zz-regression.missing");
    Ok(json!({
        "ok": true, "gate": "test-fix-contracts", "contracts": 2, "fixRules": entries_in_family.len(),
        "registryEntries": entries(&registry.successor).len(), "goldens": 5,
    }))
}
