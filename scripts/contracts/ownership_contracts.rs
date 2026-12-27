use crate::harness::{load_contracts, repository, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::{fs, path::PathBuf};

pub const FAMILIES: &[&str] = &[
    "ownership-transition-request",
    "ownership-transition-plan",
    "ownership-verification",
    "ownership-transition-receipt",
    "ownership-state",
    "ownership-journal",
    "ownership-rollback-plan",
    "ownership-status",
    "ownership-trace",
];
const PATH_PATTERN: &str =
    r"^(?!.*(?:^|/)(?:\.\.?|\.git|\.bb)(?:/|$))(?:[A-Za-z0-9_.@-]+/)*[A-Za-z0-9_.@-]+$";

pub fn portable_patterns(schema: &mut Value) {
    match schema {
        Value::Object(object) => {
            if object.get("pattern").and_then(Value::as_str) == Some(PATH_PATTERN) {
                // The positive pattern admits only single-line ASCII paths. On
                // those strings the old lookahead rejects precisely the segments
                // matched by this separate, unanchored negative assertion.
                object.insert(
                    "pattern".into(),
                    json!("^(?:[A-Za-z0-9_.@-]+/)*[A-Za-z0-9_.@-]+$"),
                );
                let forbidden = json!({"pattern": r"(?:^|/)(?:\.\.?|\.git|\.bb)(?:/|$)"});
                assert!(object.insert("not".into(), forbidden).is_none());
            }
            for value in object.values_mut() {
                portable_patterns(value);
            }
        }
        Value::Array(values) => {
            for value in values {
                portable_patterns(value);
            }
        }
        _ => {}
    }
}

fn object(properties: Value) -> Value {
    let names: Vec<_> = properties.as_object().unwrap().keys().collect();
    json!({"type": "object", "additionalProperties": false, "required": names, "properties": properties})
}

fn list(items: Value, bound: usize) -> Value {
    json!({"type": "array", "items": items, "maxItems": bound})
}

fn nullable(value: &Value) -> Value {
    json!({"anyOf": [value, {"type": "null"}]})
}

fn header(family: &str) -> Value {
    json!({"const": format!("lekalo/{family}/v1.0.0")})
}

fn definitions() -> Vec<(&'static str, Value)> {
    let string = json!({"type": "string", "maxLength": 1024});
    let token = json!({"type": "string", "minLength": 1, "maxLength": 256, "pattern": "^[A-Za-z0-9_.:/@-]+$"});
    let path = json!({
        "type": "string", "minLength": 1, "maxLength": 256,
        "pattern": PATH_PATTERN
    });
    let digest = json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"});
    let mode = json!({"enum": ["observed", "contracted", "managed"]});
    let phase = json!({"enum": ["publishing", "restoring"]});
    let receipt_state = json!({"enum": ["committed", "replayed", "rolled-back"]});
    let observation = object(json!({
        "scenario": token, "output": {}, "error": {}, "state": {}, "effects": list(json!({}), 512),
        "authorization": {}, "transaction": {}
    }));
    let mut expected = list(observation, 128);
    expected["minItems"] = json!(1);
    let runner = object(json!({
        "program": {"enum": ["node", "python", "python3", "deno", "bun"]},
        "digest": digest, "args": list(string, 64), "expected": expected
    }));
    let binding = object(json!({"symbol": token, "path": path, "nativeSymbol": token}));
    let claim = object(
        json!({"binding": binding, "digest": digest, "lifecycle": {"enum": ["generated", "scaffolded"]}}),
    );
    let pin = object(json!({"path": path, "digest": nullable(&digest)}));
    let request = object(json!({
        "schemaVersion": header(FAMILIES[0]), "module": token, "symbol": nullable(&token),
        "to": mode, "inputs": list(path.clone(), 512), "coverage": nullable(&path),
        "declaration": nullable(&path), "unknownBehavior": list(token.clone(), 512), "runner": runner
    }));
    let content = nullable(&json!({"type": "string", "maxLength": 8388608}));
    let edit = object(json!({
        "path": path, "before": nullable(&digest), "after": nullable(&digest),
        "beforeContent": content, "content": content
    }));
    let semantic = object(json!({
        "kind": {"const": "ownership.mode-changed"}, "subject": token, "from": mode, "to": mode
    }));
    let plan = object(json!({
        "schemaVersion": header(FAMILIES[1]), "planDigest": digest, "project": token,
        "request": request, "from": mode, "inputs": list(pin.clone(), 512),
        "baseline": list(binding.clone(), 512), "candidate": list(binding, 512),
        "edits": list(edit, 512), "claims": list(claim.clone(), 512), "semanticDiff": list(semantic.clone(), 512)
    }));
    let verification = object(json!({
        "schemaVersion": header(FAMILIES[2]), "planDigest": digest, "runnerDigest": digest,
        "verdict": {"enum": ["match", "mismatch"]},
        "observations": list(object(json!({
            "scenario": token, "baselineDigest": nullable(&digest),
            "candidateDigest": nullable(&digest), "expectedDigest": digest
        })), 128),
        "counterexample": nullable(&token)
    }));
    let receipt = object(json!({
        "schemaVersion": header(FAMILIES[3]), "planDigest": digest, "project": token,
        "state": receipt_state, "module": token, "symbol": nullable(&token), "from": mode, "to": mode,
        "verification": verification, "files": list(pin.clone(), 512), "rollback": digest,
        "previousReceipt": nullable(&digest)
    }));
    let assignment = object(json!({
        "module": token, "symbol": nullable(&token), "mode": mode, "transition": digest,
        "artifacts": list(claim, 512)
    }));
    let state = object(json!({
        "schemaVersion": header(FAMILIES[4]),
        "pending": nullable(&object(json!({
            "planDigest": digest, "journalDigest": digest, "phase": phase, "baseDigest": nullable(&digest)
        }))),
        "assignments": list(assignment.clone(), 512)
    }));
    let journal = object(json!({
        "schemaVersion": header(FAMILIES[5]), "phase": phase, "plan": plan, "verification": verification
    }));
    let rollback = object(json!({
        "schemaVersion": header(FAMILIES[6]), "planDigest": digest, "phase": token, "files": list(path, 512)
    }));
    let status = object(json!({
        "schemaVersion": header(FAMILIES[7]), "project": token,
        "evidenceBasis": {"const": "declared-ownership"},
        "legacy": list(object(json!({"module": token, "mode": mode})), 512),
        "assignments": list(assignment, 512)
    }));
    let trace = object(json!({
        "schemaVersion": header(FAMILIES[8]), "authority": {"const": "derived"},
        "project": token, "planDigest": digest, "requestDigest": digest, "subject": token,
        "from": mode, "to": mode, "state": receipt_state, "current": {"type": "boolean"},
        "semanticDiff": list(semantic, 512), "inputs": list(pin.clone(), 512),
        "verification": verification, "files": list(pin, 512), "rollback": digest,
        "receiptDigest": digest, "previousReceipt": nullable(&digest)
    }));
    FAMILIES
        .iter()
        .copied()
        .zip([
            request,
            plan,
            verification,
            receipt,
            state,
            journal,
            rollback,
            status,
            trace,
        ])
        .map(|(family, body)| {
            let mut schema = json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "$id": format!("https://lekalo.dev/contracts/{family}.schema.v1.0.0.json")
            });
            schema
                .as_object_mut()
                .unwrap()
                .extend(body.as_object().unwrap().clone());
            (family, schema)
        })
        .collect()
}

