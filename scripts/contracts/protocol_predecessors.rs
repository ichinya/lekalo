use crate::{digest, object, read, reference, save, strings, successor, target};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};

fn require_fields(names: &[&str]) -> Vec<Value> {
    names
        .iter()
        .map(|name| json!({"required": [name]}))
        .collect()
}

fn strict_conditions(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(strict_conditions),
        Value::Object(object) => {
            if object.contains_key("required") || object.contains_key("properties") {
                object.entry("type").or_insert(json!("object"));
                let keys = object
                    .get("required")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let properties = object
                    .entry("properties")
                    .or_insert(json!({}))
                    .as_object_mut()
                    .unwrap();
                for key in keys {
                    properties.entry(key.as_str().unwrap()).or_insert(json!({}));
                }
            }
            object.values_mut().for_each(strict_conditions);
        }
        _ => {}
    }
}

fn install_lint_operation(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(install_lint_operation),
        Value::Object(object) => {
            if let Some(operations) = object.get_mut("enum").and_then(Value::as_array_mut) {
                if operations.iter().any(|value| value == "describe")
                    && operations.iter().any(|value| value == "plan-native")
                {
                    operations.push(json!("lint"));
                }
            }
            object.values_mut().for_each(install_lint_operation);
        }
        _ => {}
    }
}

pub fn ai_lint(check: bool) -> Result<()> {
    let version = "0.6.4";
    let mut sha = digest();
    sha["maxLength"] = json!(71);
    let mut wire = successor("0.3.2", version,
        "Successor 0.6.4 adds lint, lint_request and lint_evidence. This read-only static collector never executes application code or native gates.")?;
    let defs = wire["$defs"].as_object_mut().unwrap();
    defs.get_mut("operation").unwrap()["enum"]
        .as_array_mut()
        .unwrap()
        .push(json!("lint"));
    defs.get_mut("capabilities").unwrap()["properties"]["operations"]["maxItems"] = json!(10);
    let mut evidence = read("contracts/ai-lint-evidence.schema.v0.6.4.json")?;
    defs.extend(evidence["$defs"].as_object().unwrap().clone());
    // The published predecessor keeps the path grammar it shipped with.
    defs.get_mut("Source").unwrap()["properties"]["path"]["pattern"] = json!(
        r"^(?!.*(?:^|/)\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*$"
    );
    for key in ["$schema", "$id", "$defs", "title"] {
        evidence.as_object_mut().unwrap().shift_remove(key);
    }
    defs.insert("LintEvidence".into(), evidence);
    let state_text = reference("StateString/oneOf/0/properties/value");
    defs.insert(
        "LintBinding".into(),
        object(json!({
            "path": reference("logicalPath"), "nativeId": state_text, "symbol": state_text,
            "kind": {"enum": ["command", "entity"]}, "fingerprint": sha,
        })),
    );
    defs.insert("LintRequest".into(), object(json!({
        "scope": {"type": "array", "minItems": 1, "maxItems": 10000, "uniqueItems": true, "items": state_text},
        "pins": reference("Pins"), "bindings": {"type": "array", "maxItems": 10000, "items": reference("LintBinding")},
        "files": {"type": "array", "maxItems": 4096, "uniqueItems": true, "items": reference("logicalPath")},
    })));
    let request = defs.get_mut("requestEnvelope").unwrap();
    request["properties"]["lint_request"] = reference("LintRequest");
    let lint = json!({"properties": {"operation": {"const": "lint"}}, "required": ["operation"]});
    request["allOf"] = json!([{
        "if": lint,
        "then": {"required": ["lint_request", "target"], "not": {"anyOf": require_fields(
            &["ir_path", "profile", "profile_digest", "profile_capabilities", "native_request", "dry_run", "plan_id"]
        )}},
        "else": {"not": {"required": ["lint_request"]}},
    }]);
    strict_conditions(&mut request["allOf"]);
    defs.get_mut("operationResult").unwrap()["properties"]["lint_evidence"] =
        reference("LintEvidence");
    let response = defs.get_mut("responseEnvelope").unwrap();
    response["allOf"] = json!([{
        "if": lint,
        "then": {"not": {"anyOf": require_fields(&["writes", "capabilities", "progress"])}, "allOf": [{
            "if": {"properties": {"status": {"const": "ok"}}, "required": ["status"]},
            "then": {"required": ["result"], "properties": {"result": {
                "required": ["lint_evidence"], "not": {"anyOf": require_fields(
                    &["ok", "truncated", "entries", "findings", "bindings", "native_plan"]
                )}
            }}},
            "else": {"required": ["error"], "not": {"required": ["result"]}},
        }]},
        "else": {"properties": {"result": {"not": {"required": ["lint_evidence"]}}}},
    }]);
    strict_conditions(&mut response["allOf"]);
    save(&target(version), &wire, check)?;
    let mut manifest = read("contracts/adapter-manifest.schema.v0.3.2.json")?;
    strings(&mut manifest, &|value| {
        Some(
            value
                .replace(
                    "adapter-manifest.schema.v0.3.2",
                    "adapter-manifest.schema.v0.6.4",
                )
                .replace("adapter-manifest/v0.3.2", "adapter-manifest/v0.6.4")
                .replace("adapter-manifest@0.3.2", "adapter-manifest@0.6.4"),
        )
    });
    install_lint_operation(&mut manifest);
    save(
        "contracts/adapter-manifest.schema.v0.6.4.json",
        &manifest,
        check,
    )
}

