use crate::assert_source_tokens;
use lekalo_contract_gates::{
    read_json, repository, separate_pattern_assertions, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const BASE: &str = "lekalo/contracted-declaration/v0.4.0";
const SUCCESSOR: &str = "lekalo/contracted-declaration/v1.3.6";
const FIXTURES: &str = "tests/fixtures/contracted/planner-slice/declarations";
const DIRECTORY: &str = "crates/lekalo-core/src/contracted";
const SOURCE_PATTERN: &str =
    r"^(?!lekalo/|\.lekalo/)[a-z0-9_][a-z0-9._-]*(/[a-z0-9_][a-z0-9._-]*)*$";

fn schemas() -> Result<Contracts> {
    let resources = [(BASE, "0.4.0"), (SUCCESSOR, "1.3.6")]
        .into_iter()
        .map(|(name, version)| {
            let mut resource = SchemaResource::read(
                repository(),
                name,
                &format!("contracted-declaration.schema.v{version}.json"),
                None,
            )?;
            separate_pattern_assertions(
                &mut resource.document,
                &[(
                    SOURCE_PATTERN,
                    r"^[a-z0-9_][a-z0-9._-]*(/[a-z0-9_][a-z0-9._-]*)*$",
                    r"^(?:lekalo/|\.lekalo/)",
                )],
            );
            Ok(resource)
        })
        .collect::<Result<Vec<_>>>()?;
    Contracts::compile(resources)
}

fn source_pins() -> Result<()> {
    for (file, required) in [
        ("mod.rs", &["lekalo/import/contracted"][..]),
        (
            "version.rs",
            &[
                r#"MODE: &str = "contracted""#,
                r#"SCHEMA_VERSION: &str = "lekalo/conformed-binding-registry/v0.2.16""#,
                ".lekalo/generated/",
            ][..],
        ),
        (
            "check.rs",
            &[
                r#""fingerprint-mismatch""#,
                r#""source-missing""#,
                r#""signature""#,
                r#""effects""#,
                r#""unimplemented""#,
                r#""content-stale""#,
                r#""shape""#,
                r#""artifact-missing""#,
            ][..],
        ),
        (
            "diagnostic.rs",
            &[
                r#""contracted.declaration-invalid""#,
                r#""contracted.declaration-limit""#,
                r#""contracted.unknown-module""#,
                r#""contracted.unknown-symbol""#,
                r#""contracted.registry-io""#,
                r#""contracted.binding-drift""#,
                r#""contracted.stale-artifact""#,
                r#""contracted.coverage-missing""#,
            ][..],
        ),
    ] {
        assert_source_tokens(&format!("{DIRECTORY}/{file}"), required)?;
    }
    Ok(())
}

fn refuses_for(contracts: &Contracts, doc: &Value, rule: &str, location: &str) -> Result<()> {
    let details = contracts.rejection_details(BASE, doc)?;
    assert!(
        details["errors"].as_array().unwrap().iter().any(|error| {
            error["keywordLocation"]
                .as_str()
                .unwrap_or_default()
                .ends_with(rule)
                && (location.is_empty() || error["instanceLocation"] == location)
        }),
        "expected {rule} at {location}: {details}"
    );
    Ok(())
}

fn controls(contracts: &Contracts, initial: &Value) -> Result<()> {
    let symbols = initial["symbols"].as_array().unwrap();
    let entity = symbols
        .iter()
        .position(|symbol| symbol["kind"] == "entity")
        .ok_or("missing entity fixture")?;
    let scalar = symbols
        .iter()
        .position(|symbol| symbol["kind"] == "scalar")
        .ok_or("missing scalar fixture")?;
    let mut extra = initial.clone();
    extra["extra"] = json!(1);
    refuses_for(contracts, &extra, "/additionalProperty", "")?;
    for (path, value, rule) in [
        (
            "/schemaVersion",
            json!("lekalo/contracted-declaration/v9.9.9"),
            "/const",
        ),
        ("/symbols/0/fingerprint", json!("sha256:UPPER"), "/pattern"),
        (
            "/symbols/0/source/path",
            json!("lekalo/modules/planner/commands.yaml"),
            "/not",
        ),
        (
            "/artifacts/0/path",
            json!("src/generated/planner.json"),
            "/pattern",
        ),
        ("/symbols/0/effects/0/kind", json!("drop-database"), "/enum"),
    ] {
        let mut document = initial.clone();
        let pointer = document
            .pointer_mut(path)
            .ok_or_else(|| format!("missing mutation fixture field {path}"))?;
        *pointer = value;
        refuses_for(contracts, &document, rule, path)?;
    }
    let mut empty_shape = initial.clone();
    empty_shape["symbols"][0]["shape"] = json!({});
    refuses_for(
        contracts,
        &empty_shape,
        "/minProperties",
        "/symbols/0/shape",
    )?;

    let mut unknown_shape = initial.clone();
    unknown_shape["symbols"][entity]["shape"] = json!({"ghost":1});
    refuses_for(
        contracts,
        &unknown_shape,
        "/additionalProperty",
        &format!("/symbols/{entity}/shape"),
    )?;

    let mut scalar_shape = initial.clone();
    let base = format!("/symbols/{scalar}/shape/base");
    for spelling in ["decimal", "integer"] {
        scalar_shape["symbols"][scalar]["shape"] = json!({"base":spelling});
        refuses_for(contracts, &scalar_shape, "/enum", &base)?;
    }
    scalar_shape["schemaVersion"] = json!(SUCCESSOR);
    contracts.validate(SUCCESSOR, &scalar_shape)?;
    scalar_shape["symbols"][scalar]["shape"] = json!({"base":"decimal"});
    contracts.rejects(SUCCESSOR, &scalar_shape);
    Ok(())
}

pub fn verify() -> Result<Value> {
    let contracts = schemas()?;
    let initial = read_json(&format!("{FIXTURES}/initial.json"))?;
    contracts.validate(BASE, &initial)?;
    assert_eq!(initial["schemaVersion"], BASE);
    assert_eq!(initial["adapter"]["id"], "lekalo-target-node-typescript");
    let symbols = initial["symbols"].as_array().unwrap();
    let owners: BTreeSet<_> = symbols
        .iter()
        .map(|symbol| symbol["id"].as_str().unwrap())
        .collect();
    assert_eq!(owners.len(), symbols.len(), "duplicate declaration symbol");
    let mut shapes = 0;
    for symbol in symbols {
        let id = &symbol["id"];
        if matches!(symbol["kind"].as_str(), Some("command" | "query")) {
            assert!(
                symbol["signature"].is_object(),
                "missing signature for {id}"
            );
        }
        if symbol["kind"] == "command" {
            assert!(symbol["effects"].is_array(), "missing effects for {id}");
        }
        if let Some(shape) = symbol.get("shape") {
            match symbol["kind"].as_str().unwrap() {
                "entity" | "value-object" => assert!(
                    shape["fields"]
                        .as_array()
                        .is_some_and(|fields| !fields.is_empty()),
                    "{id}"
                ),
                "scalar" => assert!(
                    shape["base"].as_str().is_some_and(|base| !base.is_empty()),
                    "{id}"
                ),
                "enum" => assert!(
                    shape["values"]
                        .as_array()
                        .is_some_and(|values| !values.is_empty()),
                    "{id}"
                ),
                _ => panic!("unsupported shape for {id}"),
            }
            shapes += 1;
        }
    }
    assert!(shapes > 0, "missing shape claims");
    if let Some(artifacts) = initial["artifacts"].as_array() {
        for artifact in artifacts {
            assert!(
                owners.contains(artifact["symbol"].as_str().unwrap()),
                "unknown artifact owner"
            );
            assert!(
                artifact["path"]
                    .as_str()
                    .unwrap()
                    .starts_with(".lekalo/generated/"),
                "artifact outside generated home"
            );
        }
    }
    for (name, field) in [
        ("drift-signature", "/symbols/0/signature/inputs"),
        ("drift-effects", "/symbols/0/effects"),
    ] {
        let document = read_json(&format!("{FIXTURES}/{name}.json"))?;
        contracts.validate(BASE, &document)?;
        let original = initial.pointer(field).unwrap();
        let drifted = document.pointer(field).unwrap();
        assert_ne!(
            serde_json::to_string(original)?,
            serde_json::to_string(drifted)?,
            "{name} fixture lost its drift"
        );
    }
    controls(&contracts, &initial)?;
    source_pins()?;

    let registry = read_json("contracts/diagnostic-registry.v0.2.16.json")?;
    let entries = registry["entries"].as_array().unwrap();
    for (prefix, expected) in [("contracted.", 8), ("implementation.", 7)] {
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry["id"].as_str().unwrap().starts_with(prefix))
                .count(),
            expected
        );
    }
    Ok(json!({
        "ok": true, "schema": BASE, "declarationSymbols": symbols.len(),
        "refusalVectors": 6, "registryEntries": entries.len(),
    }))
}
