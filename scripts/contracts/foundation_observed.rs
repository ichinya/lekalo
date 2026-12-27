use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, Contracts, Result};
use serde_json::{json, Value};
use std::fs;

const SCAN_SCHEMA: &str = "observed-scan.schema.v0.2.16.json";
const INDEX_SCHEMA: &str = "observed-index.schema.v0.2.16.json";
const SCAN_VERSION: &str = "lekalo/observed-scan/v0.2.16";
const INDEX_VERSION: &str = "lekalo/observed-index/v0.2.16";
const INDEX_ID: &str = "dev.lekalo.observed-index@0.2.16";
const CORE: &str = "crates/lekalo-core/src";
const BINDING_SCANS: &str = "tests/fixtures/bindings/scans";

fn read_text(path: &str) -> Result<String> {
    Ok(fs::read_to_string(repository().join(path))?)
}

fn source_tokens(path: &str, required: &[&str]) -> Result<()> {
    let source = read_text(path)?;
    for token in required {
        assert!(source.contains(token), "{path}: missing {token:?}");
    }
    Ok(())
}

fn version_constants(additional: &[&str]) -> Result<()> {
    let mut constants = vec![
        r#"SCHEMA_VERSION: &str = "lekalo/observed-index/v0.2.16""#,
        "SCAN_SCHEMA_VERSIONS: [&str; 4] =",
        r#"SOURCE_SCAN_SCHEMA_VERSION: &str = "lekalo/observed-scan/v1.3.1";"#,
        r#"SOURCE_INDEX_SCHEMA_VERSION: &str = "lekalo/observed-index/v1.3.1";"#,
        r#"SOURCE_INDEX_IDENTITY: &str = "dev.lekalo.observed-index@1.3.1";"#,
        r#"NATIVE_SCAN_SCHEMA_VERSION: &str = "lekalo/observed-scan/v1.1.0";"#,
        r#"HTTP_SCAN_SCHEMA_VERSION: &str = "lekalo/observed-scan/v1.2.0";"#,
        r#"HTTP_INDEX_SCHEMA_VERSION: &str = "lekalo/observed-index/v1.2.0";"#,
        r#"HTTP_INDEX_IDENTITY: &str = "dev.lekalo.observed-index@1.2.0";"#,
        r#""lekalo/observed-scan/v0.2.16""#,
        r#""lekalo/observed-scan/v1.1.0""#,
        r#""lekalo/observed-scan/v1.2.0""#,
        "SCAN_SCHEMA_VERSION: &str = SCAN_SCHEMA_VERSIONS[0];",
        r#"INDEX_IDENTITY: &str = "dev.lekalo.observed-index@0.2.16""#,
        r#"VERSION: &str = "0.2.16""#,
    ];
    constants.extend(additional);
    source_tokens(&format!("{CORE}/observed/version.rs"), &constants)
}

