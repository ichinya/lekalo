use crate::{object, read, reference, save, DIALECT};
use lekalo_contract_gates::Result;
use serde_json::{json, Map, Value};
use std::fs;
use syn::{Fields, GenericArgument, Item, PathArguments, Type, Visibility};

struct Field {
    key: String,
    kind: String,
    inner: Option<String>,
}

fn camel_case(name: &str) -> String {
    let mut parts = name.split('_');
    let mut key = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            key.extend(first.to_uppercase());
            key.push_str(chars.as_str());
        }
    }
    key
}

fn wire_structs(path: &str) -> Result<Vec<(String, Vec<Field>)>> {
    let mut structs = Vec::new();
    for item in syn::parse_file(&fs::read_to_string(path)?)?.items {
        let Item::Struct(item) = item else { continue };
        if !matches!(item.vis, Visibility::Public(_)) {
            continue;
        }
        let Fields::Named(fields) = item.fields else {
            return Err(format!("{}: expected named wire fields", item.ident).into());
        };
        let mut wire_fields = Vec::new();
        for field in fields.named {
            if !matches!(field.vis, Visibility::Public(_)) {
                continue;
            }
            let key = camel_case(&field.ident.expect("named wire field").to_string());
            let Type::Path(path) = field.ty else {
                return Err(format!("{}.{key}: unsupported wire field type", item.ident).into());
            };
            let segment = path.path.segments.last().expect("nonempty type path");
            let inner = match &segment.arguments {
                PathArguments::None => None,
                PathArguments::AngleBracketed(arguments) => {
                    let Some(GenericArgument::Type(Type::Path(inner))) = arguments.args.first()
                    else {
                        return Err(format!(
                            "{}.{key}: expected one wire type argument",
                            item.ident
                        )
                        .into());
                    };
                    if arguments.args.len() != 1 || inner.path.segments.len() != 1 {
                        return Err(format!(
                            "{}.{key}: expected one simple wire type argument",
                            item.ident
                        )
                        .into());
                    }
                    Some(inner.path.segments[0].ident.to_string())
                }
                _ => {
                    return Err(
                        format!("{}.{key}: unsupported wire type arguments", item.ident).into(),
                    )
                }
            };
            wire_fields.push(Field {
                key,
                kind: segment.ident.to_string(),
                inner,
            });
        }
        structs.push((item.ident.to_string(), wire_fields));
    }
    Ok(structs)
}

fn token() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 256, "pattern": r"^[A-Za-z0-9][A-Za-z0-9_.:/#@\\-]*$"})
}

fn prose() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 2000, "pattern": r"^[^\u0000-\u001f\u007f]+$"})
}

fn digest() -> Value {
    json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$", "maxLength": 71})
}

fn state(value: Value) -> Value {
    json!({"oneOf": [
        object(json!({"state": {"const": "known"}, "value": value})),
        object(json!({"state": {"const": "unknown"}})),
        object(json!({"state": {"const": "withheld"}})),
        object(json!({"state": {"const": "unsupported"}}))
    ]})
}

fn lint_type(kind: &str, inner: Option<&str>, defs: &mut Map<String, Value>) -> Value {
    match (kind, inner) {
        ("String", None) => token(),
        ("bool", None) => json!({"type": "boolean"}),
        ("u64", None) => json!({"type": "integer", "minimum": 0, "maximum": 10000000}),
        ("i64", None) => json!({"type": "integer", "minimum": -10000000, "maximum": 10000000}),
        ("Vec", Some(inner)) => {
            json!({"type": "array", "maxItems": 10000, "items": lint_type(inner, None, defs)})
        }
        ("State", Some(inner)) => {
            let name = format!("State{inner}");
            if !defs.contains_key(&name) {
                let schema = state(lint_type(inner, None, defs));
                defs.insert(name.clone(), schema);
            }
            reference(&name)
        }
        _ => reference(kind),
    }
}

fn lint_field(structure: &str, key: &str, mut schema: Value) -> Value {
    match key {
        "reason" | "alternative" | "message" | "semantics" => prose(),
        "path" => json!({"type": "string", "maxLength": 512,
            "pattern": r"^(?!.*(?:^|/)\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$"}),
        "digest"
        | "fingerprint"
        | "artifactDigest"
        | "inputManifestDigest"
        | "conditionDigest"
        | "baselineRef"
        | "candidateRef"
        | "configRef"
        | "modelRef"
        | "irRef"
        | "profileRef" => digest(),
        "evidenceRefs" | "attachmentRefs" => {
            json!({"type": "array", "maxItems": 10000, "uniqueItems": true, "items": digest()})
        }
        "start" | "end" | "bytes" => json!({"type": "integer", "minimum": 0, "maximum": 8388608}),
        "line" | "column" | "endLine" | "endColumn" => {
            json!({"type": "integer", "minimum": 1, "maximum": 8388608})
        }
        "disposition" if structure == "Finding" => json!({"enum": ["active", "waived"]}),
        "disposition" => {
            json!({"enum": ["applied", "expired", "condition-changed", "orphan", "source-changed"]})
        }
        "severity" if structure == "Finding" => json!({"enum": ["warning", "info"]}),
        "severity" => state(json!({"const": "info"})),
        _ => {
            if matches!(
                key,
                "witness" | "locations" | "activation" | "guards" | "candidates"
            ) {
                schema["maxItems"] = json!(32);
            }
            if schema["type"] == "array"
                && matches!(
                    key,
                    "scope"
                        | "recipes"
                        | "requiredCoverage"
                        | "limitations"
                        | "targets"
                        | "operations"
                        | "locations"
                        | "guards"
                )
            {
                schema["uniqueItems"] = json!(true);
            }
            schema
        }
    }
}

