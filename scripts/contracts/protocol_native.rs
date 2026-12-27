use crate::{object, read, reference, save, strings, successor, target, DIALECT};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};

const VERSION: &str = "0.9.1";
const PLAN: &str = "contracts/native-gate-plan.schema.v0.4.0.json";
const POLICY: &str = "contracts/native-gate-policy.schema.v0.4.0.json";

fn embed(target: &mut Value, mut source: Value, prefix: &str, document_name: &str) -> Value {
    strings(&mut source, &|value| {
        value
            .strip_prefix("#/$defs/")
            .map(|name| format!("#/$defs/{prefix}{name}"))
    });
    let object = source.as_object_mut().expect("schema document");
    let definitions = object.shift_remove("$defs");
    object.shift_remove("$id");
    object.shift_remove("$schema");
    if target.get("$defs").is_none() {
        target["$defs"] = json!({});
    }
    let definitions_target = target["$defs"].as_object_mut().expect("target definitions");
    if let Some(definitions) = definitions {
        for (name, value) in definitions
            .as_object()
            .expect("embedded schema definitions")
        {
            definitions_target.insert(format!("{prefix}{name}"), value.clone());
        }
    }
    definitions_target.insert(document_name.to_owned(), source);
    reference(document_name)
}

pub fn protocol(check: bool) -> Result<()> {
    let mut document = successor("0.9.0", VERSION,
        "Successor 0.9.1 carries the complete immutable native plan in successful plan-native responses. Its digest and bounded summary must agree with the complete document; a summary alone cannot authorize production execution. Every predecessor keeps its published wire members.")?;
    // The successor expands only the inherited segment's first-character class.
    strings(&mut document, &|text| {
        text.contains("[a-z0-9.][a-z0-9._-]")
            .then(|| text.replace("[a-z0-9.][a-z0-9._-]", "[a-z0-9._][a-z0-9._-]"))
    });
    let plan = embed(
        &mut document,
        read(PLAN)?,
        "NativePlan_",
        "NativePlanDocument",
    );
    document["$defs"]["nativePlanRef"]["properties"]["plan"] = plan.clone();
    document["$defs"]["responseEnvelope"]["allOf"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "if": {"type": "object", "required": ["operation", "status"], "properties": {
                "operation": {"const": "plan-native"}, "status": {"const": "ok"}
            }},
            "then": {"type": "object", "required": ["result"], "properties": {"result": {
                "type": "object", "required": ["native_plan"], "properties": {"native_plan": {
                    "type": "object", "required": ["plan"], "properties": {"plan": plan}
                }}
            }}},
        }));
    save(&target(VERSION), &document, check)
}

fn contract(family: &str, version: &str, properties: Value) -> Value {
    let mut schema = json!({
        "$schema": DIALECT,
        "$id": format!("https://dev.lekalo/native-{family}.schema.v{version}.json"),
        "title": format!("Lekalo native {family} {version}"),
    });
    let mut fields =
        json!({"schema_version": {"const": format!("lekalo/native-{family}/v{version}")}});
    fields
        .as_object_mut()
        .unwrap()
        .extend(properties.as_object().unwrap().clone());
    schema
        .as_object_mut()
        .unwrap()
        .extend(object(fields).as_object().unwrap().clone());
    schema
}

fn array(items: Value, maximum: usize) -> Value {
    json!({"type": "array", "minItems": 1, "maxItems": maximum, "uniqueItems": true, "items": items})
}