fn schema_path(family: &str) -> PathBuf {
    repository()
        .join("contracts")
        .join(format!("{family}.schema.v1.0.0.json"))
}

pub fn write() -> Result<()> {
    for (family, schema) in definitions() {
        let bytes = serde_json::to_string_pretty(&schema)? + "\n";
        fs::write(schema_path(family), bytes)?;
    }
    Ok(())
}

fn diagnostic_union() -> Result<usize> {
    const PREFIXES: &[&str] = &[
        "format.",
        "adoption.",
        "portability.",
        "worklog-changelog.",
        "managed.",
        "module-api.",
        "tasklink.",
        "search.",
        "change.",
        "watch.",
        "fix.",
        "mcp.",
        "explain.",
        "ownership.",
        "runtime.",
    ];
    let read = |version| -> Result<Value> {
        let path = repository()
            .join("contracts")
            .join(format!("diagnostic-registry.v{version}.json"));
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    };
    let before = read("0.6.5")?;
    let after = read("0.8.0")?;
    let before = before["entries"].as_array().unwrap();
    let after = after["entries"].as_array().unwrap();
    let entries: BTreeMap<_, _> = after
        .iter()
        .map(|entry| (entry["id"].as_str().unwrap(), entry))
        .collect();
    assert_eq!(entries.len(), after.len(), "duplicate rule ID");
    let codes: BTreeSet<_> = after
        .iter()
        .map(|entry| entry["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes.len(), after.len(), "duplicate diagnostic code");
    let mut unchanged = BTreeSet::new();
    for entry in before {
        let id = entry["id"].as_str().unwrap();
        assert_eq!(
            entries.get(id),
            Some(&entry),
            "predecessor missing or changed: {id}"
        );
        unchanged.insert(id);
    }
    let mut owned = 0;
    for id in entries.keys().filter(|id| !unchanged.contains(*id)) {
        assert!(
            PREFIXES.iter().any(|prefix| id.starts_with(prefix)),
            "foreign-family addition: {id}"
        );
        owned += usize::from(id.starts_with("ownership."));
    }
    assert_eq!(owned, 12, "own-family addition count");
    assert!(
        after
            .windows(2)
            .all(|pair| pair[0]["id"].as_str() < pair[1]["id"].as_str()),
        "registry must be sorted"
    );
    assert_eq!(
        entries
            .keys()
            .filter(|id| id.starts_with("ownership."))
            .count(),
        12
    );
    Ok(owned)
}

pub fn verify() -> Result<Value> {
    for (family, expected) in definitions() {
        let actual: Value = serde_json::from_slice(&fs::read(schema_path(family))?)?;
        assert_eq!(actual, expected, "contract drift: {family}");
    }
    let contracts = load_contracts(repository(), FAMILIES)?;
    let document = json!({
        "schemaVersion": "lekalo/ownership-transition-request/v1.0.0",
        "module": "planner", "symbol": null, "to": "contracted",
        "inputs": ["runner.mjs"], "coverage": null, "declaration": "declaration.json", "unknownBehavior": [],
        "runner": {"program": "node", "digest": format!("sha256:{}", "a".repeat(64)), "args": ["runner.mjs"],
            "expected": [{"scenario": "planner.focus", "output": {"id": "t-1"}, "error": null,
                "state": null, "effects": [], "authorization": null, "transaction": null}]
        }
    });
    let request = FAMILIES[0];
    contracts.validate(request, &document)?;
    let mut missing = document.clone();
    missing.as_object_mut().unwrap().remove("symbol");
    contracts.rejects(request, &missing);
    let mut extra = document.clone();
    extra["extra"] = json!(true);
    contracts.rejects(request, &extra);
    let controls = [
        ("/runner/program", json!("shell")),
        ("/runner/digest", json!("latest")),
        ("/runner/expected", json!([])),
        ("/inputs", json!(vec!["runner.mjs"; 513])),
        ("/inputs", json!(["../outside"])),
        ("/inputs", json!(["C:/outside"])),
        ("/inputs", json!([".git/config"])),
        ("/inputs", json!([".bb/notes"])),
        (
            "/schemaVersion",
            json!("lekalo/ownership-transition-request/v2.0.0"),
        ),
    ];
    let negative_count = controls.len() + 4;
    for (pointer, value) in controls {
        let mut invalid = document.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        contracts.rejects(request, &invalid);
    }
    let mut extra = document.clone();
    extra["runner"]["expected"][0]["extra"] = json!(true);
    contracts.rejects(request, &extra);
    let mut missing = document;
    missing["runner"]["expected"][0]
        .as_object_mut()
        .unwrap()
        .remove("transaction");
    contracts.rejects(request, &missing);
    Ok(json!({
        "ok": true, "gate": "ownership-contracts", "families": FAMILIES.len(),
        "negativeControls": negative_count, "diagnostics": diagnostic_union()?
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_paths_reject_reserved_segments_at_any_depth() -> Result<()> {
        let contracts = load_contracts(repository(), &[FAMILIES[0]])?;
        let mut document = json!({
            "schemaVersion": "lekalo/ownership-transition-request/v1.0.0",
            "module": "planner", "symbol": null, "to": "contracted",
            "inputs": [], "coverage": null, "declaration": null, "unknownBehavior": [],
            "runner": {"program": "node", "digest": format!("sha256:{}", "a".repeat(64)), "args": [],
                "expected": [{"scenario": "planner.focus", "output": null, "error": null,
                    "state": null, "effects": [], "authorization": null, "transaction": null}]
            }
        });
        for path in [
            "src/runner.mjs",
            ".gitignore",
            "src/.bbx/runner.mjs",
            "a/.git-config",
            "src/...",
        ] {
            document["inputs"] = json!([path]);
            contracts.validate(FAMILIES[0], &document)?;
        }
        for path in [
            ".",
            "..",
            ".git",
            ".bb",
            "src/./runner.mjs",
            "src/../runner.mjs",
            "src/.git/config",
            "src/.bb",
            "/runner.mjs",
            "src//runner.mjs",
            "runner.mjs\n",
        ] {
            document["inputs"] = json!([path]);
            contracts.rejects(FAMILIES[0], &document);
        }
        Ok(())
    }
}
