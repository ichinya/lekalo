use lekalo_contract_gates::diagnostic_registry::{
    verify_guard_selftest, verify_live_union, Registry,
};
use lekalo_contract_gates::{read_json_at, unique_json, Contracts, Result, SchemaResource};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const PROTOCOL: &str = "2025-11-25";
const VERSION: &str = "0.8.0";
const TOOLS: &[(&str, &str, &str, &str)] = &[
    ("inspect", "lekalo_inspect", "inspect", "0.8.0"),
    ("impact", "lekalo_impact", "impact", "0.2.16"),
    ("context", "lekalo_context", "context", "0.2.16"),
    ("graph", "lekalo_graph", "graph", "0.2.16"),
    ("validate", "lekalo_validate", "validation", "0.6.4"),
    ("target-status", "lekalo_target_status", "doctor", "0.3.2"),
    (
        "trace-export",
        "lekalo_trace_export",
        "traceManifest",
        "0.2.16",
    ),
];
const ARTIFACTS: usize = 18;

fn tool_artifact(slug: &str, kind: &str) -> String {
    format!("mcp-tool-{slug}-{kind}")
}

fn schema_file(name: &str) -> String {
    format!("{name}.schema.v{VERSION}.json")
}

pub(super) fn load(root: &Path) -> Result<Contracts> {
    let contract_root = root.join("contracts");
    let names = fs::read_dir(&contract_root)?.collect::<std::io::Result<Vec<_>>>()?;
    let mut documents = BTreeMap::new();
    for entry in names {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with("mcp") && name.ends_with(".v0.8.0.json") {
            let bytes = fs::read_to_string(entry.path())?;
            let schema = unique_json::parse(&bytes).map_err(|error| format!("{name}: {error}"))?;
            documents.insert(name.to_owned(), schema);
        }
    }
    assert_eq!(documents.len(), ARTIFACTS, "MCP contract family size");
    for &(slug, ..) in TOOLS {
        for kind in ["input", "output"] {
            let family = tool_artifact(slug, kind);
            let name = schema_file(&family);
            let schema = documents
                .get(&name)
                .ok_or_else(|| format!("Missing {name}"))?;
            assert_eq!(schema["$id"], format!("dev.lekalo.{family}@{VERSION}"));
            assert_eq!(schema["type"], "object", "{name}");
            assert_eq!(schema["additionalProperties"], false, "{name}");
            for keyword in ["oneOf", "anyOf", "allOf", "not", "$ref"] {
                assert!(
                    schema.get(keyword).is_none(),
                    "{name}: root {keyword} is forbidden"
                );
            }
        }
    }
    for family in [
        "mcp-capabilities",
        "mcp-server-config",
        "mcp-resource",
        "mcp-graph-query",
    ] {
        let name = schema_file(family);
        let schema = documents
            .get(&name)
            .ok_or_else(|| format!("Missing {name}"))?;
        assert_eq!(schema["$id"], format!("dev.lekalo.{family}@{VERSION}"));
    }

    let mut resources = documents
        .iter()
        .map(|(name, document)| {
            let uri = document["$id"]
                .as_str()
                .ok_or_else(|| format!("Missing schema identity {name}"))?;
            Ok(SchemaResource {
                name,
                uri: uri.to_owned(),
                fragment: "",
                document: document.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    resources.push(SchemaResource::read(
        root,
        "registry",
        "diagnostic-registry.schema.v0.8.0.json",
        None,
    )?);
    Contracts::compile(resources)
}

fn registry(root: &Path, contracts: &Contracts) -> Result<(Registry, Vec<String>)> {
    let registry = Registry::load_at(root)?;
    contracts.validate("registry", &registry.successor)?;
    assert_eq!(
        registry.successor["schema_version"],
        "lekalo/diagnostic-registry/v0.8.0"
    );
    let expected = [
        ("backend-unavailable", "unavailable"),
        ("cancelled", "unavailable"),
        ("contract-unsupported", "unsupported-version"),
        ("input-invalid", "invalid"),
        ("output-limit", "denied"),
        ("request-limit", "denied"),
        ("result-invalid", "invalid"),
        ("scope-denied", "denied"),
        ("sensitive-output", "denied"),
        ("snapshot-stale", "unavailable"),
        ("timeout", "unavailable"),
    ];
    registry.assert_admitted_family("mcp.", expected.len())?;
    let family = registry.family("mcp.");
    assert_eq!(family.len(), expected.len());
    for (entry, (suffix, status)) in family.iter().zip(expected) {
        assert_eq!(entry["id"], format!("mcp.{suffix}"));
        assert_eq!(entry["allowed_statuses"], json!([status]), "mcp.{suffix}");
    }
    let mut codes: Vec<_> = family
        .iter()
        .map(|entry| entry["code"].as_str().unwrap().to_owned())
        .collect();
    codes.sort();
    assert_eq!(
        codes,
        (1..=11)
            .map(|index| format!("LEK-MCP-{index:03}"))
            .collect::<Vec<_>>()
    );
    Ok((registry, codes))
}

fn inputs(contracts: &Contracts) -> Result<usize> {
    // Combinations governed by semantic admission remain structurally valid.
    let semantic = [
        ("impact", json!({"projectId":"p","mode":"changed"})),
        (
            "impact",
            json!({"projectId":"p","mode":"changed","baseRef":"b","headRef":"h","worktree":true}),
        ),
        ("impact", json!({"projectId":"p","mode":"symbol"})),
        (
            "impact",
            json!({"projectId":"p","mode":"symbol","symbol":"m.s","baseRef":"b"}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"symbol","budget":100}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"symbol","symbol":"a","changedSymbols":["b"],"budget":100}),
        ),
        ("graph", json!({"projectId":"p","mode":"path","from":"a"})),
    ];
    let invalid = [
        ("inspect", json!({"projectId":"p"})),
        (
            "inspect",
            json!({"projectId":"p","symbol":"s","include":["nope"]}),
        ),
        ("inspect", json!({"projectId":"p","symbol":"s","extra":1})),
        ("inspect", json!({"projectId":"../p","symbol":"s"})),
        ("impact", json!({"projectId":"p","mode":"write"})),
        (
            "impact",
            json!({"projectId":"p","mode":"symbol","symbol":"s","depth":999}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"symbol","symbol":"s"}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"symbol","symbol":"s","budget":0}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"changed","changedSymbols":[],"budget":1}),
        ),
        ("graph", json!({"projectId":"p","mode":"teleport"})),
        ("validate", json!({"projectId":"p","module":"../etc"})),
        (
            "target-status",
            json!({"projectId":"p","targetId":"Not_Valid"}),
        ),
        (
            "trace-export",
            json!({"projectId":"p","manifestRef":"/abs/path"}),
        ),
    ];
    let minimal = [
        ("inspect", json!({"projectId":"p","symbol":"m.s"})),
        (
            "impact",
            json!({"projectId":"p","mode":"symbol","symbol":"m.s"}),
        ),
        (
            "impact",
            json!({"projectId":"p","mode":"changed","baseRef":"b","worktree":true}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"symbol","symbol":"m.s","budget":100}),
        ),
        (
            "context",
            json!({"projectId":"p","mode":"changed","changedSymbols":["a"],"budget":10}),
        ),
        ("graph", json!({"projectId":"p","mode":"export"})),
        ("validate", json!({"projectId":"p"})),
        ("target-status", json!({"projectId":"p"})),
        ("trace-export", json!({"projectId":"p","manifestRef":"m"})),
    ];
    for (slug, document) in semantic.iter().chain(&minimal) {
        contracts.validate(&schema_file(&tool_artifact(slug, "input")), document)?;
    }
    for (slug, document) in &invalid {
        let schema = schema_file(&tool_artifact(slug, "input"));
        contracts.rejects(&schema, document);
    }
    Ok(semantic.len() + invalid.len())
}

