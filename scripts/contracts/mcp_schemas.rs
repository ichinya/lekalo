use crate::{golden_publication, save, DIALECT};
use lekalo_contract_gates::{unique_json, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

const VERSION: &str = "0.8.0";
const SHAPES: &str = include_str!("mcp_schema_shapes.json");
const LOCAL_REF: &str = "#/$defs/";
const UPSTREAM: &[(&str, &str)] = &[
    ("inspect", "inspect.schema.v0.8.0.json"),
    ("impact", "impact.schema.v0.2.16.json"),
    ("context", "context-capsule.schema.v0.2.16.json"),
    ("context8", "context-capsule.schema.v0.8.0.json"),
    ("graph", "graph.schema.v0.2.16.json"),
    ("graph8", "graph.schema.v0.8.0.json"),
    ("trace", "trace-manifest.schema.v0.2.16.json"),
    ("doctor", "doctor.schema.v0.3.2.json"),
];

fn namespace(value: &mut Value, before: &str, after: &str) {
    match value {
        Value::Array(values) => values
            .iter_mut()
            .for_each(|value| namespace(value, before, after)),
        Value::Object(object) => {
            if let Some(Value::String(reference)) = object.get_mut("$ref") {
                if let Some(tail) = reference.strip_prefix(before) {
                    *reference = format!("{after}{tail}");
                }
            }
            object
                .values_mut()
                .for_each(|value| namespace(value, before, after));
        }
        _ => {}
    }
}

fn qualified(mut value: Value, prefix: &str) -> Value {
    namespace(&mut value, LOCAL_REF, &format!("{LOCAL_REF}{prefix}."));
    value
}

fn read(file: &str) -> Result<Value> {
    let source = fs::read_to_string(format!("contracts/{file}"))?;
    unique_json::parse(&source).map_err(|error| format!("{file}: {error}").into())
}

fn bundle(source: &Value, prefix: &str) -> Result<Map<String, Value>> {
    let mut shape = json!({"type": "object"});
    for key in ["properties", "required"] {
        if let Some(value) = source.get(key) {
            shape[key] = value.clone();
        }
    }
    if source["additionalProperties"] == false {
        shape["additionalProperties"] = json!(false);
    }
    let mut definitions = Map::new();
    definitions.insert(format!("{prefix}.Root"), qualified(shape, prefix));
    if let Some(upstream) = source.get("$defs") {
        for (name, value) in upstream
            .as_object()
            .ok_or("Malformed upstream definitions")?
        {
            definitions.insert(format!("{prefix}.{name}"), qualified(value.clone(), prefix));
        }
    }
    Ok(definitions)
}

struct Bundles {
    payloads: std::collections::BTreeMap<&'static str, Map<String, Value>>,
    diagnostic: Value,
    validation: Map<String, Value>,
    graph_metadata: Value,
}

impl Bundles {
    fn load() -> Result<Self> {
        let sources = UPSTREAM
            .iter()
            .map(|&(prefix, file)| Ok((prefix, read(file)?)))
            .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
        let payloads = sources
            .iter()
            .map(|(&prefix, value)| Ok((prefix, bundle(value, prefix)?)))
            .collect::<Result<_>>()?;
        let source = read("validation-report.schema.v0.6.4.json")?;
        let definitions = source["$defs"]
            .as_object()
            .ok_or("Missing Validation definitions")?;
        let mut diagnostic = definitions
            .get("diagnosticItem")
            .ok_or("Missing diagnostic item")?
            .clone();
        diagnostic["properties"]["registry_version"] = json!({
            "description": "The exact registry version the item resolves against: the MCP union successor (0.8.0) for transport diagnostics, or the accepted predecessor pin of a preserved domain diagnostic.",
            "enum": ["0.2.16", "0.6.4", "0.6.5", "0.8.0"],
        });
        let validation = definitions
            .iter()
            .filter(|(name, _)| *name != "diagnosticItem")
            .map(|(name, value)| {
                (
                    format!("validation.{name}"),
                    qualified(value.clone(), "validation"),
                )
            })
            .collect();
        Ok(Self {
            payloads,
            validation,
            diagnostic: qualified(diagnostic, "validation"),
            graph_metadata: qualified(sources["graph"]["properties"]["metadata"].clone(), "graph"),
        })
    }

    fn extend(&self, destination: &mut Map<String, Value>, prefixes: &[&str]) {
        for prefix in prefixes {
            destination.extend(self.payloads[prefix].clone());
        }
    }
}

fn input(shapes: &Value, slug: &str, tool: &Value) -> Value {
    let mut shape = shapes["inputEnvelope"].clone();
    shape["$schema"] = json!(DIALECT);
    shape["$id"] = json!(format!("dev.lekalo.mcp-tool-{slug}-input@{VERSION}"));
    shape["title"] = json!(format!("Lekalo MCP tool input: {slug}"));
    shape["description"] = json!(format!("Issue #33 closed request grammar of the {slug} tool. Structural violations (missing, unknown, wrong-typed, or out-of-range members) are JSON-RPC -32602; cross-field semantic invariants are the typed mcp.input-invalid refusal. projectId must name a server-catalog project; groupId an optional catalog group of that project."));
    shape["properties"]
        .as_object_mut()
        .unwrap()
        .extend(tool["inputMembers"].as_object().unwrap().clone());
    shape["required"]
        .as_array_mut()
        .unwrap()
        .extend(tool["inputRequired"].as_array().unwrap().iter().cloned());
    shape
}

fn output(shapes: &Value, bundles: &Bundles, slug: &str, tool: &Value) -> Value {
    let family = format!("mcp-tool-{slug}-output");
    let identity = format!("dev.lekalo.{family}@{VERSION}");
    let mut shape = shapes["outputEnvelope"].clone();
    shape["$schema"] = json!(DIALECT);
    shape["$id"] = json!(identity);
    shape["title"] = json!(format!("Lekalo MCP tool output: {slug}"));
    shape["description"] = json!(format!("Issue #33 closed result envelope of the {slug} tool. status \"valid\" carries the preserved core receipt in \"result\"; every other status carries the typed \"failure\" branch and never a fabricated payload. The status/result|failure coherence is the published conditional; embedded core payloads are the exact bundled upstream definitions."));
    let properties = &mut shape["properties"];
    properties["schemaVersion"] = json!({"const":format!("lekalo/{family}/v{VERSION}")});
    properties["identity"] = json!({"const": identity});
    properties["tool"] = json!({"const": tool["name"]});
    properties["result"] = tool["result"].clone();
    let pins = &mut properties["contractPins"];
    for (name, pin) in tool["outputPins"].as_object().unwrap() {
        pins["properties"][name] = pin.clone();
        pins["required"].as_array_mut().unwrap().push(json!(name));
    }
    if matches!(slug, "context" | "graph") {
        let conditions: Vec<_> = [("0.2.16", "2"), (VERSION, "8")].into_iter().map(|(version, suffix)| json!({
            "if": { "properties": { "contractPins": {
                "type": "object", "properties": { (slug): {"const": version} }, "required": [slug]
            } }, "required": ["contractPins"] },
            "then": { "properties": { "result": { "$ref": format!("{LOCAL_REF}{slug}Result{suffix}") } } },
        })).collect();
        shape["then"]["allOf"] = json!(conditions);
    }
    let mut definitions = Map::new();
    definitions.insert("_anchor".into(), json!({}));
    definitions.extend(bundles.validation.clone());
    definitions.insert("diagnosticItem".into(), bundles.diagnostic.clone());
    let prefixes: &[&str] = match slug {
        "inspect" => &["inspect"],
        "impact" => &["impact"],
        "context" => &["context", "context8"],
        "graph" => &["graph", "graph8"],
        "target-status" => &["doctor"],
        "trace-export" => &["trace"],
        "validate" => &[],
        _ => unreachable!("Unknown tool slug"),
    };
    bundles.extend(&mut definitions, prefixes);
    if slug == "context" {
        definitions.extend(shapes["contextDefs"].as_object().unwrap().clone());
    }
    if slug == "graph" {
        definitions.insert("graph.metadata".into(), bundles.graph_metadata.clone());
        for (name, value) in shapes["graphDefs"].as_object().unwrap() {
            definitions.insert(name.clone(), value.clone());
            if name == "graphQuery" {
                let mut successor = value.clone();
                namespace(&mut successor, "#/$defs/graph.", "#/$defs/graph8.");
                definitions.insert("graphQuery8".into(), successor);
            }
        }
    }
    shape["$defs"] = Value::Object(definitions);
    shape
}

fn integer_controls() -> Result<()> {
    let source = r#"{"minimum":-9223372036854775808,"maximum":9223372036854775807,"safe":9007199254740991,"text":"9223372036854775807","escaped":"quote \" and 9223372036854775807","nested":[18446744073709551615,18446744073709551616]}"#;
    let document = unique_json::parse(source)?;
    assert_eq!(document.to_string(), source);
    assert_eq!(qualified(document.clone(), "test").to_string(), source);
    let extreme = r#"{"maximum":9223372036854775807,"minimum":-9223372036854775808}"#;
    assert_eq!(
        json!({"copy": qualified(unique_json::parse(extreme)?, "test")}).to_string(),
        format!(r#"{{"copy":{extreme}}}"#)
    );
    assert_eq!(
        json!({"text": document["text"]}).to_string(),
        r#"{"text":"9223372036854775807"}"#
    );
    // The Rust writer keeps number tokens directly, so strings that matched
    // the old marker prefix now round-trip without colliding with numbers.
    for source in [
        r#"{"value":"__lekalo_schema_integer_0__"}"#,
        r#"{"value":"\u005f_lekalo_schema_integer_0__"}"#,
    ] {
        assert_eq!(
            unique_json::parse(source)?["value"],
            "__lekalo_schema_integer_0__"
        );
    }
    assert!(unique_json::parse(r#"{"maximum":9223372036854775807,}"#).is_err());
    Ok(())
}

pub fn generate(check: bool) -> Result<Value> {
    integer_controls()?;
    let shapes = unique_json::parse(SHAPES)?;
    let bundles = Bundles::load()?;
    let tools = shapes["tools"]
        .as_object()
        .ok_or("Missing MCP tool schema declarations")?;
    let mut context_result = shapes["contextResult"].clone();
    let mut definitions = Map::new();
    bundles.extend(&mut definitions, &["context", "context8"]);
    context_result["$defs"] = Value::Object(definitions);
    let mut documents = vec![("context-result".to_owned(), context_result)];
    documents.extend(
        tools
            .iter()
            .map(|(slug, tool)| (format!("mcp-tool-{slug}-input"), input(&shapes, slug, tool))),
    );
    documents.extend(tools.iter().map(|(slug, tool)| {
        (
            format!("mcp-tool-{slug}-output"),
            output(&shapes, &bundles, slug, tool),
        )
    }));
    let mut resource = shapes["resource"].clone();
    let mut definitions = Map::new();
    definitions.insert("diagnosticItem".into(), bundles.diagnostic.clone());
    definitions.extend(bundles.validation.clone());
    bundles.extend(&mut definitions, &["inspect", "doctor"]);
    resource["$defs"] = Value::Object(definitions);
    documents.extend([
        ("mcp-capabilities".into(), shapes["capabilities"].clone()),
        ("mcp-server-config".into(), shapes["serverConfig"].clone()),
        ("mcp-resource".into(), resource),
        ("mcp-graph-query".into(), shapes["graphQuery"].clone()),
    ]);
    let mut staged = Vec::new();
    for (family, value) in &documents {
        let path = format!("contracts/{family}.schema.v{VERSION}.json");
        if check {
            save(&path, value, true)?;
        } else {
            let path = PathBuf::from(path);
            let bytes = (serde_json::to_string_pretty(value)? + "\n").into_bytes();
            let before = golden_publication::current(&path)?;
            if before.as_deref() != Some(&bytes) {
                staged.push(golden_publication::StagedWrite::new(path, &bytes, before)?);
            }
        }
    }
    golden_publication::publish(staged)?;
    Ok(
        json!({"ok": true, "gate": "mcp-schemas", "artifacts": documents.len(), "integerControls": 7}),
    )
}
