use crate::{digest, read, reference, save, successor, target};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};

fn description(schema: &mut Value, suffix: &str) {
    let current = schema["description"].as_str().expect("schema description");
    schema["description"] = json!(format!("{current} {suffix}"));
}

fn response(wire: &mut Value) -> &mut Vec<Value> {
    wire["$defs"]["responseEnvelope"]["allOf"]
        .as_array_mut()
        .expect("response conditions")
}

fn text(maximum: usize) -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": maximum, "pattern": r"^[^\u0000-\u001f\u007f-\u009f]+$"})
}

pub fn public_scan(check: bool) -> Result<()> {
    let version = "0.9.0";
    let mut document = successor("0.8.0", version,
        "Successor 0.9.0 retains the 0.8.0 wire surface and admits scan entry detail up to 2048 Unicode code points, so complete semantic/native/test binding evidence fits without truncation. Other operations retain the 128-character bound. Successful scans require exact source and normalized launch-profile digests. Watch selection still requires an explicit adapter capability declaration.")?;
    let mut detail = document["$defs"]["detailToken"].clone();
    detail["maxLength"] = json!(2048);
    document["$defs"]["scanEntry"]["properties"]["detail"] = detail;
    let sha = digest();
    document["$defs"]["evidence"]["properties"]["scan_profile_digest"] = sha.clone();
    document["$defs"]["scanEntryEvidence"]["properties"]["source_digest"] = sha.clone();
    response(&mut document).push(json!({
        "if": {"type": "object", "properties": {"operation": {"const": "scan"}}, "required": ["operation"]},
        "then": {},
        "else": {"type": "object", "properties": {"result": {"type": "object", "properties": {
            "entries": {"type": "array", "items": {"type": "object", "properties": {
                "detail": {"type": "string", "maxLength": 128}
            }}}
        }}}},
    }));
    response(&mut document).push(json!({
        "if": {"type": "object", "properties": {"operation": {"const": "scan"}, "status": {"const": "ok"}},
            "required": ["operation", "status"]},
        "then": {"type": "object", "required": ["result"], "properties": {
            "evidence": {"type": "object", "required": ["scan_profile_digest"], "properties": {"scan_profile_digest": sha}},
            "result": {"type": "object", "required": ["entries"], "properties": {"entries": {"type": "array", "items": {
                "type": "object", "required": ["evidence"], "properties": {"evidence": {
                    "type": "object", "required": ["source_digest"], "properties": {"source_digest": sha}
                }}
            }}}}
        }},
        "else": {"type": "object", "properties": {"result": {"type": "object", "properties": {"entries": {
            "type": "array", "items": {"type": "object", "properties": {"evidence": {
                "type": "object", "not": {"type": "object", "properties": {"source_digest": {}}, "required": ["source_digest"]}
            }}}
        }}}, "evidence": {"type": "object", "not": {
            "type": "object", "properties": {"scan_profile_digest": {}}, "required": ["scan_profile_digest"]
        }}}},
    }));
    save(&target(version), &document, check)
}

fn line() -> Value {
    json!({"type": "integer", "minimum": 1, "maximum": 1000000})
}

fn symbol(path: &Value, checksum: &Value) -> Value {
    json!({
        "type": "object", "additionalProperties": false,
        "required": ["native", "qualified_name", "family", "path", "line", "end_line", "slot", "declaration_only"],
        "properties": {
            "native": text(256), "qualified_name": text(256),
            "family": {"type": "string", "maxLength": 128,
                "pattern": r"^(class|interface|enum|type-alias|function|method|variable|property|module|symbol)(\+(class|interface|enum|type-alias|function|method|variable|property|module|symbol))*$"},
            "path": path, "line": line(), "end_line": line(), "slot": {"enum": ["static", "instance"]},
            "declaration_only": {"type": "boolean"}, "member_of": text(256), "signature": checksum
        }
    })
}

fn uncertainty(path: &Value, checksum: &Value) -> Value {
    json!({
        "type": "object", "additionalProperties": false,
        "required": ["path", "kind", "detail", "source_digest"],
        "properties": {"path": path, "kind": {"const": "any-surface"}, "detail": text(64), "line": line(), "source_digest": checksum}
    })
}

fn success_scan() -> Value {
    json!({"type": "object", "properties": {"operation": {"const": "scan"}, "status": {"const": "ok"}},
        "required": ["operation", "status"]})
}

