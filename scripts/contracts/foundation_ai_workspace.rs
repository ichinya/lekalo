//! Independent qualification of the AI Workspace change-event wire contract.
use lekalo_contract_gates::{read_json_at, sha256, Contracts, Result, SchemaResource};
use regex::Regex;
use serde_json::{json, Value};
use std::path::Path;

const SCHEMA: &str = "contracts/ai-workspace-event.schema.v0.6.3.json";
const EXAMPLE: &str = "tests/fixtures/ai-workspace/event-envelope.example.json";
const ROUTING: &str = "tests/fixtures/ai-workspace/routing-manifest.json";
const SEPARATOR: &str = "|lekalo/ai-workspace-event/v0.6.3";
const ENVELOPE: &str = "ai-workspace-event";
const LEAKS: &[&str] = &[
    r"c:\",
    "c:/",
    "file://",
    "http://",
    "https://",
    "appdata",
    r"users\",
    "users/",
    ".lekalo/",
    "submittask",
    "tasks.ts",
    "ichinya",
    "lekalo-i37",
];

fn reject(reason: &str, detail: impl std::fmt::Display) -> Box<dyn std::error::Error> {
    json!({"ok":false,"reason":reason,"detail":detail.to_string()})
        .to_string()
        .into()
}

fn require(condition: bool, reason: &str, detail: impl std::fmt::Display) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(reject(reason, detail))
    }
}

// Draft 2020-12 permits annotation keywords that a validator does not know.
// The contract gate treats such keywords as errors so a misspelled assertion
// cannot silently disable an envelope constraint.
fn check_schema_keywords(schema: &Value) -> Result<()> {
    let Some(keywords) = schema.as_object() else {
        return Ok(());
    };
    for (keyword, value) in keywords {
        match keyword.as_str() {
            "$defs" | "properties" | "patternProperties" | "dependentSchemas" => {
                if let Some(children) = value.as_object() {
                    for child in children.values() {
                        check_schema_keywords(child)?;
                    }
                }
            }
            "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                if let Some(children) = value.as_array() {
                    for child in children {
                        check_schema_keywords(child)?;
                    }
                }
            }
            "additionalProperties"
            | "unevaluatedProperties"
            | "items"
            | "unevaluatedItems"
            | "contains"
            | "propertyNames"
            | "not"
            | "if"
            | "then"
            | "else"
            | "contentSchema" => check_schema_keywords(value)?,
            "$id" | "$schema" | "$ref" | "$anchor" | "$dynamicAnchor" | "$dynamicRef"
            | "$comment" | "$vocabulary" | "title" | "description" | "default" | "examples"
            | "readOnly" | "writeOnly" | "deprecated" | "type" | "const" | "enum" | "format"
            | "multipleOf" | "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
            | "maxLength" | "minLength" | "pattern" | "maxItems" | "minItems" | "uniqueItems"
            | "minContains" | "maxContains" | "maxProperties" | "minProperties" | "required"
            | "dependentRequired" | "contentEncoding" | "contentMediaType" => {}
            _ => {
                return Err(reject(
                    "schema-compile",
                    format!("unknown keyword: {keyword}"),
                ))
            }
        }
    }
    Ok(())
}

fn permute(document: &mut Value) {
    match document {
        Value::Array(values) => values.iter_mut().for_each(permute),
        Value::Object(object) => {
            let mut members = std::mem::take(object).into_iter().collect::<Vec<_>>();
            members.sort_unstable_by(|(left, _), (right, _)| right.cmp(left));
            for (key, mut value) in members {
                permute(&mut value);
                object.insert(key, value);
            }
        }
        _ => {}
    }
}

// The public event key follows the same string, key and number encoding as the wire contract.
fn canonical(document: &Value) -> String {
    match document {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_unstable_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
            let fields = keys
                .into_iter()
                .map(|key| format!("{}:{}", json!(key), canonical(&object[key])))
                .collect::<Vec<_>>();
            format!("{{{}}}", fields.join(","))
        }
        Value::Number(number) => match number.as_f64() {
            Some(number) if number.is_finite() => {
                ryu_js::Buffer::new().format_finite(number).to_owned()
            }
            _ => "null".to_owned(),
        },
        scalar => scalar.to_string(),
    }
}

fn event_key(envelope: &Value) -> Result<()> {
    let mut input = envelope.clone();
    input.as_object_mut().unwrap().remove("eventKey");
    let digest = |document: &Value| sha256(canonical(document) + SEPARATOR);
    let derived = digest(&input);
    require(
        envelope["eventKey"] == derived,
        "event-key-mismatch",
        format!(
            "declared {}, derived {derived}",
            envelope["eventKey"].as_str().unwrap()
        ),
    )?;
    permute(&mut input);
    require(
        envelope["eventKey"] == digest(&input),
        "canonicalization-nondeterministic",
        "permuted input changed the derived key",
    )
}

