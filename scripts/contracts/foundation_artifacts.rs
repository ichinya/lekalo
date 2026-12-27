use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{repository, sha256, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

fn key(artifact: &Value) -> (&str, &str, &str) {
    (
        artifact["semantic_owner"].as_str().unwrap(),
        artifact["path"].as_str().unwrap(),
        artifact["artifact_kind"].as_str().unwrap(),
    )
}

fn entry_key(entry: &Value) -> String {
    format!(
        "{:010}\0{:010}\0{}",
        entry["start"].as_u64().unwrap(),
        entry["end"].as_u64().unwrap(),
        entry["semantic_id"].as_str().unwrap()
    )
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn invariant(document: &Value) -> Option<&'static str> {
    let artifacts = list(&document["artifacts"]);
    if artifacts
        .windows(2)
        .any(|pair| key(&pair[0]) >= key(&pair[1]))
    {
        return Some("artifacts-unsorted-or-duplicate");
    }
    let keys: BTreeSet<_> = artifacts.iter().map(key).collect();
    let maps = list(&document["source_maps"]);
    if maps
        .windows(2)
        .any(|pair| key(&pair[0]["artifact"]) >= key(&pair[1]["artifact"]))
    {
        return Some("maps-unsorted-or-duplicate");
    }
    for map in maps {
        if !keys.contains(&key(&map["artifact"])) {
            return Some("map-without-artifact");
        }
        let entries = list(&map["entries"]);
        if entries
            .windows(2)
            .any(|pair| entry_key(&pair[0]) >= entry_key(&pair[1]))
        {
            return Some("map-entries-unsorted");
        }
        if entries
            .iter()
            .any(|entry| entry["start"].as_u64().unwrap() >= entry["end"].as_u64().unwrap())
        {
            return Some("map-range-reversed");
        }
        if entries.windows(2).any(|pair| {
            pair[0]["semantic_id"] == pair[1]["semantic_id"]
                && pair[1]["start"].as_u64().unwrap() < pair[0]["end"].as_u64().unwrap()
        }) {
            return Some("map-range-overlap");
        }
    }
    for artifact in artifacts {
        let refs = list(&artifact["input_refs"]);
        if refs
            .windows(2)
            .any(|pair| pair[0].as_str() >= pair[1].as_str())
        {
            return Some("input-refs-unsorted-or-duplicate");
        }
        let policy = match artifact["lifecycle"].as_str() {
            Some("generated") => "on-input-change",
            Some("scaffolded") => "once",
            Some("checked") => "validate-only",
            Some("external") => "reference-only",
            Some("custom") => "manual-only",
            _ => return Some("policy-lifecycle-mismatch"),
        };
        if artifact["regeneration_policy"] != policy {
            return Some("policy-lifecycle-mismatch");
        }
    }
    None
}

fn read(directory: &str, name: &str) -> Result<(Vec<u8>, Value)> {
    let bytes = fs::read(repository().join(directory).join(name))?;
    let document = serde_json::from_slice(&bytes)?;
    Ok((bytes, document))
}

pub fn verify() -> Result<Value> {
    const VALID: &str = "tests/fixtures/artifacts/wire/valid";
    const INVALID: &str = "tests/fixtures/artifacts/wire/invalid";
    let schemas = schema_names(&[("artifact", "artifact-manifest.schema.v0.2.16.json")])?;
    let valid: Vec<_> = fixtures(VALID)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect();
    let invalid: Vec<_> = fixtures(INVALID)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect();
    assert!(
        !valid.is_empty() && !invalid.is_empty(),
        "fixture matrix is empty"
    );
    for name in &valid {
        let (bytes, document) = read(VALID, name)?;
        schemas
            .validate("artifact", &document)
            .map_err(|error| format!("{name}: {error}"))?;
        assert_eq!(invariant(&document), None, "{name}: manifest invariant");
        assert_eq!(
            bytes,
            (canonical(&document) + "\n").as_bytes(),
            "{name}: noncanonical fixture"
        );
    }
    for name in &invalid {
        let (_, document) = read(INVALID, name)?;
        if schemas.validate("artifact", &document).is_err() || invariant(&document).is_some() {
            continue;
        }
        let mut projection = document.clone();
        projection
            .as_object_mut()
            .unwrap()
            .shift_remove("manifest_digest");
        assert_ne!(
            document["manifest_digest"],
            sha256(canonical(&projection)),
            "{name}: invalid artifact manifest admitted"
        );
    }
    Ok(json!({
        "ok": true, "validator": "boon", "valid": valid.len(),
        "invalid": invalid.len(), "checked": valid.len() + invalid.len(),
    }))
}
