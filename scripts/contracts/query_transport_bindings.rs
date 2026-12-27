use crate::{
    harness::{load_digests, repository, Project, Result},
    DECLARATIONS,
};
use serde_json::{json, Value};
use std::{env, fs, path::PathBuf};

const SCHEMA: &str = "transport-http";
const QUERIES: &str = "lekalo/modules/tasks/queries.yaml";
const ENDPOINTS: &str = "lekalo/modules/tasks/bindings.yaml";
const TRANSPORT: &str = "transport.json";
const QUERY_MODEL: &str = "queries.json";

fn run_with_diagnostic(project: &mut Project, args: &[&str], diagnostic: &str) -> Result<Value> {
    let (wire, response) = project.run_wire("", args, 1)?;
    assert!(wire.contains(diagnostic), "{wire}");
    Ok(response)
}

fn watch(project: &mut Project, expected: &Value) -> Result<()> {
    let output = project.invoke(
        "",
        &[
            "watch",
            "--backend",
            "poll",
            "--json-lines",
            "--stop-after-runs",
            "1",
            "--validate",
            "--project",
            ".",
            "--no-cache",
        ],
    )?;
    let stdout = std::str::from_utf8(&output.stdout)?;
    let events = stdout
        .trim()
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let event = events
        .iter()
        .find(|event| event["event"] == "run-completed")
        .ok_or_else(|| {
            format!(
                "No watch completion event\n{stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            )
        })?;
    assert_eq!(event["result"]["status"], expected["status"]);
    let empty = json!([]);
    assert_eq!(
        &event["result"]["diagnostics"],
        expected
            .get("diagnostics")
            .filter(|value| !value.is_null())
            .unwrap_or(&empty)
    );
    Ok(())
}

fn orchestration() -> Result<PathBuf> {
    let path = match env::var_os("LEKALO_ORCHESTRATION_FIXTURE") {
        Some(path) => std::path::absolute(path)?,
        None => repository()
            .join("target/test-fixtures/debug")
            .join(format!("orchestration-adapter{}", env::consts::EXE_SUFFIX)),
    };
    if !path.is_file() {
        return Err(format!(
            "Build the orchestration-adapter fixture first: {}",
            path.display()
        )
        .into());
    }
    Ok(path)
}

pub fn run() -> Result<Value> {
    let adapter = orchestration()?;
    let mut project = Project::field_vertical(&[SCHEMA], true)?;
    project.promote(DECLARATIONS, false)?;
    project.write(QUERIES, "schema_version: '0.8.0'\ndefinitions:\n  - id: tasks.find\n    kind: query\n    version: 1\n    input:\n      - name: title\n        type: tasks.text\n        required: true\n        default: sample\n      - name: tags\n        type: 'list<tasks.text>?'\n        default: null\n    reads:\n      - tasks.task\n    returns: tasks.task\n")?;
    project.write(ENDPOINTS, "schema_version: '0.8.0'\ndefinitions:\n  - id: tasks.find_http\n    kind: endpoint\n    version: 1\n    method: GET\n    path: /tasks\n    invokes: tasks.find\n")?;
    let authored: Vec<_> = DECLARATIONS
        .iter()
        .copied()
        .chain([QUERIES, ENDPOINTS])
        .map(|file| fs::read(project.path(file)).map(|bytes| (file, bytes)))
        .collect::<std::io::Result<_>>()?;
    let (_, model_digest, ir_digest) = load_digests(&mut project)?;
    let model_ref = json!({"modelVersion": "0.8.0", "digest": model_digest});
    let ir_ref = json!({"identity": "dev.lekalo.ir@0.8.0", "digest": ir_digest});
    let query = json!({
        "schemaVersion": "lekalo/query-model/v0.8.0",
        "identity": "dev.lekalo.query-model@0.8.0",
        "attachmentRevision": "1.0.0",
        "projectId": "tasks",
        "modelRef": model_ref,
        "irRef": ir_ref,
        "tenancy": [],
        "queries": [{
            "query": "tasks.find", "source": "tasks.task", "cardinality": "one",
            "consistency": "strong",
            "parameters": [
                {"name": "title", "type": "tasks.text", "required": true, "default": "sample"},
                {"name": "tags", "type": "list<tasks.text>?", "required": false, "default": null},
            ],
        }],
    });
    let transport = json!({
        "schemaVersion": "lekalo/transport-http/v0.8.0",
        "identity": "dev.lekalo.transport-http@0.8.0",
        "attachmentRevision": "1.0.0",
        "projectId": "tasks",
        "modelRef": model_ref,
        "irRef": ir_ref,
        "wire": {"dialect": "lekalo-http-wire/v1", "contentType": "application/json"},
        "defaults": {
            "errorEnvelope": "canonical-v1", "idempotencyHeader": "Idempotency-Key",
            "correlationHeaders": ["X-Request-Id"]
        },
        "securitySchemes": [],
        "endpoints": [{
            "endpoint": "tasks.find_http",
            "params": [
                {"name": "title", "in": "query", "field": "title", "required": true},
                {"name": "tags", "in": "query", "field": "tags", "required": false, "style": "form", "explode": true},
            ],
            "success": {"status": 200, "body": {"mode": "whole-output"}},
            "errorDefaults": {"validation": 400, "auth": 403, "conflict": 409, "not-found": 404, "domain": 422, "infrastructure": 500},
        }],
    });
    project.contracts.validate(SCHEMA, &transport)?;
    project.write_json(TRANSPORT, &transport)?;
    project.write_json(QUERY_MODEL, &query)?;
    let args = [
        "transport",
        "validate",
        TRANSPORT,
        "--query-model",
        QUERY_MODEL,
    ];
    project.run(&[args.as_slice(), &["--strict"]].concat(), 0)?;
    for namespace in ["node", "laravel", "go", "rust"] {
        let projected = project.run(
            &[
                "transport",
                "project",
                TRANSPORT,
                "--namespace",
                namespace,
                "--query-model",
                QUERY_MODEL,
            ],
            0,
        )?;
        assert_eq!(projected["surface"]["routes"].as_array().unwrap().len(), 1);
    }
    for version in ["3.1", "3.0"] {
        let rendered = project.run(
            &[
                "openapi",
                "render",
                TRANSPORT,
                "--query-model",
                QUERY_MODEL,
                "--version",
                version,
            ],
            0,
        )?;
        let document = &rendered["openapi"]["document"];
        let parameters = document["paths"]["/tasks"]["get"]["parameters"]
            .as_array()
            .unwrap_or_else(|| panic!("Missing OpenAPI parameters: {rendered}"));
        let find = |name| {
            parameters
                .iter()
                .find(|parameter| parameter["name"] == name)
                .unwrap()
        };
        let title = find("title");
        let tags = find("tags");
        assert_eq!(title["required"], true);
        assert_eq!(title["schema"]["default"], "sample");
        assert_eq!(tags["required"], false);
        assert!(tags["schema"].get("default").is_some_and(Value::is_null));
        if version == "3.0" {
            assert_eq!(tags["schema"]["nullable"], true);
            assert!(title["schema"]["allOf"].is_array());
        } else {
            assert!(tags["schema"]["type"]
                .as_array()
                .unwrap()
                .contains(&json!("null")));
        }
        let provenance = &document["x-lekalo-provenance"];
        assert_eq!(provenance["irRef"], ir_ref);
        assert_eq!(
            provenance["transportRef"]["schemaVersion"],
            transport["schemaVersion"]
        );
    }
    run_with_diagnostic(
        &mut project,
        &["transport", "validate", TRANSPORT],
        "query-model-required",
    )?;
    for (field, value, diagnostic) in [
        ("type", json!("tasks.bool"), "query-input-type"),
        ("required", json!(false), "query-input-required"),
        ("default", json!("other"), "query-input-default"),
    ] {
        let mut invalid = query.clone();
        invalid["queries"][0]["parameters"][0][field] = value;
        project.write_json(QUERY_MODEL, &invalid)?;
        run_with_diagnostic(&mut project, &args, diagnostic)?;
    }
    project.write_json(QUERY_MODEL, &query)?;
    let stale = json!(format!("sha256:{}", "0".repeat(64)));
    for (pointer, value, diagnostic) in [
        (
            "/endpoints/0/params/0/required",
            json!(false),
            "query-input-required",
        ),
        (
            "/endpoints/0/params/0/field",
            json!("input.title"),
            "field-unresolved",
        ),
        ("/irRef/digest", stale.clone(), "ir-digest"),
        ("/modelRef/digest", stale, "model-digest"),
        (
            "/irRef/identity",
            json!("dev.lekalo.ir@0.2.16"),
            "ir-identity",
        ),
        ("/modelRef/modelVersion", json!("0.2.16"), "model-version"),
        (
            "/identity",
            json!("dev.lekalo.transport-http@0.4.0"),
            "contract-identity",
        ),
    ] {
        let mut invalid = transport.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        project.write_json(TRANSPORT, &invalid)?;
        run_with_diagnostic(&mut project, &args, diagnostic)?;
    }
    project.write_json(TRANSPORT, &transport)?;
    project.write_json("lekalo/transport.yaml", &transport)?;
    project.write_json("lekalo/query-model.yaml", &query)?;
    let valid = project.run(&["validate"], 0)?;
    watch(&mut project, &valid)?;
    let mut contradiction = query.clone();
    contradiction["queries"][0]["parameters"][0]["default"] = json!("contradiction");
    project.write_json("lekalo/query-model.yaml", &contradiction)?;
    let invalid = run_with_diagnostic(&mut project, &["validate"], "query-input-default")?;
    watch(&mut project, &invalid)?;
    project.write_json("lekalo/query-model.yaml", &query)?;
    for (path, before) in authored {
        assert_eq!(fs::read(project.path(path))?, before, "{path}");
    }
    assert!(
        !project.path(".lekalo").exists(),
        "read-only signature joins cannot create runtime state"
    );

    // The predecessor adapter must refuse successor generation.
    fs::create_dir_all(project.path("adapters/node-typescript"))?;
    let descriptor = "adapters/node-typescript/node-adapter.json";
    fs::copy(
        repository()
            .join("tests/fixtures/orchestration/project")
            .join(descriptor),
        project.path(descriptor),
    )?;
    let adapter = adapter.to_str().ok_or("adapter path must be UTF-8")?;
    let (wire, _) = project.run_wire("", &["lock", "--", adapter, descriptor], 5)?;
    assert!(wire.contains("versioning.adapter-incompatible"), "{wire}");
    assert!(
        !project.path(".lekalo/cache/client-sdk").exists(),
        "an incompatible adapter cannot derive SDK evidence"
    );
    assert!(
        !project.path("src/generated").exists(),
        "an incompatible adapter cannot write source"
    );
    Ok(json!({
        "ok": true, "gate": "query-transport-bindings", "calls": project.calls, "schemas": 1,
        "readOnlySourcePreserved": true, "generation": "unsupported-adapter-version"
    }))
}