fn publish(
    family: &str,
    name: &str,
    version: &str,
    title: &str,
    defs: &Value,
    check: bool,
) -> Result<()> {
    let path = format!("{family}.schema.v{version}.json");
    let mut shape = defs[name].clone();
    shape["properties"]["schemaVersion"] = json!({"const": format!("lekalo/{family}/v{version}")});
    shape["properties"]["identity"] = json!({"const": format!("dev.lekalo.{family}@{version}")});
    let mut schema = json!({
        "$schema": DIALECT,
        "$id": format!("https://dev.lekalo/{path}"),
        "title": title,
    });
    schema
        .as_object_mut()
        .unwrap()
        .extend(shape.as_object().unwrap().clone());
    schema["$defs"] = defs.clone();
    save(&format!("contracts/{path}"), &schema, check)
}

pub fn ai_lint(check: bool) -> Result<()> {
    let mut defs = json!({
        "Mechanism": {"enum": ["direct", "observer", "hook", "magic"]},
        "Confidence": {"enum": ["unknown", "low", "medium", "high", "exact"]},
        "Claim": {"enum": ["structural", "possible-behavior", "verified-behavior"]},
        "Currency": {"enum": ["current", "stale", "unknown"]},
        "Origin": {"enum": ["explicit", "extracted", "inferred"]},
        "CoverageState": {"enum": ["complete", "partial", "unknown", "unsupported", "withheld", "disabled"]},
        "StepRole": {"enum": ["binding", "trigger", "registration", "callback", "effect"]},
        "Kind": {"enum": ["binding-candidates", "dispatch", "convention", "effect", "path", "reflection",
            "string-reference", "default", "native-edge", "field-write"]},
    });
    let definitions = defs.as_object_mut().unwrap();
    for (name, fields) in wire_structs("crates/lekalo-core/src/ai_lint/wire.rs")? {
        let fields = fields
            .into_iter()
            .map(|field| {
                let schema = lint_type(&field.kind, field.inner.as_deref(), definitions);
                let schema = lint_field(&name, &field.key, schema);
                (field.key, schema)
            })
            .collect();
        definitions.insert(name, object(Value::Object(fields)));
    }
    for (family, name) in [
        ("report", "Report"),
        ("evidence", "Evidence"),
        ("config", "Config"),
        ("waivers", "Waivers"),
        ("comparison", "Comparison"),
    ] {
        publish(
            &format!("ai-lint-{family}"),
            name,
            "0.6.4",
            &format!("Lekalo AI lint {family}"),
            &defs,
            check,
        )?;
    }

    // The verified evidence successor adopts project-relative source paths from
    // the pinned protocol generation and preserves the published predecessor.
    let mut evidence = read("contracts/ai-lint-evidence.schema.v0.6.4.json")?;
    let protocol = read("contracts/target-protocol.schema.v1.3.1.json")?;
    evidence["$id"] = json!("https://dev.lekalo/ai-lint-evidence.schema.v1.3.2.json");
    evidence["properties"]["schemaVersion"]["const"] = json!("lekalo/ai-lint-evidence/v1.3.2");
    evidence["properties"]["identity"]["const"] = json!("dev.lekalo.ai-lint-evidence@1.3.2");
    evidence["$defs"]["Source"]["properties"]["path"] = protocol["$defs"]["sourcePath"].clone();
    save(
        "contracts/ai-lint-evidence.schema.v1.3.2.json",
        &evidence,
        check,
    )
}

const SCOPES: [&str; 6] = ["project", "module", "symbol", "path", "target", "profile"];

fn waiver_path() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 512,
        "pattern": r"^(?!.*(?:^|/)\.{1,2}(?:/|$))[a-z0-9._-]{1,64}(?:/[a-z0-9._-]{1,64})*$"})
}

fn timestamp() -> Value {
    json!({"type": "string", "pattern": r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$",
        "minLength": 20, "maxLength": 20})
}