fn refuse_mutations(schemas: &Contracts, envelope: &Value) -> Result<()> {
    let mut cases = Vec::new();
    let mut root = envelope.clone();
    root["notARealMember"] = json!(true);
    cases.push(("closure-root", "unknown root member accepted", root));
    let mut role = envelope.clone();
    role["impact"]["affectedRoles"][0]["privateName"] = json!("ghost");
    cases.push(("closure-role", "unknown role member accepted", role));
    let mut artifacts = envelope.clone();
    artifacts["artifacts"] = Value::Array(
        (0..65)
            .map(|index| {
                let mut item = envelope["artifacts"][0].clone();
                item["path"] = json!(format!("contracts/generated-{index}.schema.v0.6.3.json"));
                item
            })
            .collect(),
    );
    cases.push(("bound-artifacts", "65 artifacts accepted", artifacts));
    let mut roles = envelope.clone();
    let first = &envelope["impact"]["affectedRoles"][0];
    roles["impact"]["affectedRoles"] = Value::Array(
        (0..65)
            .map(|index| {
                if index == 0 {
                    first.clone()
                } else {
                    json!({"role":format!("role-{index}"),"explanation":first["explanation"]})
                }
            })
            .collect(),
    );
    cases.push(("bound-roles", "65 roles accepted", roles));
    let mut path = envelope.clone();
    path["impact"]["affectedRoles"][0]["role"] = json!("Consumer/checkout");
    cases.push(("role-grammar", "path-like role accepted", path));
    for (reason, detail, candidate) in cases {
        require(
            schemas.validate(ENVELOPE, &candidate).is_err(),
            reason,
            detail,
        )?;
    }
    Ok(())
}

fn privacy(document: &Value, path: &str) -> Result<()> {
    fn probe(value: &str, path: &str) -> Result<()> {
        let lowered = value.to_lowercase();
        if let Some(leak) = LEAKS.iter().find(|leak| lowered.contains(**leak)) {
            return Err(reject("privacy-leak", format!("{path} carries {leak}")));
        }
        Ok(())
    }
    match document {
        Value::Object(members) => {
            for (name, value) in members {
                let child = format!("{path}.{name}");
                probe(name, &child)?;
                privacy(value, &child)?;
            }
        }
        Value::Array(values) => {
            for (index, value) in values.iter().enumerate() {
                privacy(value, &format!("{path}[{index}]"))?;
            }
        }
        Value::String(value) => probe(value, path)?,
        _ => {}
    }
    Ok(())
}

fn routing(schemas: &Contracts, envelope: &Value, routing: &Value) -> Result<()> {
    let role_pattern = Regex::new(r"^[a-z][a-z0-9-]{2,63}$")?;
    let slug_pattern = Regex::new(r"^[a-z][a-z0-9.-]*$")?;
    let mut routes = Vec::new();
    for route in routing["routes"]
        .as_array()
        .ok_or("Missing routing routes")?
    {
        let role = route["role"].as_str().unwrap_or_default();
        require(role_pattern.is_match(role), "routing-role-grammar", role)?;
        let slug = route["workspaceSlug"].as_str().unwrap_or(role);
        require(slug_pattern.is_match(slug), "routing-slug-grammar", role)?;
        let mut watches = route["watches"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| vec![json!("protocol"), json!("schema")]);
        watches.sort_unstable_by(|left, right| left.as_str().cmp(&right.as_str()));
        routes.push(json!({"role":role,"origin":route["origin"],
            "dependencyKind":route["dependencyKind"],"reaction":route["reaction"],"watches":watches}));
    }
    routes.sort_by(|left, right| left["role"].as_str().cmp(&right["role"].as_str()));
    let mut paths = Vec::new();
    for path in routing["approvedPaths"]
        .as_array()
        .ok_or("Missing routing paths")?
    {
        let mut probe = envelope.clone();
        let mut artifact = envelope["artifacts"][0].clone();
        artifact["path"] = path.clone();
        probe["artifacts"] = json!([artifact]);
        require(
            schemas.validate(ENVELOPE, &probe).is_ok(),
            "routing-path-grammar",
            path.as_str().unwrap_or_default(),
        )?;
        paths.push(path);
    }
    paths.sort_unstable_by(|left, right| left.as_str().cmp(&right.as_str()));
    // Installation-local workspace slugs are absent from this public projection.
    let projection = json!({"manifestKind":routing["manifestKind"],"manifestVersion":routing["manifestVersion"],
        "approvedPaths":paths,"routes":routes});
    let digest = sha256(canonical(&projection));
    require(
        envelope["manifest"]["digest"] == digest,
        "manifest-digest",
        format!(
            "example pins {}, projection digest {digest}",
            envelope["manifest"]["digest"].as_str().unwrap()
        ),
    )
}

fn limitations(schemas: &Contracts, envelope: &Value, vocabulary: &Value) -> Result<()> {
    let vocabulary = vocabulary
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| reject("limitation-enum-missing", "schema.$defs.limitation.enum"))?;
    for limitation in envelope["impact"]["limitations"].as_array().unwrap() {
        require(
            vocabulary.contains(limitation),
            "limitation-vocabulary",
            limitation.as_str().unwrap(),
        )?;
    }
    let mut mutant = envelope.clone();
    mutant["impact"]["limitations"]
        .as_array_mut()
        .unwrap()
        .push(json!("private-payroll-sentinel"));
    require(
        schemas.validate(ENVELOPE, &mutant).is_err(),
        "limitation-not-closed",
        "undeclared limitation token accepted by the schema",
    )
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let schema = SchemaResource::read(
        root,
        ENVELOPE,
        "ai-workspace-event.schema.v0.6.3.json",
        None,
    )?;
    check_schema_keywords(&schema.document)?;
    let vocabulary = schema.document["$defs"]["limitation"]["enum"].clone();
    let schemas =
        Contracts::compile(vec![schema]).map_err(|error| reject("schema-compile", error))?;
    let envelope = read_json_at(root, EXAMPLE)?;
    schemas
        .validate(ENVELOPE, &envelope)
        .map_err(|error| reject("example-invalid", error))?;
    event_key(&envelope)?;
    refuse_mutations(&schemas, &envelope)?;
    privacy(&envelope, "$")?;
    routing(&schemas, &envelope, &read_json_at(root, ROUTING)?)?;
    limitations(&schemas, &envelope, &vocabulary)?;
    Ok(json!({"ok":true,"gate":"ai-workspace-contracts","schema":SCHEMA,"example":EXAMPLE}))
}
