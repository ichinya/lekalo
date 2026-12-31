use crate::{read, reference, save, strings, DIALECT};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};

const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const STATUSES: [&str; 6] = [
    "valid",
    "invalid",
    "denied",
    "unsupported",
    "unavailable",
    "unsupported-version",
];

fn object(properties: Value, required: Option<&[&str]>) -> Value {
    let required = match required {
        Some(required) => required.to_vec(),
        None => properties
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect(),
    };
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn array(items: Value, maximum: usize) -> Value {
    json!({"type": "array", "items": items, "maxItems": maximum})
}

fn string(maximum: usize) -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": maximum})
}

fn count(minimum: u64, maximum: u64) -> Value {
    json!({"type": "integer", "minimum": minimum, "maximum": maximum})
}

fn counter() -> Value {
    count(0, SAFE_INTEGER)
}

fn token() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 256, "pattern": r"^[a-z][a-z0-9_-]*(\.[a-z][a-z0-9_-]*)*$"})
}

fn path() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 4096,
        "pattern": r"^(?:\.lekalo/)?[a-z0-9][a-z0-9._-]*(/[a-z0-9._-]+)*$",
        "not": {"pattern": r"(^|/)\.\.?(/|$)"}})
}

fn digest() -> Value {
    json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"})
}

fn nested(mut schema: Value, prefix: &str) -> Value {
    fn rewrite(value: &mut Value, prefix: &str) {
        match value {
            Value::Array(values) => values.iter_mut().for_each(|item| rewrite(item, prefix)),
            Value::Object(object) => {
                if let Some(path) = object
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|path| path.strip_prefix("#/"))
                {
                    object["$ref"] = json!(format!("{prefix}/{path}"));
                }
                object.values_mut().for_each(|item| rewrite(item, prefix));
            }
            _ => {}
        }
    }

    let document = schema.as_object_mut().unwrap();
    document.shift_remove("$id");
    document.shift_remove("$schema");
    rewrite(&mut schema, prefix);
    schema
}