fn watch_object(properties: Value, required: Option<&[&str]>) -> Value {
    let names: Vec<_> = match required {
        Some(names) => names.to_vec(),
        None => properties
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect(),
    };
    json!({"type": "object", "additionalProperties": false, "properties": properties, "required": names})
}

pub fn watch(check: bool) -> Result<()> {
    let version = "0.8.0";
    let mut wire = successor("0.6.4", version,
        "Issue #95: explicitly declared read-only watch selection partitions. Full captured IR is resolution context only; module work validates/scans only the named partition (including removed symbols), global work only mandatory cross-module obligations. Every selected response echoes the SHA-256 of the canonical selection bytes. Legacy calls have no selection or echo.")?;
    let sha = json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"});
    let token = json!({"type": "string", "minLength": 1, "maxLength": 256, "pattern": r"^[a-z][a-z0-9_-]*(\.[a-z][a-z0-9_-]*)*$"});
    let mut selection = watch_object(
        json!({
            "source_revision": sha, "pins": reference("WatchPins"), "scope": {"enum": ["module", "global"]},
            "module": token, "symbols": {"type": "array", "maxItems": 4096, "uniqueItems": true, "items": token},
            "changed_paths": {"type": "array", "maxItems": 4096, "uniqueItems": true, "items": reference("logicalPath")},
        }),
        Some(&[
            "source_revision",
            "pins",
            "scope",
            "symbols",
            "changed_paths",
        ]),
    );
    selection["allOf"] = json!([{
        "if": {"type": "object", "properties": {"scope": {"const": "module"}}, "required": ["scope"]},
        "then": {"type": "object", "properties": {"module": token}, "required": ["module"]},
        "else": {"type": "object", "properties": {"symbols": {"type": "array", "maxItems": 0}},
            "not": {"type": "object", "properties": {"module": {}}, "required": ["module"]}},
    }]);
    wire["$defs"]["WatchSelection"] = selection;
    let versions = ["0.2.16", "0.8.0"];
    let model = json!({"enum": versions});
    let mut pins = watch_object(
        json!({"model_version": model, "ir_version": model, "ir_digest": sha}),
        None,
    );
    pins["oneOf"] = json!(versions.map(|version| json!({
        "type": "object", "properties": {"model_version": {"const": version}, "ir_version": {"const": version}},
    })));
    wire["$defs"]["WatchPins"] = pins;
    wire["$defs"]["capabilities"]["properties"]["watch"] = watch_object(
        json!({
            "selection": {"const": true},
            "model_versions": {"type": "array", "minItems": 1, "maxItems": 2, "uniqueItems": true, "items": model},
        }),
        None,
    );
    wire["$defs"]["requestEnvelope"]["properties"]["watch_request"] = reference("WatchSelection");
    wire["$defs"]["requestEnvelope"]["allOf"].as_array_mut().unwrap().push(json!({
        "if": {"type": "object", "properties": {"watch_request": {}}, "required": ["watch_request"]},
        "then": {"type": "object", "properties": {
            "operation": {"enum": ["scan", "validate"]}, "target": token, "ir_path": reference("logicalPath"),
        }, "required": ["target", "ir_path"]},
    }));
    wire["$defs"]["evidence"]["properties"]["watch_digest"] = sha;
    save(&target(version), &wire, check)
}