fn observed(predecessor: &str, version: &str, kind: &str, note: &str) -> Result<(String, Value)> {
    let mut document = read(&format!(
        "contracts/observed-{kind}.schema.v{predecessor}.json"
    ))?;
    let uri = document["$id"]
        .as_str()
        .expect("observed schema ID")
        .replacen(&format!("v{predecessor}"), &format!("v{version}"), 1);
    document["$id"] = json!(uri);
    description(&mut document, note);
    if kind == "scan" {
        document["properties"]["schemaVersion"]["const"] =
            json!(format!("lekalo/observed-scan/v{version}"));
    } else {
        document["properties"]["schema_version"]["const"] =
            json!(format!("lekalo/observed-index/v{version}"));
        document["properties"]["identity"]["const"] =
            json!(format!("dev.lekalo.observed-index@{version}"));
    }
    Ok((
        format!("contracts/observed-{kind}.schema.v{version}.json"),
        document,
    ))
}

pub fn native_symbols(check: bool) -> Result<Value> {
    let version = "1.1.0";
    let mut wire = successor("0.9.1", version,
        "Successor 1.1.0 carries a complete bounded native declaration subtree per scan entry, preserving lexical ownership, exact names, source positions and structural digests. Root/cycle/owner/span consistency is additionally validated by the runtime. Old contracts retain their original members and refusals.")?;
    let path = wire["$defs"]["scanEntry"]["properties"]["path"].clone();
    let sha = digest();
    wire["$defs"]["nativeSymbol"] = symbol(&path, &sha);
    wire["$defs"]["nativeUncertainty"] = uncertainty(&path, &sha);
    wire["$defs"]["evidence"]["properties"]["native_uncertainty"] = json!({
        "type": "array", "maxItems": 4096, "items": reference("nativeUncertainty"),
    });
    let properties = &mut wire["$defs"]["scanEntryEvidence"]["properties"];
    properties["native_symbols"] = json!({"type": "array", "minItems": 1, "maxItems": 256, "items": reference("nativeSymbol")});
    properties["references"]["maxItems"] = json!(256);
    response(&mut wire).push(json!({
        "if": success_scan(),
        "then": {"type": "object", "properties": {"result": {"type": "object", "properties": {"entries": {
            "type": "array", "items": {"type": "object", "properties": {"evidence": {
                "type": "object", "required": ["native_symbols"], "properties": {"native_symbols": {"type": "array", "minItems": 1}}
            }}}
        }}}}},
        "else": {"type": "object", "properties": {"result": {"type": "object", "properties": {"entries": {
            "type": "array", "items": {"type": "object", "properties": {"evidence": {
                "type": "object", "not": {"type": "object", "required": ["native_symbols"], "properties": {"native_symbols": {}}}
            }}}
        }}}}},
    }));
    response(&mut wire).push(json!({
        "if": success_scan(),
        "then": {"type": "object", "properties": {"evidence": {
            "type": "object", "required": ["native_uncertainty"], "properties": {"native_uncertainty": {"type": "array"}}
        }}},
        "else": {"type": "object", "properties": {"evidence": {
            "type": "object", "not": {"type": "object", "required": ["native_uncertainty"], "properties": {"native_uncertainty": {}}}
        }}},
    }));
    save(&target(version), &wire, check)?;
    for kind in ["scan", "index"] {
        let (file, mut schema) = observed("0.2.16", version, kind,
            "The explicitly versioned native inventory and per-candidate evidence are source-bound scan facts; they do not infer business semantics.")?;
        let path = json!({"type": "string", "minLength": 1, "maxLength": 512});
        schema["$defs"]["nativeSymbol"] = symbol(&path, &reference("sha256"));
        schema["$defs"]["nativeUncertainty"] = uncertainty(&path, &reference("sha256"));
        schema["$defs"]["bindingEvidence"] = json!({
            "type": "object", "additionalProperties": false, "required": ["symbol", "native", "evidence"],
            "properties": {"symbol": reference("semanticId"), "native": text(256), "evidence": reference("evidence")},
        });
        let (symbols, bindings, uncertainty) = if kind == "scan" {
            ("nativeSymbols", "bindingEvidence", "nativeUncertainty")
        } else {
            ("native_symbols", "binding_evidence", "native_uncertainty")
        };
        schema["properties"][symbols] =
            json!({"type": "array", "maxItems": 10000, "items": reference("nativeSymbol")});
        schema["properties"][bindings] =
            json!({"type": "array", "maxItems": 10000, "items": reference("bindingEvidence")});
        schema["properties"][uncertainty] =
            json!({"type": "array", "maxItems": 4096, "items": reference("nativeUncertainty")});
        if kind == "scan" {
            schema["required"].as_array_mut().unwrap().extend([
                json!(symbols),
                json!(bindings),
                json!(uncertainty),
            ]);
        }
        save(&file, &schema, check)?;
    }
    Ok(json!({"ok": true, "version": version, "contracts": 3, "check": check}))
}