fn output_envelope(tool: &(&str, &str, &str, &str), status: &str, result: &Value) -> Value {
    let (slug, name, pin, version) = *tool;
    let family = tool_artifact(slug, "output");
    let mut document = json!({
        "schemaVersion": format!("lekalo/{family}/v{VERSION}"),
        "identity": format!("dev.lekalo.{family}@{VERSION}"),
        "tool": name,
        "scope": {"projectId":"planner","groupId":null},
        "snapshotRef": format!("sha256-{}", "a".repeat(64)),
        "status": status,
        "contractPins": {
            "diagnostic":"0.2.16", "diagnosticRegistry":VERSION, "protocolProfile":PROTOCOL,
            (pin): version
        },
        "diagnostics": []
    });
    if status == "valid" {
        document["result"] = result.clone();
    } else {
        document["failure"] = json!({"failureClass":"scope-denied"});
    }
    document
}

fn receipt(family: &str, version: &str, key: &str, payload: &Value) -> Value {
    json!({
        "schemaVersion": format!("lekalo/{family}/v{version}"),
        "identity": format!("dev.lekalo.{family}@{version}"),
        (key): payload
    })
}

fn coherent(value: &Value) -> bool {
    if value["status"] == "valid" {
        value.get("result").is_some() && value.get("failure").is_none()
    } else {
        value["failure"].get("failureClass").is_some() && value.get("result").is_none()
    }
}