fn scan_fixtures(contracts: &Contracts, folder: &str) -> Result<usize> {
    let scans = fixtures(folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<Vec<_>>();
    for name in &scans {
        let document = read_json(&format!("{folder}/{name}"))?;
        assert_eq!(document["schemaVersion"], SCAN_VERSION, "{name}");
        contracts
            .validate("scan", &document)
            .map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(scans.len())
}

fn schema_documents() -> Result<(Value, Value)> {
    Ok((
        read_json(&format!("contracts/{SCAN_SCHEMA}"))?,
        read_json(&format!("contracts/{INDEX_SCHEMA}"))?,
    ))
}

fn diagnostic_registry() -> Result<Value> {
    let registry = read_json("contracts/diagnostic-registry.v0.2.16.json")?;
    assert_eq!(registry["registry_version"], "0.2.16");
    Ok(registry)
}

fn diagnostic_family(registry: &Value, family: &str, code_prefix: &str, expected: usize) -> usize {
    let rules = registry["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["id"].as_str().unwrap().starts_with(family));
    let count = rules
        .inspect(|entry| {
            assert!(
                entry["code"].as_str().unwrap().starts_with(code_prefix),
                "incorrect code for {}",
                entry["id"]
            );
        })
        .count();
    assert_eq!(count, expected, "{family} rule count");
    count
}

pub fn observed() -> Result<Value> {
    let contracts = schema_names(&[("scan", SCAN_SCHEMA), ("index", INDEX_SCHEMA)])?;
    let scans = scan_fixtures(&contracts, "tests/fixtures/observed/task-domain/scans")?;
    let source = read_text("tests/fixtures/observed/golden/task-domain.index.json")?;
    let golden: Value = serde_json::from_str(&source)?;
    contracts.validate("index", &golden)?;
    assert_eq!(
        serde_json::to_string(&golden)?,
        source.trim(),
        "noncompact observed index"
    );
    let keys: Vec<_> = golden
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "schema_version",
            "identity",
            "project",
            "mode",
            "adapter",
            "revision",
            "symbols",
            "endpoints",
            "schemas"
        ]
    );
    assert_eq!(golden["schema_version"], INDEX_VERSION);
    assert_eq!(golden["identity"], INDEX_ID);
    assert_eq!(golden["mode"], "observed");
    for family in ["symbols", "endpoints"] {
        let rows = golden[family].as_array().unwrap();
        assert!(
            rows.iter()
                .map(|row| row["id"].as_str().unwrap())
                .is_sorted(),
            "unsorted {family}"
        );
    }
    let symbols = golden["symbols"].as_array().unwrap();
    for symbol in symbols {
        let id = &symbol["id"];
        assert!(
            symbol["status"] != "inferred" || symbol["promoted"] != true,
            "promoted inferred symbol {id}"
        );
        assert!(
            !symbol["stable_key"].is_null() && !symbol["fingerprint"].is_null(),
            "missing stable key or fingerprint for {id}"
        );
    }

    version_constants(&[r#"MODE: &str = "observed""#])?;
    let (scan, index) = schema_documents()?;
    for schema in [scan, index] {
        assert!(
            schema["$id"]
                .as_str()
                .unwrap()
                .starts_with("https://dev.lekalo/"),
            "bad schema ID"
        );
    }
    source_tokens(
        &format!("{CORE}/observed/index.rs"),
        &[r#"".lekalo/import/observed""#, r#""index.json""#],
    )?;
    source_tokens(&format!("{CORE}/observed/store.rs"), &["rename", ".tmp"])?;
    let store = read_text(&format!("{CORE}/observed/store.rs"))?;
    assert!(
        store.contains("REPARSE_POINT") || store.contains("is_symlink"),
        "observed store must reject links"
    );
    source_tokens(
        &format!("{CORE}/artifacts/clean.rs"),
        &[".lekalo/generated"],
    )?;
    source_tokens(
        &format!("{CORE}/observed/promote.rs"),
        &["lekalo/modules/", "PromotionSelection::Module"],
    )?;
    source_tokens(
        &format!("{CORE}/artifacts/types.rs"),
        &[r#"strip_prefix(".lekalo/generated/")"#],
    )?;

    let registry = diagnostic_registry()?;
    let rules = diagnostic_family(&registry, "observed.", "LEK-OBS-", 11);
    diagnostic_family(&registry, "bindings.", "LEK-BND-", 3);
    Ok(json!({
        "ok": true, "validator": "boon", "scanFixtures": scans,
        "goldenSymbols": symbols.len(), "observedRules": rules,
    }))
}

pub fn bindings() -> Result<Value> {
    let contracts = schema_names(&[("scan", SCAN_SCHEMA), ("index", INDEX_SCHEMA)])?;
    let (scan, index) = schema_documents()?;
    assert_eq!(scan["properties"]["schemaVersion"]["const"], SCAN_VERSION);
    assert_eq!(index["properties"]["identity"]["const"], INDEX_ID);
    for (schema, member) in [(&scan, "testBindings"), (&index, "test_bindings")] {
        for field in ["target", "profile", member] {
            assert!(
                schema["properties"].get(field).is_some(),
                "missing schema field {field}"
            );
        }
        assert!(schema["$defs"]["symbol"]["properties"]
            .get("candidates")
            .is_some());
    }

    let scans = scan_fixtures(&contracts, BINDING_SCANS)?;
    assert!(scans >= 2, "missing binding scan fixtures");
    let ambiguous = read_json(&format!("{BINDING_SCANS}/app-ambiguous.scan.v1_1_0.json"))?;
    let symbol = ambiguous["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .find(|symbol| symbol["id"] == "taskboard.focus_task")
        .ok_or("missing ambiguous focus-task fixture")?;
    assert_eq!(symbol["candidates"].as_array().map(Vec::len), Some(2));
    assert!(
        symbol["location"].is_null() && symbol["stableKey"].is_null(),
        "ambiguous symbol carries a resolved mapping"
    );

    version_constants(&[
        r#"PROPOSAL_ID_PREFIX: &str = "prop-""#,
        r#"RELATIONS: [&str; 3] = ["implements", "verifies", "exposes"]"#,
    ])?;
    source_tokens(
        &format!("{CORE}/observed/bindings.rs"),
        &[
            "BindingStatus::Inferred && !reconfirming) || record.promoted",
            "let reconfirming = native",
            "record.status == BindingStatus::Confirmed",
            "record.state == BindingState::Stale",
            r#""ambiguous-candidates""#,
            "batch_plan_id",
            "test_bindings",
        ],
    )?;
    source_tokens(
        &format!("{CORE}/observed/index.rs"),
        &["A scan never downgrades a user-owned binding status"],
    )?;
    source_tokens(
        &format!("{CORE}/observed/scan_service.rs"),
        &["fn file_fingerprint", "grouped"],
    )?;
    source_tokens(
        "tests/fixtures/target-protocol/fake-adapter/typescript-scan.rs",
        &[
            r#"READ_SCOPES: &[&str] = &["package.json", "src/**"]"#,
            r#""node_modules""#,
            "name.starts_with('.')",
        ],
    )?;

    let registry = diagnostic_registry()?;
    let count = diagnostic_family(&registry, "bindings.", "LEK-BND-", 3);
    Ok(json!({
        "ok": true, "validator": "boon", "scanFixtures": scans, "bindingsRules": count,
        "registryEntries": registry["entries"].as_array().unwrap().len(),
    }))
}
