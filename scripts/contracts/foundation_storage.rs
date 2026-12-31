use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, unique_json, Contracts, Result};
use serde_json::{json, Value};
use std::fs;

fn canonical_fixture(schemas: &Contracts, schema: &str, path: &str) -> Result<Value> {
    let source = fs::read_to_string(repository().join(path))?;
    let document = unique_json::parse(&source).map_err(|error| format!("{path}: {error}"))?;
    schemas.validate(schema, &document)?;
    assert_canonical(&source, &document, path);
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

fn assert_canonical(source: &str, document: &Value, path: &str) {
    assert_eq!(
        canonical(document),
        source.trim(),
        "noncanonical fixture: {path}"
    );
}

pub fn engine() -> Result<Value> {
    let schemas = schema_names(&[
        ("engine", "storage-engine.schema.v0.4.0.json"),
        ("observation", "storage-observation.schema.v0.4.0.json"),
        ("plan", "storage-migration-plan.schema.v0.4.0.json"),
    ])?;
    let root = "tests/fixtures/storage-engine";
    let goldens = fixtures(&format!("{root}/valid"))?;
    assert!(!goldens.is_empty(), "missing engine goldens");
    for name in &goldens {
        canonical_fixture(&schemas, "engine", &format!("{root}/valid/{name}"))?;
    }

    let observations = ["observed.json", "observed-drifted.json"];
    for name in observations {
        canonical_fixture(
            &schemas,
            "observation",
            &format!("{root}/introspection/{name}"),
        )?;
    }

    let runtimes = repository().join(root).join("runtimes");
    let runtime = fs::read_to_string(runtimes.join("node.json"))?;
    for name in ["php.json", "go.json"] {
        assert_eq!(
            runtime,
            fs::read_to_string(runtimes.join(name))?,
            "{name} runtime golden differs"
        );
    }
    assert_canonical(
        &runtime,
        &unique_json::parse(&runtime)?,
        "storage-engine runtime",
    );

    let plans = fixtures(&format!("{root}/plans"))?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<Vec<_>>();
    assert!(!plans.is_empty(), "missing engine plan goldens");
    for name in &plans {
        canonical_fixture(&schemas, "plan", &format!("{root}/plans/{name}"))?;
    }

    let invalid = format!("{root}/invalid");
    let refusals = refusal_names(&invalid)?;
    for name in &refusals {
        let document = read_json(&format!("{invalid}/{name}"))?;
        let expected = read_json(&format!(
            "{invalid}/{}.expect.json",
            name.strip_suffix(".json").unwrap()
        ))?;
        assert_eq!(expected["rule"], "schema", "{name}");
        let schema = if name.starts_with("introspection-") {
            "observation"
        } else if name.starts_with("plan-") {
            "plan"
        } else {
            "engine"
        };
        let details = schemas.rejection_details(schema, &document)?;
        let has_signal = details["errors"].as_array().unwrap().iter().any(|error| {
            let rule = error["keywordLocation"].as_str().unwrap_or_default();
            let path = error["instanceLocation"].as_str().unwrap_or_default();
            match expected["detail"].as_str() {
                Some("unknown-field") => rule.ends_with("/additionalProperty"),
                Some("mode-not-checked") => {
                    (rule.ends_with("/const") || rule.ends_with("/enum")) && path.ends_with("/mode")
                }
                Some("unknown-step-kind") => rule.ends_with("/enum") && path.contains("/kind"),
                _ => false,
            }
        });
        assert!(
            has_signal,
            "incorrect rejection for {name}: expected {expected}, got {details}"
        );
    }

    Ok(json!({
        "ok": true, "validator": "boon", "validGoldens": goldens.len(),
        "evidenceGoldens": observations.len(), "planGoldens": plans.len(), "invalidVectors": refusals.len(),
    }))
}

// These refusals rely on the typed normalizer, which resolves domain references
// and verifies aggregate, engine, and mapping rules.
const PROJECTION_SEMANTIC_DETAILS: &[&str] = &[
    "storage-type",
    "type-params",
    "decimal-scale-above-precision",
    "default-sequence-unresolved",
    "default-type-mismatch",
    "mapping-unsupported",
    "unknown-check-column",
    "unknown-index-predicate-column",
    "duplicate-entity-key",
    "duplicate-field",
    "duplicate-namespace",
    "duplicate-relation-id",
    "foreign-key-forbidden",
    "aggregate-both",
    "aggregate-child-delete-behavior",
    "aggregate-child-ownership",
    "aggregate-owner-missing",
    "aggregate-owner-not-root",
    "column-collision",
    "coverage-missing",
    "detach-minimum",
    "duplicate-table-name",
    "external-aggregate",
    "external-mapped",
    "external-target-required",
    "external-delete-behavior",
    "entity-absent",
    "entity-unmapped",
    "foreign-key-required",
    "join-entity-unmapped",
    "join-kind",
    "join-materialization-missing",
    "join-unknown-relation",
    "migration-history-rejected",
    "min-above-max",
    "one-to-many-max",
    "one-to-one-max",
    "optional-reference-delete",
    "optional-reference-min",
    "polymorphic-kind",
    "polymorphic-materialization-missing",
    "polymorphic-owner-unmapped",
    "unknown-index-column",
    "unknown-primary-key",
    "sequence-unsupported",
    "prefix-required",
    "prefix-on-non-textual",
    "prefix-shape",
    "descending-shape",
    "descending-arity",
    "fulltext-unique",
    "fulltext-textual-only",
    "collation-charset-mismatch",
    "collation-without-charset",
];

pub fn projection() -> Result<Value> {
    let schemas = schema_names(&[("projection", "storage-projection.schema.v0.4.0.json")])?;
    let root = "tests/fixtures/storage-projection";
    let goldens = fixtures(&format!("{root}/valid"))?;
    assert!(!goldens.is_empty(), "missing projection goldens");
    for name in &goldens {
        canonical_fixture(&schemas, "projection", &format!("{root}/valid/{name}"))?;
    }

    let diffs = fixtures(&format!("{root}/diff"))?;
    assert!(!diffs.is_empty(), "missing projection diff vectors");
    for name in &diffs {
        // The Rust suite tests how projection diff collapses array permutations.
        let document = read_json(&format!("{root}/diff/{name}"))?;
        schemas.validate("projection", &document)?;
    }

    let derived = fixtures(&format!("{root}/derived"))?;
    assert_eq!(
        derived.len(),
        4,
        "all four derived projection goldens are required"
    );
    for name in &derived {
        let path = format!("{root}/derived/{name}");
        let source = fs::read_to_string(repository().join(&path))?;
        let document = unique_json::parse(&source)?;
        assert_canonical(&source, &document, &path);
    }

    let invalid = format!("{root}/invalid");
    let refusals = refusal_names(&invalid)?;
    for name in &refusals {
        let source = fs::read_to_string(repository().join(format!("{invalid}/{name}")))?;
        let expected = read_json(&format!(
            "{invalid}/{}.expect.json",
            name.strip_suffix(".json").unwrap()
        ))?;
        let parsed = unique_json::parse(&source);
        if expected["rule"] == "raw-duplicate-key" {
            let error = parsed.expect_err("the invalid vector must contain a duplicate key");
            assert!(
                error.to_string().contains("duplicate object key"),
                "{name}: {error}"
            );
            // Check that a duplicate key is the only parsing defect.
            serde_json::from_str::<Value>(&source)?;
            continue;
        }
        let document = parsed.map_err(|error| format!("{name}: {error}"))?;
        let accepted = schemas.validate("projection", &document).is_ok();
        assert!(
            !accepted
                || expected["detail"]
                    .as_str()
                    .is_some_and(|detail| PROJECTION_SEMANTIC_DETAILS.contains(&detail)),
            "schema unexpectedly accepted {name}: {expected}"
        );
    }

    Ok(json!({
        "ok": true, "validator": "boon", "validGoldens": goldens.len(),
        "derivedGoldens": derived.len(), "diffVectors": diffs.len(), "invalidVectors": refusals.len(),
    }))
}