fn outputs(contracts: &Contracts, root: &Path) -> Result<(Value, Value)> {
    let mut inspect = read_json_at(
        root,
        "tests/fixtures/inspect/golden/planner.focus_task.json",
    )?["inspect"]
        .clone();
    // The pinned receipt belongs to the legacy source model. The MCP wrapper
    // uses the successor discriminator and leaves the fixture payload intact.
    inspect["schemaVersion"] = json!("lekalo/inspect/v0.8.0");
    inspect["identity"] = json!("dev.lekalo.inspect@0.8.0");
    let inspect = receipt("inspect", VERSION, "inspect", &inspect);
    let doctor = receipt(
        "doctor",
        "0.3.2",
        "doctor",
        &read_json_at(root, "tests/fixtures/doctor/status.golden.json")?,
    );
    let graph = read_json_at(root, "tests/fixtures/graph/golden/planner.graph.json")?;
    let validation = read_json_at(
        root,
        "tests/fixtures/validation/golden/valid-base-strict-envelope.json",
    )?;
    let mut trace = receipt(
        "trace-manifest",
        "0.2.16",
        "trace",
        &read_json_at(root, "tests/fixtures/trace/golden/planner.trace.json")?,
    );
    trace["manifestDigest"] = json!(fs::read_to_string(
        root.join("tests/fixtures/trace/golden/planner.trace.sha256")
    )?
    .trim());
    let payloads = [
        inspect.clone(),
        receipt(
            "impact",
            "0.2.16",
            "impact",
            &read_json_at(root, "tests/fixtures/impact/golden/planner.impact.json")?,
        ),
        receipt(
            "context",
            "0.2.16",
            "context",
            &read_json_at(root, "tests/fixtures/context/golden/planner.context.json")?,
        ),
        json!({"mode":"export","export":graph}),
        validation.clone(),
        doctor.clone(),
        trace,
    ];
    for (tool, payload) in TOOLS.iter().zip(payloads) {
        let schema = schema_file(&tool_artifact(tool.0, "output"));
        contracts.validate(&schema, &output_envelope(tool, "valid", &payload))?;
        contracts.validate(&schema, &output_envelope(tool, "denied", &Value::Null))?;
    }

    let inspect_schema = schema_file("mcp-tool-inspect-output");
    let mut incoherent = output_envelope(&TOOLS[0], "denied", &Value::Null);
    incoherent["result"] = inspect.clone();
    contracts.rejects(&inspect_schema, &incoherent);
    assert!(
        !coherent(&incoherent),
        "Semantic validator missed a result on a refusal"
    );
    let mut no_result = output_envelope(&TOOLS[0], "valid", &inspect);
    no_result.as_object_mut().unwrap().shift_remove("result");
    contracts.rejects(&inspect_schema, &no_result);
    let payload = receipt(
        "inspect",
        VERSION,
        "inspect",
        &json!({"attackerExtra":"unconstrained"}),
    );
    contracts.rejects(
        &inspect_schema,
        &output_envelope(&TOOLS[0], "valid", &payload),
    );
    let mut forged = output_envelope(&TOOLS[0], "denied", &Value::Null);
    forged["diagnostics"] = json!([{"anything":"not-a-diagnostic"}]);
    contracts.rejects(&inspect_schema, &forged);
    if let Some(sample) = validation["diagnostics"]
        .as_array()
        .and_then(|items| items.first())
    {
        let mut envelope = output_envelope(&TOOLS[4], "valid", &validation);
        envelope["diagnostics"] = json!([sample]);
        contracts.validate(&schema_file("mcp-tool-validate-output"), &envelope)?;
    }

    let node_id = "operation:planner.focus_task";
    let node = graph["nodes"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == node_id))
        .ok_or("Missing graph show fixture")?;
    let edges = graph["edges"].as_array().ok_or("Missing graph edges")?;
    let dependencies: Vec<_> = edges
        .iter()
        .filter(|edge| edge["from"] == node_id)
        .collect();
    let dependents: Vec<_> = edges.iter().filter(|edge| edge["to"] == node_id).collect();
    let show = json!({"mode":"show","query":{"node":node,"dependencies":dependencies,"dependents":dependents}});
    contracts.validate(
        &schema_file("mcp-tool-graph-output"),
        &output_envelope(&TOOLS[3], "valid", &show),
    )?;
    Ok((inspect, doctor))
}

