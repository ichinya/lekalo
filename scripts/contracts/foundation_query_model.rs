use crate::{assert_source_tokens, fixtures, schema_names};
use lekalo_contract_gates::{read_json, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const SCHEMA: &str = "query-model.schema.v0.2.16.json";
const VERSION: &str = "lekalo/query-model/v0.2.16";
const ROOT: &str = "tests/fixtures/query-model";

fn vocabulary(value: &Value, expected: &[&str]) {
    let names: BTreeSet<_> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    assert_eq!(names, expected.iter().copied().collect());
}

fn schema_pins(schema: &Value) {
    assert_eq!(schema["properties"]["schemaVersion"]["const"], VERSION);
    assert_eq!(
        schema["properties"]["identity"]["const"],
        "dev.lekalo.query-model@0.2.16"
    );
    assert_eq!(schema["additionalProperties"], false);
    let properties = &schema["properties"];
    for field in ["tenancy", "queries"] {
        assert!(properties.get(field).is_some(), "missing field {field}");
    }
    let definitions = &schema["$defs"];
    for name in ["queryDecl", "filterExpr", "pagination", "tenancyDecl"] {
        assert!(definitions.get(name).is_some(), "missing definition {name}");
    }
    let query = &definitions["queryDecl"]["properties"];
    let pagination = &definitions["pagination"]["properties"];
    vocabulary(&pagination["strategy"]["enum"], &["offset", "cursor"]);
    vocabulary(
        &definitions["filterLeaf"]["properties"]["op"]["enum"],
        &[
            "eq",
            "ne",
            "lt",
            "le",
            "gt",
            "ge",
            "in",
            "not-in",
            "is-null",
            "is-not-null",
        ],
    );
    vocabulary(
        &query["cardinality"]["enum"],
        &["one", "optional", "list", "page", "stream"],
    );
    vocabulary(
        &query["consistency"]["enum"],
        &["strong", "bounded", "stale-ok"],
    );

    assert!(
        definitions["queryDecl"].get("maxItems").is_none(),
        "bound belongs to the query list"
    );
    for (field, bound) in [
        ("parameters", 64),
        ("sort", 16),
        ("selection", 256),
        ("includes", 16),
        ("policies", 32),
        ("scenarios", 32),
    ] {
        assert_eq!(query[field]["maxItems"], bound, "{field}");
    }
    assert_eq!(definitions["filterOperands"]["maxItems"], 16);
    assert_eq!(
        definitions["filterExpr"]["oneOf"].as_array().unwrap().len(),
        4
    );
    assert_eq!(properties["queries"]["maxItems"], 10_000);
    assert_eq!(properties["tenancy"]["maxItems"], 256);
    assert_eq!(pagination["limit"]["maximum"], 10_000);
    assert_eq!(definitions["include"]["properties"]["path"]["maxItems"], 4);
    assert_eq!(
        definitions["costHint"]["properties"]["maxRows"]["maximum"],
        1_000_000
    );
    assert_eq!(query["maxStaleness"]["maximum"], 2_592_000);
    let literals = definitions["literalNode"]["oneOf"].as_array().unwrap();
    assert_eq!(literals.len(), 10);
    let set = literals
        .iter()
        .find(|literal| literal["properties"]["kind"]["const"] == "set")
        .unwrap();
    assert_eq!(set["properties"]["value"]["maxItems"], 64);
}

fn source_pins() -> Result<()> {
    for (filename, required) in [
        (
            "version.rs",
            &[
                r#"FAMILY: &str = "dev.lekalo.query-model""#,
                r#"VERSION: &str = "0.2.16""#,
                r#"IDENTITY: &str = "dev.lekalo.query-model@0.2.16""#,
                r#"SCHEMA_VERSION: &str = "lekalo/query-model/v0.2.16""#,
                r#"IR_IDENTITY: &str = "dev.lekalo.ir@0.2.16""#,
                "MAX_TENANCY: usize = 256",
                "MAX_QUERIES: usize = 10_000",
                "MAX_PARAMETERS: usize = 64",
                "MAX_FILTER_DEPTH: usize = 8",
                "MAX_FILTER_OPERANDS: usize = 16",
                "MAX_FILTER_LEAVES: usize = 64",
                "MAX_SET_ITEMS: usize = 64",
                "MAX_SORT_KEYS: usize = 16",
                "MAX_SELECTION: usize = 256",
                "MAX_INCLUDES: usize = 16",
                "MAX_INCLUDE_PATH: usize = 4",
                "MAX_POLICY_REFS: usize = 32",
                "MAX_SCENARIO_REFS: usize = 32",
                "MAX_LIMIT: i64 = 10_000",
                "MAX_OFFSET: i64 = 1_000_000",
                "MAX_COST_ROWS: i64 = 1_000_000",
                "MAX_STALENESS_SECONDS: i64 = 2_592_000",
                "MAX_REASON_BYTES: usize = 256",
            ][..],
        ),
        (
            "resolve.rs",
            &[
                r#""write-surface""#,
                r#""write-source""#,
                r#""query-symbol-kind""#,
                r#""identity-tiebreaker-missing""#,
                r#""source-tenant-filter-missing""#,
                r#""include-tenant-unconstrained""#,
                r#""project-id""#,
                r#""model-version""#,
                r#""model-digest""#,
            ][..],
        ),
        (
            "validate.rs",
            &[r#""total-order-required""#, r#""page-requires-pagination""#][..],
        ),
        ("wire.rs", &["MAX_FILTER_DEPTH", "unknown-field"][..]),
        ("plan.rs", &["foreign: true"][..]),
        ("filter.rs", &["within_bounds"][..]),
    ] {
        assert_source_tokens(
            &format!("crates/lekalo-core/src/query_model/{filename}"),
            required,
        )?;
    }
    Ok(())
}

pub fn verify() -> Result<Value> {
    let document = read_json(&format!("contracts/{SCHEMA}"))?;
    schema_pins(&document);
    let contracts = schema_names(&[("query", SCHEMA)])?;
    let valid = fixtures(&format!("{ROOT}/valid"))?;
    for name in &valid {
        contracts.validate("query", &read_json(&format!("{ROOT}/valid/{name}"))?)?;
    }
    let invalid = read_json(&format!("{ROOT}/invalid/wrong-schema-version.json"))?;
    contracts.rejects("query", &invalid);
    for name in [
        "tenant-filter-missing",
        "write-source",
        "write-query-symbol",
        "sort-nondeterministic",
        "filter-unknown-member",
        "filter-type-mismatch",
        "selection-visibility",
        "source-not-read",
        "include-segment-type",
    ] {
        let document = read_json(&format!("{ROOT}/invalid/{name}.json"))?;
        contracts.validate("query", &document)?;
    }

    let registry = read_json("contracts/diagnostic-registry.v0.2.16.json")?;
    let entries = registry["entries"].as_array().unwrap();
    let rules: BTreeMap<_, _> = entries
        .iter()
        .filter_map(|row| {
            row["id"]
                .as_str()
                .filter(|id| id.starts_with("query."))
                .map(|id| (id, row))
        })
        .collect();
    let names = [
        "input-invalid",
        "contract-invalid",
        "source-invalid",
        "filter-invalid",
        "sort-invalid",
        "pagination-invalid",
        "tenant-filter-missing",
        "visibility-boundary",
        "reference-invalid",
        "export-limit",
    ];
    assert_eq!(rules.len(), names.len());
    for name in names {
        let id = format!("query.{name}");
        let rule = rules
            .get(id.as_str())
            .ok_or_else(|| format!("missing query rule {id}"))?;
        assert!(
            rule["code"].as_str().unwrap().starts_with("LEK-QRY-"),
            "{id}"
        );
        assert_eq!(rule["category"], "semantic", "{id}");
        assert!(
            rule["allowed_statuses"]
                .as_array()
                .unwrap()
                .contains(&json!("invalid")),
            "{id}"
        );
    }
    source_pins()?;
    Ok(json!({
        "ok": true, "validator": "boon", "schema": VERSION,
        "registryEntries": entries.len(), "queryRules": names.len(), "validFixtures": valid.len(),
    }))
}
