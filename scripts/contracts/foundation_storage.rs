use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, Contracts, Result};
use serde_json::{json, Value};
use std::fs;

fn canonical_fixture(schemas: &Contracts, schema: &str, path: &str) -> Result<Value> {
    let source = fs::read_to_string(repository().join(path))?;
    let mut document: Value = serde_json::from_str(&source)?;
    schemas.validate(schema, &document)?;
    document.sort_all_objects();
    assert_eq!(
        document.to_string(),
        source.trim(),
        "noncanonical fixture: {path}"
    );
    Ok(document)
}

fn refusal_names(folder: &str) -> Result<Vec<String>> {
    let names = fixtures(folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !name.ends_with(".expect.json"))
        .collect::<Vec<_>>();
    assert!(!names.is_empty(), "missing refusal fixtures: {folder}");
    Ok(names)
}

pub fn engine_profile() -> Result<Value> {
    let schema = "storage-engine-profile.schema.v0.4.0.json";
    let schemas = schema_names(&[("profile", schema)])?;
    let valid = "tests/fixtures/storage-engine-profile/valid";
    let invalid = "tests/fixtures/storage-engine-profile/invalid";
    let goldens = fixtures(valid)?;
    assert_eq!(
        goldens.len(),
        2,
        "both separate engine goldens are required"
    );
    for name in &goldens {
        let document = canonical_fixture(&schemas, "profile", &format!("{valid}/{name}"))?;
        assert_ne!(
            document["engine"]["engine"], "mysql-family",
            "merged engine claim"
        );
    }
    let refusals = refusal_names(invalid)?;
    for name in &refusals {
        let document = read_json(&format!("{invalid}/{name}"))?;
        let basename = name.strip_suffix(".json").unwrap();
        let expected = read_json(&format!("{invalid}/{basename}.expect.json"))?;
        // Collation-to-charset membership is evaluated by the typed normalizer.
        let accepted = schemas.validate("profile", &document).is_ok();
        assert!(
            !accepted || expected["detail"] == "collation-charset-mismatch",
            "schema accepted {name}"
        );
    }
    Ok(json!({
        "ok": true, "validator": "boon", "validGoldens": goldens.len(), "invalidVectors": refusals.len(),
    }))
}

pub fn introspection() -> Result<Value> {
    let schemas = schema_names(&[
        ("evidence", "storage-introspection.schema.v0.4.0.json"),
        ("catalog", "storage-catalog.schema.v1.0.0.json"),
    ])?;
    let root = "tests/fixtures/storage-introspection";
    let valid = format!("{root}/valid");
    let drift = format!("{root}/drift");
    let invalid = format!("{root}/invalid");
    let goldens = fixtures(&valid)?;
    let drift_pairs = fixtures(&drift)?;
    assert!(!goldens.is_empty(), "missing introspection goldens");
    assert!(
        !drift_pairs.is_empty(),
        "missing introspection drift fixtures"
    );
    for name in &goldens {
        let evidence = canonical_fixture(&schemas, "evidence", &format!("{valid}/{name}"))?;
        assert_eq!(evidence["mode"], "checked");
        assert_eq!(evidence["readOnly"], true);
    }
    for name in &drift_pairs {
        canonical_fixture(&schemas, "evidence", &format!("{drift}/{name}"))?;
    }
    let refusals = refusal_names(&invalid)?;
    for name in &refusals {
        let evidence = read_json(&format!("{invalid}/{name}"))?;
        schemas.rejects("evidence", &evidence);
    }

    let catalogs = ["sqlite-declared.json", "sqlite-observed.json"];
    for name in catalogs {
        let catalog = read_json(&format!("{root}/catalog/{name}"))?;
        schemas.validate("catalog", &catalog)?;
    }
    let empty = json!({"schemaVersion": "lekalo/storage-catalog/v1.0.0", "dialect": "vendor-x.3", "tables": []});
    schemas.validate("catalog", &empty)?;
    for (field, value) in [
        ("dialect", json!("bad\n")),
        ("dialect", json!("x".repeat(64))),
        ("databaseUrl", json!("local")),
        (
            "tables",
            json!([{"name": "t", "namespace": null, "columns": []}]),
        ),
        (
            "tables",
            json!([{"name": "t", "columns": [{"name": "x", "type": "x".repeat(257), "nullable": true}]}]),
        ),
    ] {
        let mut malformed = empty.clone();
        malformed[field] = value;
        schemas.rejects("catalog", &malformed);
    }
    Ok(json!({
        "ok": true, "validator": "boon", "driftPairs": drift_pairs.len(),
        "normalizedCatalogs": catalogs.len(), "invalidVectors": refusals.len(), "validGoldens": goldens.len(),
    }))
}