fn manifest(contracts: &Contracts, codes: &[String]) -> Result<()> {
    let tools: Vec<_> = TOOLS.iter().map(|&(slug, name, ..)| {
        let pin = |kind| {
            let family = tool_artifact(slug, kind);
            json!({"identity":format!("dev.lekalo.{family}@{VERSION}"),"discriminator":format!("lekalo/{family}/v{VERSION}")})
        };
        json!({"name":name,"title":format!("Lekalo {slug}"),"input":pin("input"),"output":pin("output")})
    }).collect();
    let resources: Vec<_> = [
        ("project-summary","summary"), ("module-list","modules"), ("symbol-metadata","symbol/{symbol}"),
        ("target-status","targets"), ("diagnostics","diagnostics"),
    ].into_iter().map(|(kind, path)| json!({
        "kind":kind,"uriTemplate":format!("lekalo://{{projectId}}/{path}"),"description":"closed family"
    })).collect();
    let shape = json!({
        "schemaVersion":"lekalo/mcp-capabilities/v0.8.0", "identity":"dev.lekalo.mcp-capabilities@0.8.0",
        "protocol":{"name":"mcp","transport":"stdio","profile":PROTOCOL,"frameDelimiter":"lf"},
        "server":{"name":"lekalo","readOnly":true},
        "limits": {
            "frameBytes":262144,"maxResponseBytes":1048576,"maxResponseBytesCeiling":4194304,
            "timeoutMs":30000,"timeoutMsCeiling":120000,"concurrentCalls":4,"queuedRequests":16,
            "semanticRoots":128,"pageSize":100,"pageSizeCeiling":500,"watchedIdentities":256,"nestingDepth":64,
        },
        "tools":tools, "resources":resources,
        "pins": {
            "diagnostic":"lekalo/diagnostic/v0.2.16","diagnosticRegistry":"dev.lekalo.diagnostic-registry@0.8.0",
            "serverConfig":"dev.lekalo.mcp-server-config@0.8.0","graphQuery":"dev.lekalo.mcp-graph-query@0.8.0",
        },
        "diagnosticCodes": codes
    });
    contracts.validate(&schema_file("mcp-capabilities"), &shape)
}

fn resources(contracts: &Contracts, inspect: &Value, doctor: &Value) -> Result<()> {
    let summary = json!({
        "project":"planner","modelVersion":"0.2.16","moduleCount":3,"definitionCount":13,"unknownStates":[]
    });
    let base = json!({
        "schemaVersion":"lekalo/mcp-resource/v0.8.0",
        "identity":"dev.lekalo.mcp-resource@0.8.0",
        "kind":"project-summary", "uri":"lekalo://planner/summary",
        "scope":{"projectId":"planner","groupId":null},
        "revision":format!("sha256-{}", "c".repeat(64)),
        "data":summary,
    });
    let schema = schema_file("mcp-resource");
    contracts.validate(&schema, &base)?;
    let modules = json!({"modules":[{"id":"planner","definitionCount":7}]});
    let diagnostics = json!({"diagnosticCount":0,"evidenceCount":0,"complete":true,"reasons":[]});
    for (path, kind, data) in [
        ("summary", "project-summary", &summary),
        ("modules", "module-list", &modules),
        ("symbol/planner.focus_task", "symbol-metadata", inspect),
        ("symbol/planner%2Efocus_task", "symbol-metadata", inspect),
        ("g/planner-review/summary", "project-summary", &summary),
        (
            "g/planner-review/symbol/notify.send_digest",
            "symbol-metadata",
            inspect,
        ),
        ("targets", "target-status", doctor),
        ("diagnostics", "diagnostics", &diagnostics),
    ] {
        let mut envelope = base.clone();
        envelope["uri"] = json!(format!("lekalo://planner/{path}"));
        envelope["kind"] = json!(kind);
        envelope["data"] = data.clone();
        contracts.validate(&schema, &envelope)?;
    }
    Ok(())
}

pub fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    verify_guard_selftest(root)?;
    let contracts = load(root)?;
    let (registry, codes) = registry(root, &contracts)?;
    let cases = inputs(&contracts)?;
    let (inspect, doctor) = outputs(&contracts, root)?;
    manifest(&contracts, &codes)?;
    resources(&contracts, &inspect, &doctor)?;
    Ok(json!({
        "ok":true,"gate":"mcp-contracts","artifacts": ARTIFACTS,"tools": TOOLS.len(),
        "registryEntries": registry.successor["entries"].as_array().unwrap().len(),
        "mcpCodes":codes.len(), "semanticCases": cases
    }))
}