fn receipt_pins() -> Value {
    let model_version = json!({"enum": ["0.2.16", "0.8.0"]});
    let adapter = object(
        json!({
            "target": token(), "id": token(), "version": {"type": "string", "minLength": 1, "maxLength": 64,
                "pattern": r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?$"},
            "digest": digest(), "declaredDigest": digest(), "entryDigest": digest(), "capabilityDigest": digest(),
            "protocolVersion": {"enum": ["0.3.2", "0.6.4", "0.8.0"]}, "profile": token(),
            "work": array(object(json!({
                "scope": {"enum": ["module", "global"]}, "module": token(),
                "state": {"enum": ["executed", "reused"]},
                "sourceRevision": digest(), "selectionDigest": digest(),
            }), Some(&["scope", "state", "sourceRevision", "selectionDigest"])), 4097),
        }),
        Some(&[
            "target",
            "id",
            "version",
            "digest",
            "declaredDigest",
            "entryDigest",
            "capabilityDigest",
            "protocolVersion",
        ]),
    );
    object(
        json!({
            "modelVersion": model_version, "registryVersion": {"const": "0.8.0"},
            "versions": object(json!({
                "core": {"const": "0.8.0"}, "ir": model_version, "graph": model_version, "impact": model_version,
                "validationProfile": {"const": "0.6.4"}, "diagnostic": {"const": "lekalo/diagnostic/v0.2.16"},
                "artifactManifest": {"const": "lekalo/artifact-manifest/v0.2.16"}, "lock": {"const": "lekalo/lock/v0.3.2"},
                "targetProtocol": {"const": "0.3.2"}, "targetCapabilities": {"const": "dev.lekalo.target-capabilities@0.6.4"},
            }), None),
            "revisions": object(json!({
                "modelDigest": digest(), "irDigest": digest(), "sourceMapDigest": digest(), "graphDigest": digest(),
                "lockDigest": digest(), "lockInputDigest": digest(), "profileDigest": digest(), "manifestInputDigest": digest(),
            }), Some(&[])),
            "adapters": array(adapter, 8),
        }),
        Some(&["registryVersion", "versions", "revisions", "adapters"]),
    )
}

fn receipt(impact: Value, successor_impact: Value) -> Result<Value> {
    let mut result = json!({
        "$schema": DIALECT,
        "$id": "dev.lekalo.watch-result@0.8.0",
        "title": "Atomic watch diagnostic replacement v0.8.0",
    });
    let properties = json!({
        "schemaVersion": {"const": "lekalo/watch-result/v0.8.0"},
        "identity": {"const": "dev.lekalo.watch-result@0.8.0"},
        "status": {"enum": STATUSES}, "diagnosticsMode": {"const": "replace"},
        "sourceRevision": digest(), "previousSourceRevision": digest(),
        "diagnostics": array(reference("diagnostic"), 512),
        "stages": array(object(json!({
            "stage": {"enum": ["validate", "impact", "generate-check", "target-scan", "lock-preflight"]},
            "state": {"enum": ["executed", "reused", "not-requested", "unavailable"]},
            "coverage": {"enum": ["complete", "partial", "unsupported"]}, "reason": string(128),
        }), Some(&["stage", "state", "coverage"])), 16),
        "changedInputs": array(object(json!({
            "path": path(), "kind": {"enum": ["created", "modified", "deleted"]},
            "oldSha256": digest(), "newSha256": digest(), "renameOf": path(), "class": {"enum": ["semantic", "generated"]},
        }), Some(&["path", "kind", "class"])), 4096),
        "affected": object(json!({
            "scope": {"enum": ["selective", "full"]}, "reason": {"enum": ["baseline", "project-input", "target-input",
                "unknown-owner", "recovery", "pending-overflow", "parse-invalid", "no-cache", "graph-unavailable"]},
            "modules": array(token(), 4096),
        }), Some(&["scope", "modules"])),
        "work": array(object(json!({"module": token(), "sha256": digest(), "state": {"enum": ["executed", "reused"]}}), None), 4096),
        "counts": object(json!({"diagnostics": counter(), "executedUnits": counter(),
            "reusedUnits": counter(), "changedFiles": counter()}), None),
        "capsuleInvalidations": array(token(), 128),
        "pins": receipt_pins(),
        "impact": {"oneOf": [reference("impact"), reference("successorImpact")]},
        "drift": object(json!({"verdict": {"enum": ["clean", "reported"]}, "clean": counter(), "stale": counter(),
            "manualDrift": counter(), "missing": counter(), "orphan": counter(), "reported": counter(), "findings": counter()}), None),
        "pipelineCounts": object(json!({"decodedDocuments": counter(), "reusedDocuments": counter(),
            "decodedDefinitions": counter(), "reusedDefinitions": counter(), "emittedGraphUnits": counter(),
            "reusedGraphUnits": counter(), "assembledGraphNodes": counter(), "assembledGraphEdges": counter(), "graphCyclePasses": counter()}), None),
    });
    let shape = object(
        properties,
        Some(&[
            "schemaVersion",
            "identity",
            "status",
            "diagnosticsMode",
            "sourceRevision",
            "diagnostics",
            "stages",
            "changedInputs",
            "affected",
            "work",
            "counts",
            "capsuleInvalidations",
            "pins",
        ]),
    );
    result
        .as_object_mut()
        .unwrap()
        .extend(shape.as_object().unwrap().clone());

    let version_match = |version, impact| {
        json!({
            "if": {"type": "object", "properties": {
                "pins": {"type": "object", "properties": {"modelVersion": {"const": version}}, "required": ["modelVersion"]},
            }, "required": ["pins"]},
            "then": {"type": "object", "properties": {
                "pins": {"type": "object", "properties": {"versions": {"type": "object", "properties": {
                    "ir": {"const": version}, "graph": {"const": version}, "impact": {"const": version},
                }}}},
                "impact": reference(impact),
            }},
        })
    };
    // A parse refusal has no current Model pin and cannot publish an impact.
    result["allOf"] = json!([
        version_match("0.2.16", "impact"),
        version_match("0.8.0", "successorImpact"),
        {
            "if": {"type": "object", "properties": {"pins": {"type": "object",
                "not": {"type": "object", "properties": {"modelVersion": {}}, "required": ["modelVersion"]}}}},
            "then": {"type": "object", "not": {"type": "object", "properties": {"impact": {}}, "required": ["impact"]},
                "properties": {"pins": {"type": "object", "properties": {"versions": {"type": "object", "properties": {
                    "ir": {"const": "0.2.16"}, "graph": {"const": "0.2.16"}, "impact": {"const": "0.2.16"},
                }}}}},
            },
        },
    ]);
    result["$defs"] = json!({
        "diagnostic": nested(read("contracts/diagnostic.schema.v0.2.16.json")?, "#/$defs/diagnostic"),
        "impact": nested(impact, "#/$defs/impact"),
        "successorImpact": nested(successor_impact, "#/$defs/successorImpact"),
    });
    Ok(result)
}

fn transition(kind: &str, fields: Value, required: Option<&[&str]>) -> Value {
    let mut common = json!({
        "schemaVersion": {"const": "lekalo/watch-event/v0.8.0"},
        "identity": {"const": "dev.lekalo.watch-event@0.8.0"},
        "sequence": count(1, SAFE_INTEGER),
        "sessionId": {"type": "string", "minLength": 1, "maxLength": 64, "pattern": "^[a-zA-Z0-9-]+$"},
        "event": {"const": kind},
    });
    let properties = common.as_object_mut().unwrap();
    let mut mandatory: Vec<_> = properties.keys().cloned().collect();
    let fields = fields.as_object().unwrap();
    match required {
        Some(required) => mandatory.extend(required.iter().map(|name| (*name).to_owned())),
        None => mandatory.extend(fields.keys().cloned()),
    }
    properties.extend(fields.clone());
    let mandatory: Vec<_> = mandatory.iter().map(String::as_str).collect();
    object(common, Some(&mandatory))
}

fn events(result: Value) -> Value {
    json!({
        "$schema": DIALECT,
        "$id": "dev.lekalo.watch-event@0.8.0",
        "title": "Watch JSON Lines event v0.8.0",
        "oneOf": [
            transition("session-started", json!({
                "backend": {"enum": ["native", "poll"]}, "fallback": {"type": "boolean"},
                "stages": array(json!({"enum": ["validate", "impact", "generate-check"]}), 3),
                "module": token(), "debounceMs": count(1, 10000), "maxWaitMs": count(1, 60000),
            }), Some(&["backend", "fallback", "stages", "debounceMs", "maxWaitMs"])),
            transition("run-started", json!({
                "runId": count(1, SAFE_INTEGER), "generation": counter(), "sourceRevision": digest(),
                "changedFiles": counter(), "fullRescan": {"type": "boolean"},
            }), None),
            transition("run-completed", json!({
                "runId": count(1, SAFE_INTEGER), "generation": counter(), "sourceRevision": digest(),
                "diagnosticsMode": {"const": "replace"}, "status": {"enum": STATUSES}, "result": reference("result"),
            }), None),
            transition("run-cancelled", json!({
                "runId": count(1, SAFE_INTEGER), "generation": counter(), "sourceRevision": digest(),
                "supersededByGeneration": counter(), "committed": {"const": false},
            }), None),
            transition("recovery-required", json!({
                "cause": {"enum": ["overflow", "ambiguous-rename", "subscription-lost", "inventory-mismatch"]},
                "action": {"const": "full-rescan"}, "backend": {"enum": ["native", "poll"]},
                "status": {"enum": STATUSES}, "diagnostics": array(reference("result/$defs/diagnostic"), 512),
            }), Some(&["cause", "action"])),
            transition("recovery-required", json!({
                "cause": {"const": "cancellation-incomplete"}, "action": {"const": "stop"},
                "runId": count(1, SAFE_INTEGER), "generation": counter(), "sourceRevision": digest(),
                "committed": {"const": false}, "status": {"const": "unavailable"},
                "diagnostics": array(reference("result/$defs/diagnostic"), 512),
            }), None),
            transition("session-stopped", json!({
                "reason": {"enum": ["interrupt", "stop-after-runs", "output-failure", "terminal-refusal"]},
                "runs": counter(), "lastStatus": {"enum": STATUSES},
            }), Some(&["reason", "runs"])),
        ],
        "$defs": {"result": nested(result, "#/$defs/result")},
    })
}

pub fn generate(check: bool) -> Result<()> {
    let impact = read("contracts/impact.schema.v0.2.16.json")?;
    let mut successor_impact = impact.clone();
    successor_impact["$id"] = json!("https://dev.lekalo/impact.schema.v0.8.0.json");
    let description = impact["description"]
        .as_str()
        .ok_or("missing impact schema description")?;
    successor_impact["description"] = json!(format!("{description} Issue #95: exact Model 0.8.0 successor input pin; unchanged deterministic impact algorithm and closed payload."));
    successor_impact["properties"]["schemaVersion"] = json!({"const": "lekalo/impact/v0.8.0"});
    successor_impact["properties"]["identity"] = json!({"const": "dev.lekalo.impact@0.8.0"});
    successor_impact["properties"]["modelVersion"] = json!({"const": "0.8.0"});
    save(
        "contracts/impact.schema.v0.8.0.json",
        &successor_impact,
        check,
    )?;

    let result = receipt(impact, successor_impact)?;
    let event = events(result.clone());

    // The successor records the producing core version independently of the
    // watch wire generation and each source Model/IR generation.
    let mut successor_result = result.clone();
    let mut successor_event = event.clone();
    for schema in [&mut successor_result, &mut successor_event] {
        strings(schema, &|text| {
            let replaced = text
                .replace("watch-event/v0.8.0", "watch-event/v0.8.14")
                .replace("watch-result/v0.8.0", "watch-result/v0.8.14")
                .replace("watch-event@0.8.0", "watch-event@0.8.14")
                .replace("watch-result@0.8.0", "watch-result@0.8.14");
            (replaced != text).then_some(replaced)
        });
    }
    let core_version = json!({
        "type": "string", "minLength": 5, "maxLength": 64,
        "pattern": r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
        "description": "Exact producing core product version; distinct from this wire contract and source Model/IR versions.",
    });
    successor_result["title"] = json!("Atomic watch diagnostic replacement v0.8.14");
    successor_event["title"] = json!("Watch JSON Lines event v0.8.14");
    successor_event["$defs"]["result"]["title"] = successor_result["title"].clone();
    successor_result["properties"]["pins"]["properties"]["versions"]["properties"]["core"] =
        core_version.clone();
    successor_event["$defs"]["result"]["properties"]["pins"]["properties"]["versions"]
        ["properties"]["core"] = core_version;

    for (name, value, version) in [
        ("result", result, "0.8.0"),
        ("event", event, "0.8.0"),
        ("result", successor_result, "0.8.14"),
        ("event", successor_event, "0.8.14"),
    ] {
        save(
            &format!("contracts/watch-{name}.schema.v{version}.json"),
            &value,
            check,
        )?;
    }
    Ok(())
}