fn http_definitions(schema: &mut Value, path: Value) {
    let sha = digest();
    let definitions = schema["$defs"].as_object_mut().unwrap();
    let mut route_path = text(2048);
    route_path["pattern"] = json!(r"^/[^\u0000-\u001f\u007f-\u009f]*$");
    definitions.insert(
        "httpRouteSource".into(),
        json!({
            "type": "object", "additionalProperties": false, "required": ["path", "source_digest"],
            "properties": {"path": path, "source_digest": sha},
        }),
    );
    definitions.insert("httpRouteEvidence".into(), json!({
        "type": "object", "additionalProperties": false,
        "required": ["provider", "rules_revision", "policy_digest", "method", "path", "application_native",
            "handler_native", "registration_path", "registration_line", "sources", "confidence"],
        "properties": {
            "provider": {"type": "string", "maxLength": 64, "pattern": "^[a-z][a-z0-9-]*$"},
            "rules_revision": text(64), "policy_digest": sha,
            "method": {"enum": ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE"]},
            "path": route_path, "application_native": text(256), "handler_native": text(256),
            "operation_id": text(256), "registration_path": path, "registration_line": line(),
            "sources": {"type": "array", "minItems": 1, "maxItems": 64, "items": reference("httpRouteSource")},
            "confidence": {"enum": ["exact", "high", "medium", "low", "unknown"]},
        },
    }));
    definitions["nativeUncertainty"]["properties"]["kind"] =
        json!({"enum": ["any-surface", "framework-route"]});
}

pub fn http_scan(check: bool) -> Result<Value> {
    let version = "1.2.0";
    let mut wire = successor("1.1.0", version,
        "Successor 1.2.0 carries bounded opt-in HTTP registration evidence bound to actual native handlers, application identities, trusted framework policy and complete source attachments. Dynamic framework uncertainty is explicit. This does not author canonical Endpoint semantics.")?;
    let path = wire["$defs"]["scanEntry"]["properties"]["path"].clone();
    http_definitions(&mut wire, path);
    wire["$defs"]["scanEntryEvidence"]["properties"]["http_routes"] = json!({
        "type": "array", "minItems": 1, "maxItems": 64, "items": reference("httpRouteEvidence"),
    });
    response(&mut wire).push(json!({
        "if": success_scan(),
        "then": {},
        "else": {"type": "object", "properties": {"result": {"type": "object", "properties": {"entries": {
            "type": "array", "items": {"type": "object", "properties": {"evidence": {
                "type": "object", "properties": {"http_routes": false}
            }}}
        }}}}},
    }));
    save(&target(version), &wire, check)?;
    for kind in ["scan", "index"] {
        let (file, mut schema) = observed("1.1.0", version, kind,
            "HTTP evidence retains native-handler and registration-source custody under an explicit framework policy. Missing or dynamic route information remains uncertainty.")?;
        http_definitions(
            &mut schema,
            json!({"type": "string", "minLength": 1, "maxLength": 512}),
        );
        let endpoint = &mut schema["$defs"]["endpoint"]["properties"];
        assert!(
            endpoint.get("method").is_some(),
            "endpoint method schema missing"
        );
        let fields = &wire["$defs"]["httpRouteEvidence"]["properties"];
        endpoint["method"] = fields["method"].clone();
        endpoint["path"] = fields["path"].clone();
        let http = if kind == "scan" {
            "httpEvidence"
        } else {
            "http_evidence"
        };
        endpoint[http] = reference("httpRouteEvidence");
        save(&file, &schema, check)?;
    }
    Ok(json!({"ok": true, "version": version, "contracts": 3, "check": check}))
}
