use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, sha256, Result};
use serde_json::{json, Value};
use std::fs;

const SCHEMA: &str = "client-sdk.schema.v0.4.0.json";
const ROOT: &str = "tests/fixtures/client-sdk";

fn camel(symbol: &str) -> String {
    let mut segments = symbol.split('.');
    let mut name = segments.next().unwrap_or_default().to_owned();
    for segment in segments {
        for word in segment.split('_') {
            let mut letters = word.chars();
            if let Some(first) = letters.next() {
                name.extend(first.to_uppercase());
                name.push_str(letters.as_str());
            }
        }
    }
    name
}

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn retry_recommendation(error: &Value) -> &'static str {
    match error["retry"]["policy"].as_str().unwrap() {
        "never" => "never",
        "safe" => {
            let read_only = matches!(error["effect"].as_str(), Some("none" | "read"));
            if read_only || error["idempotency"] == "guaranteed" {
                "safe"
            } else {
                "never"
            }
        }
        _ => match error["retry"]["condition"].as_str() {
            Some("reconciliation") => "reconciliation-only",
            Some("idempotency-key")
                if matches!(
                    error["idempotency"].as_str(),
                    Some("key-required" | "guaranteed")
                ) =>
            {
                "key-required"
            }
            _ => "never",
        },
    }
}

fn semantic_projection(operations: &[Value]) -> Result<()> {
    let attachment = read_json("tests/fixtures/transport-http/valid/planner.transport.json")?;
    let registry = read_json("contracts/error-registry.v0.2.16.json")?;
    // This YAML fixture uses the JSON subset of the Model document grammar.
    let bindings =
        read_json("tests/fixtures/transport-http/project/lekalo/modules/planner/bindings.yaml")?;
    let endpoints = rows(&attachment, "endpoints");
    assert_eq!(operations.len(), endpoints.len(), "SDK endpoint coverage");
    for operation in operations {
        let id = operation["endpoint"].as_str().unwrap();
        let endpoint = rows(&bindings, "definitions")
            .iter()
            .find(|row| row["kind"] == "endpoint" && row["id"] == id)
            .ok_or_else(|| format!("unjoined endpoint {id}"))?;
        for field in ["method", "path", "invokes"] {
            assert_eq!(operation[field], endpoint[field], "{id}: {field}");
        }
        assert!(
            operation["ident"] == operation["operationId"] || operation["ident"] == camel(id),
            "{id}: SDK identity"
        );
        let transport = endpoints
            .iter()
            .find(|row| row["endpoint"] == id)
            .ok_or_else(|| format!("{id}: missing endpoint attachment"))?;
        for error in rows(operation, "errors") {
            let code = error["error"].as_str().unwrap();
            let contract = rows(&registry, "errors")
                .iter()
                .find(|row| row["id"] == code)
                .ok_or_else(|| format!("unregistered SDK error {code}"))?;
            for field in ["code", "category"] {
                assert_eq!(contract[field], error[field], "{code}: {field}");
            }
            if let Some(wire) = rows(transport, "errors")
                .iter()
                .find(|row| row["error"] == code)
            {
                assert_eq!(error["status"], wire["status"], "{code}: HTTP status");
            }
            let fields = rows(&contract["payload"], "fields");
            for field in rows(error, "payload") {
                assert!(
                    fields.iter().any(
                        |entry| entry["name"] == field["name"] && entry["exposure"] == "public"
                    ),
                    "{code}: private payload field {}",
                    field["name"]
                );
            }
            assert_eq!(
                error["retry"],
                retry_recommendation(contract),
                "{code}: retry policy"
            );
        }
    }
    Ok(())
}

pub fn verify() -> Result<Value> {
    let schema = read_json(&format!("contracts/{SCHEMA}"))?;
    assert_eq!(schema["$id"], format!("https://dev.lekalo/{SCHEMA}"));
    assert_eq!(
        schema["properties"]["schemaVersion"]["const"],
        "lekalo/client-sdk/v0.4.0"
    );
    assert_eq!(
        schema["properties"]["identity"]["const"],
        "dev.lekalo.client-sdk@0.4.0"
    );
    let schemas = schema_names(&[("sdk", SCHEMA)])?;
    let folder = repository().join(ROOT).join("golden");
    let text = fs::read_to_string(folder.join("planner.expect.json"))?;
    let golden: Value = serde_json::from_str(&text)?;
    schemas.validate("sdk", &golden)?;
    assert_eq!(
        canonical(&golden),
        text.trim_end(),
        "noncanonical client SDK golden"
    );
    let digest = fs::read_to_string(folder.join("planner.expect.digest.txt"))?;
    assert_eq!(digest.trim(), sha256(text), "client SDK golden digest");
    let operations = rows(&golden, "operations");
    semantic_projection(operations)?;

    let folder = format!("{ROOT}/invalid");
    let vectors = fixtures(&folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !name.ends_with(".expect.json"))
        .collect::<Vec<_>>();
    for name in &vectors {
        let base = name.strip_suffix(".json").unwrap();
        let expected = read_json(&format!("{folder}/{base}.expect.json"))?;
        assert_eq!(expected["schema"], SCHEMA, "{name}");
        let vector = read_json(&format!("{folder}/{name}"))?;
        let errors = schemas.rejection_details("sdk", &vector)?;
        let detail = expected["detail"].as_str().unwrap();
        let signalled = errors["errors"].as_array().unwrap().iter().any(|error| {
            let rule = error["keywordLocation"].as_str().unwrap_or_default();
            if detail == "additionalProperties" {
                rule.ends_with("/additionalProperty")
            } else {
                error.to_string().contains(detail)
            }
        });
        assert!(signalled, "{name}: expected {detail}, got {errors}");
    }
    Ok(json!({
        "ok":true,"validator":"boon","operations":operations.len(),
        "types":rows(&golden,"types").len(),"invalidVectors":vectors.len(),
    }))
}
