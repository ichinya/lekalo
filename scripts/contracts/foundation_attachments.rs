use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, sha256, unique_json, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;

fn json_names(path: &str) -> Result<Vec<String>> {
    Ok(fixtures(path)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect())
}

pub fn implementation() -> Result<Value> {
    let schemas = schema_names(&[("implementation", "implementation.schema.v0.2.16.json")])?;
    let root = "tests/fixtures/implementation";
    let valid = format!("{root}/valid");
    let invalid = format!("{root}/invalid");
    let semantic = format!("{root}/semantic");
    let valid_names = json_names(&valid)?;
    let invalid_names = json_names(&invalid)?;
    let mut semantic_cases = 0;
    for name in &valid_names {
        let document = read_json(&format!("{valid}/{name}"))?;
        schemas.validate("implementation", &document)?;
        let contracts = document["contracts"].as_array().unwrap();
        let symbols: Vec<_> = contracts
            .iter()
            .map(|contract| {
                format!(
                    "{}|{}",
                    contract["symbol"].as_str().unwrap(),
                    contract["contract"].as_str().unwrap()
                )
            })
            .collect();
        assert!(
            symbols.windows(2).all(|pair| pair[0] <= pair[1]),
            "contracts not sorted: {name}"
        );
        for contract in contracts {
            let targets: Vec<_> = contract["targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|binding| binding["target"].as_str().unwrap())
                .collect();
            assert!(
                targets.windows(2).all(|pair| pair[0] <= pair[1]),
                "targets not sorted: {name}"
            );
        }
    }
    for name in &invalid_names {
        let document = read_json(&format!("{invalid}/{name}"))?;
        assert!(
            schemas.validate("implementation", &document).is_err(),
            "schema accepted {name}"
        );
    }
    for name in json_names(&semantic)? {
        if name.ends_with(".expect.json") {
            continue;
        }
        let document = read_json(&format!("{semantic}/{name}"))?;
        schemas.validate("implementation", &document)?;
        let basename = name.strip_suffix(".json").unwrap();
        let expected = read_json(&format!("{semantic}/{basename}.expect.json"))?;
        let status = &expected["status"];
        let codes = expected["reasonCodes"]
            .as_array()
            .ok_or("malformed reasonCodes expectation")?;
        assert!(
            status == "valid" || status == "invalid",
            "malformed expectation: {name}"
        );
        if status == "invalid" {
            assert!(!codes.is_empty(), "missing semantic refusal codes: {name}");
        }
        semantic_cases += 1;
    }
    Ok(json!({
        "ok": true, "validator": "boon", "valid": valid_names.len(),
        "invalid": invalid_names.len(), "semantic": semantic_cases,
    }))
}

fn target_document(path: &str) -> Result<Value> {
    unique_json::parse(&fs::read_to_string(repository().join(path))?)
        .map_err(|error| format!("{path}: {error}").into())
}

pub fn target_profile() -> Result<Value> {
    let schemas = schema_names(&[("target-profile", "target-profile.schema.v0.2.16.json")])?;
    let root = "tests/fixtures/target-profile";
    let valid = format!("{root}/valid");
    let invalid = format!("{root}/invalid");
    let semantic = format!("{root}/semantic");
    let valid_names = json_names(&valid)?;
    let invalid_names = json_names(&invalid)?;
    assert!(!valid_names.is_empty(), "no target profile goldens");
    assert!(
        !invalid_names.is_empty(),
        "no target profile refusal vectors"
    );
    for name in &valid_names {
        let document = target_document(&format!("{valid}/{name}"))?;
        schemas.validate("target-profile", &document)?;
    }
    let resolved = read_json(&format!("{valid}/resolved/node-postgres-http.expect.json"))?;
    schemas.validate("target-profile", &resolved)?;
    let digest = Regex::new(r"^sha256:[0-9a-f]{64}$")?;
    for field in ["digest", "source_digest"] {
        assert!(
            resolved[field]
                .as_str()
                .is_some_and(|value| digest.is_match(value)),
            "resolved golden {field}"
        );
    }
    assert!(digest.is_match(&sha256(resolved.to_string())));
    for name in &invalid_names {
        let document = target_document(&format!("{invalid}/{name}"))?;
        assert!(
            schemas.validate("target-profile", &document).is_err(),
            "schema accepted {name}"
        );
    }
    let rule_id = Regex::new(r"^target-profile(?:\.[a-z][a-z0-9-]*)+$")?;
    for name in json_names(&semantic)? {
        if name.ends_with(".expect.json") {
            continue;
        }
        let document = target_document(&format!("{semantic}/{name}"))?;
        schemas.validate("target-profile", &document)?;
        let basename = name.strip_suffix(".json").unwrap();
        let expected = read_json(&format!("{semantic}/{basename}.expect.json"))?;
        assert!(
            expected["rule"]
                .as_str()
                .is_some_and(|rule| rule_id.is_match(rule)),
            "unexpected semantic rule: {name}"
        );
    }
    Ok(json!({
        "ok": true, "schema": "lekalo/target-profile/v0.2.16",
        "validDocuments": valid_names.len(), "refusedVectors": invalid_names.len(), "resolvedGolden": resolved["id"],
    }))
}