pub fn contracts(check: bool) -> Result<()> {
    let digest = json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"});
    let token = json!({"type": "string", "pattern": "^[a-z0-9][a-z0-9._-]{0,127}$"});
    let release =
        json!({"type": "string", "pattern": r"^[0-9]+\.[0-9]+\.[0-9]+$", "maxLength": 32});
    let mut policy = contract(
        "execution-policy",
        VERSION,
        json!({
            "allow_execution": {"type": "boolean"}, "platforms": {"const": ["windows"]},
            "runtime_profile": {"const": "windows-node-lpac-job-v1"}, "planning_policy": {},
        }),
    );
    policy["properties"]["planning_policy"] =
        embed(&mut policy, read(POLICY)?, "Policy_", "Policy_Document");
    let catalog = contract(
        "tool-catalog",
        VERSION,
        json!({"tools": array(object(json!({
        "id": token, "program": {"type": "string", "minLength": 1, "maxLength": 4096},
        "artifact_digest": digest, "program_digest": digest, "version": release,
    })), 32)}),
    );
    let custody = [
        "policy_digest",
        "profile_digest",
        "catalog_digest",
        "adapter_manifest_digest",
        "adapter_package_digest",
        "adapter_entry_digest",
        "source_manifest_digest",
    ]
    .into_iter()
    .map(|name| (name.to_owned(), digest.clone()))
    .collect();
    let mut plan = contract(
        "execution-plan",
        VERSION,
        json!({
            "kind": {"const": "native-execution-plan"}, "plan_digest": digest, "native_plan": {},
            "custody": object(Value::Object(custody)),
            "inputs": array(object(json!({"path": reference("Plan_logicalPath"), "digest": digest})), 4096),
            "tools": array(object(json!({"id": token, "artifact_digest": digest, "program_digest": digest, "version": release})), 32),
        }),
    );
    plan["properties"]["native_plan"] = embed(&mut plan, read(PLAN)?, "Plan_", "Plan_Document");
    let stream = json!({"oneOf": [
        object(json!({"state": {"const": "known"}, "text": {"type": "string", "maxLength": 65536},
            "truncated": {"type": "boolean"}})),
        object(json!({"state": {"enum": ["unknown", "withheld"]}})),
    ]});
    let output = contract(
        "command-output",
        VERSION,
        json!({"stdout": stream, "stderr": stream}),
    );
    for (name, value) in [
        ("execution-policy", policy),
        ("tool-catalog", catalog),
        ("execution-plan", plan),
        ("command-output", output),
    ] {
        save(
            &format!("contracts/native-{name}.schema.v{VERSION}.json"),
            &value,
            check,
        )?;
    }
    Ok(())
}

fn tool_array(items: Value, minimum: usize, maximum: usize) -> Value {
    json!({"type": "array", "items": items, "minItems": minimum, "maxItems": maximum, "uniqueItems": true})
}