fn waiver_type(kind: &str, inner: Option<&str>, key: &str) -> Value {
    match (kind, inner) {
        ("String", None) if key.ends_with("Digest") || key == "digest" => digest(),
        ("String", None) if matches!(key, "asOf" | "createdAt" | "deadline") => timestamp(),
        ("String", None) if key == "reason" => prose(),
        ("String", None) => token(),
        ("bool", None) => json!({"type": "boolean"}),
        ("u64", None) => json!({"type": "integer", "minimum": 0,
            "maximum": if key == "expiringWindowSeconds" { 31536000 } else { 10000 }}),
        ("Vec", Some(inner)) => {
            let mut array = json!({"type": "array", "maxItems": if key == "evidenceRefs" { 32 } else { 10000 },
                "items": waiver_type(inner, None, "")});
            if matches!(key, "evidenceRefs" | "reasonCodes" | "mismatchedPins") {
                array["uniqueItems"] = json!(true);
            }
            array
        }
        ("State", Some("String")) => state(match key {
            "expiresAt" | "reviewAfter" => timestamp(),
            "model" | "ir" | "adapter" | "revision" | "capabilities" | "lockRef"
            | "waiverEntryDigest" | "baseStoreDigest" | "before" | "after" => digest(),
            "path" => waiver_path(),
            _ => token(),
        }),
        _ => reference(kind),
    }
}

fn semantic(member: bool) -> Value {
    let segment = "[a-z][a-z0-9_]{0,62}";
    let suffix = if member {
        format!(r"\.{segment}(?:\.{segment})?")
    } else {
        String::new()
    };
    json!({"type": "string", "maxLength": 191, "pattern": format!("^{segment}{suffix}$")})
}

pub fn waivers(check: bool) -> Result<()> {
    let mut defs = json!({
        "RegistryRef": object(json!({"version": token(), "digest": digest()})),
        "SelectorKind": {"enum": ["rule", "capability"]},
        "ScopeKind": {"enum": SCOPES},
        "Risk": {"enum": ["correctness", "compatibility", "security", "data-loss", "capability-gap"]},
        "Lifecycle": {"enum": ["active", "revoked", "superseded"]},
    });
    for (name, fields) in wire_structs("crates/lekalo-core/src/waivers/wire.rs")? {
        let fields = fields
            .into_iter()
            .map(|field| {
                let schema = waiver_type(&field.kind, field.inner.as_deref(), &field.key);
                (field.key, schema)
            })
            .collect();
        defs[&name] = object(Value::Object(fields));
    }
    defs["SourceRef"]["properties"]["kind"] = json!({"enum": ["issue", "decision"]});
    defs["Scope"] = json!({"oneOf": SCOPES.map(|kind| {
        let id = match kind {
            "path" => waiver_path(),
            "project" | "module" => semantic(false),
            "symbol" => semantic(true),
            _ => token(),
        };
        object(json!({"kind": {"const": kind}, "id": id}))
    })});
    for schema in ["Store", "Input", "Audit"] {
        defs[schema]["properties"]["projectId"] = semantic(false);
    }
    defs["Fact"]["properties"]["symbol"] = state(semantic(true));
    defs["Fact"]["properties"]["module"] = state(semantic(false));
    defs["SourceRef"]["properties"]["digest"] = state(digest());
    let severity = json!({"enum": ["info", "warning", "error"]});
    defs["Fact"]["properties"]["sourceSeverity"] = state(severity.clone());
    defs["Fact"]["properties"]["sourceConfidence"] =
        state(json!({"enum": ["unknown", "low", "medium", "high", "exact"]}));
    defs["Fact"]["properties"]["sourceOutcome"] =
        json!({"enum": ["warning", "unsupported", "unknown", "invalid", "security", "data-loss"]});
    let entry = &mut defs["AuditEntry"]["properties"];
    entry["status"] = json!({"enum": ["active", "expiring", "expired", "stale", "unverifiable",
        "non-waivable", "orphan", "unexamined", "revoked", "superseded"]});
    entry["reasonCodes"]["items"] = json!({"enum": ["fingerprint-unverifiable", "fingerprint-changed",
        "expired", "not-created", "profile-non-waivable", "revoked", "superseded"]});
    entry["mismatchedPins"]["items"] = json!({"enum": ["model", "ir", "adapter", "revision", "capabilities", "profile", "condition", "fact"]});
    defs["Disposition"]["properties"]["originalGate"] = json!({"enum": ["denied", "advisory"]});
    defs["Disposition"]["properties"]["effectiveGate"] =
        json!({"enum": ["denied", "advisory", "accepted-risk"]});
    defs["Disposition"]["properties"]["severity"] = state(severity);
    defs["Change"]["properties"]["kind"] = json!({"enum": ["added", "removed", "changed"]});
    for (family, name) in [
        ("ai-lint-waivers", "Store"),
        ("waiver-input", "Input"),
        ("waiver-audit", "Audit"),
    ] {
        publish(
            family,
            name,
            "0.6.5",
            &format!("Lekalo {family}"),
            &defs,
            check,
        )?;
    }
    Ok(())
}
