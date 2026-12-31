use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, Result};
use serde_json::{json, Value};

const RESOURCE_KINDS: &[&str] = &[
    "canonical",
    "target-resource",
    "external-service",
    "cache",
    "event",
    "job",
    "output",
    "audit",
];
const EFFECT_KINDS: &[&str] = &[
    "read",
    "create",
    "update",
    "delete",
    "write-field",
    "emit-event",
    "enqueue-job",
    "external-call",
    "cache-read",
    "cache-write",
    "cache-invalidate",
    "publish-output",
    "audit-log",
    "transaction-boundary",
];
const WRITE_ACTIONS: &[&str] = &["set", "clear", "append", "replace", "merge"];
const CONFIDENCES: &[&str] = &["canonical", "verified", "extracted", "inferred", "unknown"];
const DECLARED_ROLES: &[&str] = &["query-reads", "command-effect", "effect-emits"];
const TRUST: &[&str] = &[
    "verified",
    "current",
    "extracted",
    "inferred",
    "stale",
    "unknown",
    "rejected",
];

fn rank(values: &[&str], value: &Value) -> i32 {
    values
        .iter()
        .position(|item| *item == value)
        .map_or(-1, |index| index as i32)
}

fn key(effect: &Value) -> String {
    json!([
        effect["operation"],
        rank(EFFECT_KINDS, &effect["kind"]),
        rank(WRITE_ACTIONS, &effect["action"]),
        rank(RESOURCE_KINDS, &effect["resource"]["kind"]),
        effect["resource"]["id"],
        effect["field"].as_str().unwrap_or(""),
        effect["effect"],
        effect["occurrence"],
    ])
    .to_string()
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[("effects", "effect-graph.schema.v0.2.16.json")])?;
    const DIR: &str = "tests/fixtures/effects/golden";
    let mut goldens = 0;
    let mut effects_seen = 0;
    for name in fixtures(DIR)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
    {
        let graph = read_json(&format!("{DIR}/{name}"))?;
        schemas
            .validate("effects", &graph)
            .map_err(|error| format!("{name}: {error}"))?;
        let effects = graph["effects"].as_array().unwrap();
        let metadata = &graph["metadata"];
        assert_eq!(
            metadata["effectCount"],
            effects.len(),
            "{name}: effect count"
        );
        let sum = metadata["declaredCount"].as_u64().unwrap()
            + metadata["detectedCount"].as_u64().unwrap();
        assert_eq!(
            metadata["effectCount"], sum,
            "{name}: declared and detected count"
        );
        let keys: Vec<_> = effects.iter().map(key).collect();
        assert!(
            keys.windows(2).all(|pair| pair[0] < pair[1]),
            "{name}: effects must be unique and in canonical order"
        );
        for effect in effects {
            let kind = effect["kind"].as_str().unwrap();
            assert_eq!(
                kind == "write-field",
                !effect["action"].is_null(),
                "{name}: write actions belong to field writes"
            );
            if kind == "transaction-boundary" {
                assert_eq!(
                    effect["resource"]["kind"], "canonical",
                    "{name}: boundary subject"
                );
            }
            let provenance = &effect["provenance"];
            let confidence = effect["confidence"].as_str().unwrap();
            if provenance["type"] == "canonical-ir" {
                assert_eq!(confidence, "canonical", "{name}: declared confidence");
                assert!(
                    DECLARED_ROLES.contains(&provenance["role"].as_str().unwrap()),
                    "{name}: declared role"
                );
            } else {
                assert_ne!(confidence, "canonical", "{name}: detected confidence");
                assert!(
                    TRUST.contains(&provenance["trust"].as_str().unwrap()),
                    "{name}: detected trust"
                );
            }
            assert!(CONFIDENCES.contains(&confidence), "{name}: confidence");
            match kind {
                "write-field" => assert!(!effect["field"].is_null(), "{name}: missing write field"),
                "create" | "delete" => assert!(
                    effect["field"].is_null(),
                    "{name}: entity effect has a field"
                ),
                _ => {}
            }
            effects_seen += 1;
        }
        goldens += 1;
    }
    assert!(goldens > 0, "missing effect goldens");
    Ok(json!({"ok": true, "validator": "boon", "goldens": goldens, "effects": effects_seen}))
}
