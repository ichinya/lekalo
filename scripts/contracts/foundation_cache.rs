use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{read_json, sha256, Result};
use serde_json::{json, Value};

const RECORD_KINDS: &[&str] = &[
    "source",
    "parsed-fragment",
    "ir-fragment",
    "graph-fragment",
    "effect-fragment",
    "adapter-capability",
    "adapter-result",
    "artifact-manifest-key",
    "context-key",
];
const HEALTH: &[&str] = &[
    "ok",
    "empty",
    "missing",
    "disabled",
    "corrupt",
    "quarantined",
    "locked",
    "unreadable",
];

fn digest(value: &Value) -> String {
    sha256(canonical(value))
}

pub fn verify() -> Result<Value> {
    let contracts = schema_names(&[("cache", "cache.schema.v0.2.16.json")])?;
    let records = fixtures("tests/fixtures/cache/records")?;
    for name in &records {
        let doc = read_json(&format!("tests/fixtures/cache/records/{name}"))?;
        contracts
            .validate("cache", &doc)
            .map_err(|error| format!("{name}: {error}"))?;
        assert_eq!(doc["keyDigest"], digest(&doc["key"]), "{name}: key digest");
        assert_eq!(
            doc["payloadDigest"],
            digest(&doc["payload"]["value"]),
            "{name}: payload digest"
        );
        assert!(
            RECORD_KINDS.contains(&doc["recordKind"].as_str().unwrap()),
            "{name}: unknown record kind"
        );
        let wire = doc.to_string();
        for forbidden in [
            "C:\\",
            "/home/",
            "file://",
            "createdAt",
            "mtime",
            "timestamp",
        ] {
            assert!(
                !wire.contains(forbidden),
                "{name}: forbidden wire content {forbidden}"
            );
        }
    }
    let invalid = fixtures("tests/fixtures/cache/invalid")?;
    for name in &invalid {
        let doc = read_json(&format!("tests/fixtures/cache/invalid/{name}"))?;
        contracts.rejects("cache", &doc);
    }
    let health = fixtures("tests/fixtures/cache/health")?;
    for name in &health {
        let doc = read_json(&format!("tests/fixtures/cache/health/{name}"))?;
        contracts
            .validate("cache", &doc)
            .map_err(|error| format!("{name}: {error}"))?;
        assert!(
            HEALTH.contains(&doc["state"].as_str().unwrap()),
            "{name}: unknown health state"
        );
    }
    assert!(records.len() >= 5);
    assert!(!invalid.is_empty());
    assert!(!health.is_empty());
    Ok(
        json!({"gate": "lekalo-cache-contracts", "schema": "lekalo/cache/v0.2.16", "validator": "boon",
        "validRecords": records.len(), "rejectedVectors": invalid.len(), "healthProjections": health.len()}),
    )
}