pub fn node_tools(check: bool) -> Result<()> {
    const VERSION: &str = "1.0.0";
    const RUN: &str = "contracts/native-gate-run.schema.v0.4.0.json";
    let digest = json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"});
    let release =
        json!({"type": "string", "pattern": r"^[0-9]+\.[0-9]+\.[0-9]+$", "maxLength": 32});
    let token = json!({"type": "string", "pattern": "^[a-z0-9][a-z0-9._-]{0,127}$"});
    let path = json!({"type": "string", "minLength": 1, "maxLength": 512,
        "pattern": "^[A-Za-z0-9@_.+-]+(?:/[A-Za-z0-9@_.+-]+)*$"});
    let catalog = contract(
        "tool-catalog",
        VERSION,
        json!({
            "runtime": object(json!({
                "program": {"type": "string", "minLength": 1, "maxLength": 4096},
                "program_digest": digest, "version": release,
            })),
            "assets": object(json!({
                "root": {"type": "string", "minLength": 1, "maxLength": 4096},
                "manifest_digest": digest, "files": tool_array(object(json!({
                    "path": path, "digest": digest,
                    "bytes": {"type": "integer", "minimum": 0, "maximum": 32 * 1024 * 1024},
                })), 1, 4096),
            })),
            "tools": tool_array(object(json!({
                "id": token, "entry": path, "entry_digest": digest, "artifact_digest": digest,
                "version": release,
            })), 1, 32),
        }),
    );

    let mut plan = read("contracts/native-execution-plan.schema.v0.9.1.json")?;
    plan["$id"] = json!("https://dev.lekalo/native-execution-plan.schema.v1.0.0.json");
    plan["title"] = json!("Lekalo native execution plan 1.0.0");
    plan["properties"]["schema_version"]["const"] = json!("lekalo/native-execution-plan/v1.0.0");
    plan["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("assets"));
    plan["properties"]["assets"] = object(json!({
        "manifest_digest": digest, "file_count": {"type": "integer", "minimum": 1, "maximum": 4096},
        "total_bytes": {"type": "integer", "minimum": 1, "maximum": 128 * 1024 * 1024},
        "runtime_version": release,
    }));
    let tools = &mut plan["properties"]["tools"]["items"];
    tools["properties"]["entry"] = path.clone();
    tools["properties"]["entry_digest"] = digest.clone();
    tools["required"]
        .as_array_mut()
        .unwrap()
        .extend([json!("entry"), json!("entry_digest")]);

    let run = read(RUN)?;
    let mut run_tools = run.clone();
    run_tools["$id"] = json!("https://dev.lekalo/native-gate-run.schema.v1.0.0.json");
    run_tools["title"] = json!("Lekalo native run with explicit tool output paths 1.0.0");
    for name in ["runRequest", "runResult"] {
        run_tools["$defs"][name]["properties"]["schema_version"]["const"] =
            json!("lekalo/native-gate-run/v1.0.0");
    }
    run_tools["description"] = json!("Terminal receipt for declared tools with separately bounded relative output paths; predecessor source/cwd and command semantics remain unchanged.");
    run_tools.as_object_mut().unwrap().shift_remove("oneOf");
    run_tools["$ref"] = json!("#/$defs/runResult");
    run_tools["$defs"]["toolOutputPath"] = path;
    run_tools["$defs"]["commandResult"]["properties"]["cwd"] =
        json!({"oneOf": [{"const": "."}, reference("logicalPath")]});
    let mutations = &mut run_tools["$defs"]["mutationSummary"]["properties"];
    for name in ["created", "modified"] {
        mutations[name]["items"]["properties"]["path"] = reference("toolOutputPath");
    }
    for name in ["deleted", "unexpected"] {
        mutations[name]["items"] = reference("toolOutputPath");
    }

    let mut report = contract(
        "execution-report",
        VERSION,
        json!({
            "kind": {"const": "native-execution-report"}, "run": {},
            "outputs": tool_array(object(json!({"digest": digest, "output": {}})), 0, 128),
        }),
    );
    let predecessor = embed(&mut report, run, "Run_", "Run_Document");
    let with_tools = embed(
        &mut report,
        run_tools.clone(),
        "RunTools_",
        "RunTools_Document",
    );
    report["properties"]["run"] = json!({"oneOf": [predecessor, with_tools]});
    report["properties"]["outputs"]["items"]["properties"]["output"] = embed(
        &mut report,
        read("contracts/native-command-output.schema.v0.9.1.json")?,
        "Output_",
        "Output_Document",
    );

    let mut verify = contract(
        "verify-report",
        VERSION,
        json!({
            "kind": {"const": "native-verify-report"},
            "status": {"enum": ["passed", "failed", "security", "infrastructure", "unsupported", "not-run", "denied"]},
            "verdict": {"enum": ["ready", "blocked", "degraded"]},
            "semantic": {"type": "object"},
            "semantic_after": {"oneOf": [
                object(json!({"state": {"const": "not-run"}})),
                object(json!({"state": {"const": "checked"}, "report": {"type": "object"}})),
            ]},
            "native": {}, "exit_code": {"type": "integer", "enum": [0, 1, 3, 4, 5]},
            "reason_codes": tool_array(json!({"enum": ["semantic-after-refused", "semantic-custody-changed"]}), 0, 2),
        }),
    );
    let execution = embed(
        &mut verify,
        report.clone(),
        "Execution_",
        "Execution_Document",
    );
    verify["properties"]["native"] = json!({"oneOf": [
        execution,
        object(json!({"state": {"const": "not-run"}, "reason": {"type": "string", "maxLength": 128}})),
        object(json!({"state": {"const": "error"}, "execution": {"const": "unverified"},
            "diagnostic": {"type": "object"}})),
    ]});
    for (name, value) in [
        ("tool-catalog", catalog),
        ("execution-plan", plan),
        ("gate-run", run_tools),
        ("execution-report", report),
        ("verify-report", verify),
    ] {
        save(
            &format!("contracts/native-{name}.schema.v{VERSION}.json"),
            &value,
            check,
        )?;
    }
    Ok(())
}
