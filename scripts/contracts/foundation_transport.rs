use crate::{assert_source_tokens, canonical, fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, Contracts, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

const HTTP: &str = "transport-http.schema.v0.4.0.json";
const MCP: &str = "transport-mcp.schema.v1.3.7.json";
const HTTP_VERSION: &str = "lekalo/transport-http/v0.4.0";
const MCP_VERSION: &str = "lekalo/transport-mcp/v1.3.7";
const ROOT: &str = "tests/fixtures/transport-http";

fn enum_set(value: &Value) -> BTreeSet<&str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect()
}

fn http_pins() -> Result<()> {
    let schema = read_json(&format!("contracts/{HTTP}"))?;
    let properties = &schema["properties"];
    assert_eq!(properties["schemaVersion"]["const"], HTTP_VERSION);
    assert_eq!(
        properties["identity"]["const"],
        "dev.lekalo.transport-http@0.4.0"
    );
    assert_eq!(schema["additionalProperties"], false);
    let defs = &schema["$defs"];
    for field in ["endpointBinding", "securityScheme", "errorDefaults"] {
        assert!(
            defs.get(field).is_some(),
            "missing HTTP schema definition {field}"
        );
    }
    let schemes = enum_set(&defs["securityScheme"]["properties"]["kind"]["enum"]);
    assert_eq!(
        schemes,
        [
            "none",
            "bearer",
            "api-key",
            "basic",
            "oauth2",
            "mutual-tls",
            "custom"
        ]
        .into_iter()
        .collect()
    );
    let actors = enum_set(&defs["actor"]["enum"]);
    assert_eq!(
        actors,
        [
            "public",
            "identity.user",
            "identity.service",
            "system.job",
            "internal"
        ]
        .into_iter()
        .collect()
    );
    let capabilities = enum_set(&defs["capabilityKind"]["enum"]);
    assert!(["streaming", "upload", "download"]
        .iter()
        .all(|capability| capabilities.contains(capability)));
    let endpoint = &defs["endpointBinding"]["properties"];
    for (bound, expected) in [
        (&properties["endpoints"]["maxItems"], 2048),
        (&endpoint["params"]["maxItems"], 64),
        (&endpoint["errors"]["maxItems"], 256),
        (&properties["securitySchemes"]["maxItems"], 64),
        (&endpoint["scenarios"]["maxItems"], 32),
    ] {
        assert_eq!(*bound, expected);
    }
    assert_source_tokens(
        "crates/lekalo-core/src/transport_http/version.rs",
        &[
            r#"FAMILY: &str = "dev.lekalo.transport-http""#,
            r#"VERSION: &str = "0.4.0""#,
            r#"IDENTITY: &str = "dev.lekalo.transport-http@0.4.0""#,
            r#"SCHEMA_VERSION: &str = "lekalo/transport-http/v0.4.0""#,
            r#"IR_IDENTITY: &str = "dev.lekalo.ir@0.2.16""#,
            r#"WIRE_DIALECT: &str = "lekalo-http-wire/v1""#,
            "MAX_ENDPOINTS: usize = 2048",
            "MAX_PARAMS: usize = 64",
            "MAX_ERROR_MAP: usize = 256",
            "MAX_SCHEMES: usize = 64",
            "MAX_SCENARIOS: usize = 32",
            "MAX_CANONICAL_BYTES: usize = 1024 * 1024",
        ],
    )?;
    assert_source_tokens(
        "crates/lekalo-core/src/transport_http/project.rs",
        &[
            "pub const NAMESPACE_NODE",
            "pub const NAMESPACE_LARAVEL",
            "pub const NAMESPACE_GO",
            "pub const NAMESPACE_RUST",
            r#""namespace-unknown""#,
            "ENDPOINT_UNRESOLVED",
        ],
    )
}

fn projections() -> Result<usize> {
    let mut cores = BTreeSet::new();
    let namespaces = ["go", "laravel", "node", "rust"];
    for namespace in namespaces {
        let path = format!("{ROOT}/projected/{namespace}/{namespace}.expect.json");
        let source = fs::read_to_string(repository().join(&path))?;
        let mut document: Value = serde_json::from_str(&source)?;
        assert_eq!(document["namespace"], namespace, "{path}");
        assert_eq!(
            canonical(&document),
            source,
            "noncanonical projection {path}"
        );
        document.as_object_mut().unwrap().shift_remove("namespace");
        for route in document["routes"].as_array_mut().unwrap() {
            route.as_object_mut().unwrap().shift_remove("handler");
        }
        cores.insert(canonical(&document));
    }
    assert_eq!(
        cores.len(),
        1,
        "HTTP namespaces have different canonical cores"
    );
    Ok(namespaces.len())
}

fn mcp_controls(schemas: &Contracts) -> Result<usize> {
    let schema = read_json(&format!("contracts/{MCP}"))?;
    assert_eq!(schema["properties"]["schemaVersion"]["const"], MCP_VERSION);
    assert_eq!(
        schema["properties"]["identity"]["const"],
        "dev.lekalo.transport-mcp@1.3.7"
    );
    assert_eq!(schema["additionalProperties"], false);
    let digest = format!("sha256:{}", "a".repeat(64));
    let input = json!({
        "type":"object","properties":{"task_id":{"type":"string","minLength":1}},
        "required":["task_id"],"additionalProperties":false,
    });
    let valid = json!({
        "schemaVersion":MCP_VERSION,"identity":"dev.lekalo.transport-mcp@1.3.7",
        "attachmentRevision":"1.3.7","projectId":"planner",
        "modelRef":{"modelVersion":"1.3.6","digest":digest},
        "irRef":{"identity":"dev.lekalo.ir@1.3.6","digest":digest},
        "servers":[{"id":"planner_mcp","surface":"mcp/tools/v1","title":"Planner MCP"}],
        "tools":[{
            "server":"planner_mcp","name":"focus_task","invokes":"planner.focus_task","inputSchema":input,
            "inputBindings":[{"wire":"task_id","field":"input.task_id","required":true}],
            "result":{
                "structured":{
                    "schema":{"type":"object","properties":{"task_id":{"type":"string"}},"required":["task_id"],"additionalProperties":false},
                    "bindings":[{"wire":"task_id","field":"output.task_id"}],
                },
                "content":[{"kind":"text","mimeType":"text/plain","field":"output.task_id"}],
                "errors":[{"error":"planner.task_not_found","isError":true,"code":"TASK_NOT_FOUND"}],
            },
            "auth":{"actor":"identity.user","roles":["member"],"policyRef":"planner.focus_owner_only"},
        }],
    });
    schemas.validate("mcp", &valid)?;
    let mutations: [fn(&mut Value); 6] = [
        |doc| {
            doc["tools"][0]["inputSchema"]["properties"]["task_id"] =
                json!({"type":"string","$ref":"#/$defs/x"})
        },
        |doc| {
            doc["tools"][0]["inputSchema"]["properties"]["task_id"] =
                json!({"anyOf":[{"type":"string"}]})
        },
        |doc| doc["tools"][0]["inputSchema"]["additionalProperties"] = json!(true),
        |doc| doc["tools"][0]["result"]["errors"][0]["isError"] = json!(false),
        |doc| {
            let result = doc["tools"][0]["result"].as_object_mut().unwrap();
            result.shift_remove("structured");
            result.shift_remove("content");
        },
        |doc| doc["extra"] = json!(true),
    ];
    for change in mutations {
        let mut malformed = valid.clone();
        change(&mut malformed);
        schemas.rejects("mcp", &malformed);
    }
    assert_source_tokens(
        "crates/lekalo-core/src/transport_mcp/version.rs",
        &[
            r#"FAMILY: &str = "dev.lekalo.transport-mcp""#,
            r#"VERSION: &str = "1.3.7""#,
            r#"IDENTITY: &str = "dev.lekalo.transport-mcp@1.3.7""#,
            r#"SCHEMA_VERSION: &str = "lekalo/transport-mcp/v1.3.7""#,
            r#"SOURCE_PATH: &str = "lekalo/transport-mcp.yaml""#,
        ],
    )?;
    Ok(mutations.len())
}

pub fn verify() -> Result<Value> {
    http_pins()?;
    let schemas = schema_names(&[("http", HTTP), ("mcp", MCP)])?;
    let folder = format!("{ROOT}/valid");
    let goldens = fixtures(&folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<Vec<_>>();
    assert!(!goldens.is_empty(), "missing HTTP transport goldens");
    for name in &goldens {
        schemas.validate("http", &read_json(&format!("{folder}/{name}"))?)?;
    }
    let folder = format!("{ROOT}/invalid");
    let vectors = fixtures(&folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !name.ends_with(".expect.json"))
        .collect::<Vec<_>>();
    assert!(
        !vectors.is_empty(),
        "missing HTTP transport refusal vectors"
    );
    let rule_id = Regex::new(r"^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$")?;
    let mut contextual = 0;
    for name in &vectors {
        let case = name.strip_suffix(".json").unwrap();
        let vector = read_json(&format!("{folder}/{name}"))?;
        let expectation = read_json(&format!("{folder}/{case}.expect.json"))?;
        let rule = expectation["rule"].as_str().unwrap_or_default();
        assert!(
            rule_id.is_match(rule) && rule.starts_with("transport."),
            "{name}: invalid refusal rule {rule}"
        );
        contextual += usize::from(schemas.validate("http", &vector).is_ok());
    }
    let namespaces = projections()?;
    let mcp = mcp_controls(&schemas)?;
    Ok(json!({
        "ok":true,"validator":"boon","schema":HTTP_VERSION,"mcpSchema":MCP_VERSION,
        "mcpInvalidCases":mcp,"goldens":goldens.len(),"invalidVectors":vectors.len(),
        "schemaAcceptedContextualVectors":contextual,"projectedNamespaces":namespaces,
    }))
}
