//! Issue #70 CLI tests for the `lekalo transport` handoff: the
//! validate envelope over the hermetic planner fixture with the
//! embedded error registry and the bound query model, the strict
//! gates, the invalid-matrix refusals, the joined inspect surface,
//! and the read-only failure classes.
//!
//! Every child chdir runs through the alias-free temp spelling (see
//! the query-model suite for the Windows 8.3 rationale).

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn copy_fixture(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name() == ".lekalo" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_fixture(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn scratch() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    copy_fixture(&fixture_path(), temp.path());
    temp
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", lekalo_core::digest::sha256_hex(bytes))
}

/// Rebind the attachment to the exact canonical load envelope of the
/// copied fixture project.
fn repin_model(dir: &Path, value: &mut Value) {
    let load = lekalo_in(dir, &["--json", "load", "--project", "."]);
    assert_eq!(exit_code(&load), 0, "{}", stderr_text(&load));
    value["modelRef"]["digest"] = digest(load.stdout.strip_suffix(b"\n").unwrap()).into();
}

fn lekalo_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .args(args)
        .current_dir(alias_free_path(dir))
        .env_remove("LEKALO_PROJECT")
        .output()
        .expect("run the real lekalo binary")
}

fn alias_free_path(path: &Path) -> PathBuf {
    let canonical = path.canonicalize().expect("fixture path must exist");
    #[cfg(windows)]
    match canonical.to_string_lossy().strip_prefix(r"\\?\") {
        Some(stripped) => PathBuf::from(stripped),
        None => canonical,
    }
    #[cfg(not(windows))]
    canonical
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout utf8")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr utf8")
}

fn exit_code(output: &Output) -> u8 {
    output.status.code().expect("exit code") as u8
}

fn fixture_path() -> PathBuf {
    alias_free_path(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../")
            .join("tests/fixtures/transport-http/project"),
    )
}

fn fixture(relative: &str) -> PathBuf {
    alias_free_path(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../")
            .join("tests/fixtures/transport-http")
            .join(relative),
    )
}

/// Copy the fixture project plus the valid attachment (digest-repinned
/// to the copied project) plus the query model into a scratch dir.
fn scratch_with_attachment() -> tempfile::TempDir {
    let temp = scratch();
    let mut value: Value =
        serde_json::from_slice(&fs::read(fixture("valid/planner.transport.json")).unwrap())
            .unwrap();
    repin_model(temp.path(), &mut value);
    fs::write(
        temp.path().join("transport.attachment.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    fs::copy(
        fixture("query-model.json"),
        temp.path().join("query-model.json"),
    )
    .unwrap();
    temp
}

fn validate_args(strict: bool) -> Vec<&'static str> {
    let mut args = vec![
        "--json",
        "transport",
        "validate",
        "transport.attachment.json",
        "--project",
        ".",
        "--query-model",
        "query-model.json",
    ];
    if strict {
        args.push("--strict");
    }
    args
}

fn validate(dir: &Path, strict: bool) -> Value {
    let output = lekalo_in(dir, &validate_args(strict));
    assert_eq!(exit_code(&output), 0, "{}", stderr_text(&output));
    assert!(stderr_text(&output).is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn validate_err(dir: &Path, strict: bool) -> String {
    let output = lekalo_in(dir, &validate_args(strict));
    assert_eq!(
        exit_code(&output),
        1,
        "expected refusal: {}",
        stderr_text(&output)
    );
    assert!(output.stdout.is_empty(), "no partial success on stdout");
    stderr_text(&output)
}

#[test]
fn the_local_error_owner_is_consumed_and_an_explicit_override_still_wins() {
    use std::collections::BTreeSet;
    let temp = scratch_with_attachment();
    let dir = temp.path();
    let model = lekalo_core::loader::normalize_captured_root(&alias_free_path(dir)).unwrap();
    let compiled = lekalo_core::ir::compile(&model).unwrap();
    let ids: BTreeSet<_> = compiled
        .project
        .definitions
        .iter()
        .map(|definition| definition.id().as_str())
        .collect();
    let mut registry: Value =
        serde_json::from_slice(lekalo_core::error_contract::REGISTRY_BYTES).unwrap();
    registry["bindings"]
        .as_array_mut()
        .unwrap()
        .retain(|binding| ids.contains(binding["operation"].as_str().unwrap()));
    let members: BTreeSet<String> = registry["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|binding| {
            binding["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap().to_owned())
        })
        .collect();
    registry["errors"]
        .as_array_mut()
        .unwrap()
        .retain(|error| members.contains(error["id"].as_str().unwrap()));
    let bytes = serde_json::to_vec(&registry).unwrap();
    let owner = lekalo_core::error_contract::ErrorRegistry::from_bytes(&bytes).unwrap();
    lekalo_core::error_contract::source::validate(&owner, &compiled.project).unwrap();
    let source = dir.join(lekalo_core::error_contract::source::PROJECT_PATH);
    fs::write(&source, &bytes).unwrap();
    fs::write(dir.join("errors.override.json"), &bytes).unwrap();
    validate(dir, false);
    registry["bindings"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|binding| binding["operation"] == "planner.focus_task")
        .unwrap()["errors"]
        .as_array_mut()
        .unwrap()
        .retain(|id| id != "planner.focus_conflict");
    fs::write(&source, serde_json::to_vec(&registry).unwrap()).unwrap();
    assert!(validate_err(dir, false).contains("transport."));
    let mut args = validate_args(false);
    args.extend(["--errors", "errors.override.json"]);
    let explicit = lekalo_in(dir, &args);
    assert_eq!(exit_code(&explicit), 0, "{}", stderr_text(&explicit));
}

#[test]
fn validate_emits_the_transport_envelope_and_is_deterministic() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    let first = validate(dir, false);
    assert_eq!(first["status"], "valid");
    assert_eq!(first["transport"]["projectId"], "planner");
    assert_eq!(first["transport"]["endpoints"], 6);
    assert_eq!(first["transport"]["schemes"], 2);
    assert!(first["transport"]["canonicalDigest"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    let second = validate(dir, false);
    assert_eq!(first, second, "the envelope is deterministic");

    // The strict profile holds the same fixture: complete mappings
    // and the capability map are all satisfied.
    let strict = validate(dir, true);
    assert_eq!(strict["status"], "valid");
}

#[test]
fn an_unpinned_model_digest_refuses_custody() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    let mut value: Value =
        serde_json::from_slice(&fs::read(dir.join("transport.attachment.json")).unwrap()).unwrap();
    value["modelRef"]["digest"] =
        json!("sha256:0000000000000000000000000000000000000000000000000000000000000000");
    fs::write(
        dir.join("transport.attachment.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    let stderr = validate_err(dir, false);
    assert!(stderr.contains("transport.contract-invalid"), "{stderr}");
    assert!(stderr.contains("model-digest"), "{stderr}");
}

#[test]
fn invalid_vectors_refuse_with_the_registered_rule() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    for name in [
        "path-param-unbound",
        "field-unresolved",
        "entry-outside-union",
        "scheme-unresolved",
        "public-with-scheme",
        "capability-unsatisfied",
        "endpoint-kind",
        "cursor-param-mismatch",
    ] {
        let mut value: Value =
            serde_json::from_slice(&fs::read(fixture(&format!("invalid/{name}.json"))).unwrap())
                .unwrap();
        repin_model(dir, &mut value);
        fs::write(
            dir.join("transport.attachment.json"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        let stderr = validate_err(dir, false);
        let expectation: Value = serde_json::from_slice(
            &fs::read(fixture(&format!("invalid/{name}.expect.json"))).unwrap(),
        )
        .unwrap();
        assert!(
            stderr.contains(expectation["rule"].as_str().unwrap()),
            "{name}: {stderr}"
        );
    }
}

#[test]
fn strict_flags_the_unmapped_union_member() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    let mut value: Value =
        serde_json::from_slice(&fs::read(fixture("invalid/union-member-unmapped.json")).unwrap())
            .unwrap();
    repin_model(dir, &mut value);
    fs::write(
        dir.join("transport.attachment.json"),
        serde_json::to_vec(&value).unwrap(),
    )
    .unwrap();
    let stderr = validate_err(dir, true);
    assert!(stderr.contains("transport.mapping-missing"), "{stderr}");
}

#[test]
fn inspect_joins_the_model_surface_and_params() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    let output = lekalo_in(
        dir,
        &[
            "--json",
            "transport",
            "inspect",
            "transport.attachment.json",
            "--endpoint",
            "planner.endpoint_focus_task_by_id",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&output), 0, "{}", stderr_text(&output));
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(envelope["status"], "valid");
    assert_eq!(envelope["endpoint"]["method"], "POST");
    assert_eq!(envelope["endpoint"]["path"], "/tasks/{task_id}/focus");
    assert_eq!(envelope["endpoint"]["invokes"], "planner.focus_task");
    assert_eq!(
        envelope["endpoint"]["operationId"],
        "plannerEndpointFocusTaskById"
    );
    // Parameters render as an array keyed by the (name, location)
    // wire identity — never a name-keyed object that could collapse
    // two declared params.
    let params = envelope["endpoint"]["params"].as_array().unwrap();
    let task_id = params
        .iter()
        .find(|param| param["name"] == "task_id")
        .expect("the path param is declared");
    assert_eq!(task_id["in"], "path");
    assert_eq!(task_id["field"], "input.task_id");
    assert_eq!(task_id["required"], true);
    assert_eq!(task_id["style"], "simple");
    // Every declared transport member is present, not a subset.
    for member in [
        "endpoint",
        "operationId",
        "method",
        "path",
        "invokes",
        "params",
        "body",
        "success",
        "errors",
        "errorDefaults",
        "auth",
        "idempotency",
    ] {
        assert!(
            envelope["endpoint"].get(member).is_some(),
            "member {member} is rendered",
        );
    }
    assert_eq!(envelope["endpoint"]["idempotency"]["required"], true);
    assert_eq!(envelope["endpoint"]["success"]["status"], 202);
    // An undeclared member stays absent: the rendering is driven by
    // the declaration, never padded with defaults.
    assert!(envelope["endpoint"].get("correlation").is_none());
    assert!(envelope["endpoint"].get("pagination").is_none());

    // An unknown endpoint symbol refuses with the family rule.
    let missing = lekalo_in(
        dir,
        &[
            "--json",
            "transport",
            "inspect",
            "transport.attachment.json",
            "--endpoint",
            "planner.not_an_endpoint",
        ],
    );
    assert_eq!(exit_code(&missing), 1);
    let stderr = stderr_text(&missing);
    assert!(stderr.contains("transport.endpoint-unresolved"), "{stderr}");
}

#[test]
fn project_emits_the_byte_pinned_route_surface() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    for namespace in ["go", "laravel", "node", "rust"] {
        let output = lekalo_in(
            dir,
            &[
                "--json",
                "transport",
                "project",
                "transport.attachment.json",
                "--namespace",
                namespace,
                "--project",
                ".",
                "--query-model",
                "query-model.json",
            ],
        );
        assert_eq!(exit_code(&output), 0, "{}", stderr_text(&output));
        let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(envelope["status"], "valid");
        let golden_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../")
            .join(format!(
                "tests/fixtures/transport-http/projected/{namespace}/{namespace}.expect.json",
            ));
        let golden: Value =
            serde_json::from_slice(&fs::read(alias_free_path(&golden_path)).unwrap()).unwrap();
        assert_eq!(
            serde_json::to_string(&envelope["surface"]).unwrap(),
            serde_json::to_string(&golden).unwrap(),
            "{namespace}: the CLI surface is the committed golden",
        );
    }
}

#[test]
fn the_canonical_home_joins_lekalo_validate() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    // The canonical home is the digest-repinned attachment at
    // lekalo/transport.yaml; lekalo validate includes its semantic
    // pass (family-internal plus Model-bound checks).
    let mut value: Value =
        serde_json::from_slice(&fs::read(dir.join("transport.attachment.json")).unwrap()).unwrap();
    repin_model(dir, &mut value);
    fs::write(
        dir.join("lekalo").join("transport.yaml"),
        serde_json::to_vec_pretty(&value).unwrap(),
    )
    .unwrap();
    let output = lekalo_in(dir, &["--json", "validate", "--project", "."]);
    assert_eq!(exit_code(&output), 0, "{}", stderr_text(&output));

    // An invalid home refuses the whole validate run.
    value["endpoints"][0]["endpoint"] = json!("planner.not_an_endpoint");
    fs::write(
        dir.join("lekalo").join("transport.yaml"),
        serde_json::to_vec_pretty(&value).unwrap(),
    )
    .unwrap();
    let refused = lekalo_in(dir, &["--json", "validate", "--project", "."]);
    assert_eq!(exit_code(&refused), 1);
    assert!(
        stderr_text(&refused).contains("transport.endpoint-unresolved"),
        "{}",
        stderr_text(&refused)
    );
}

#[test]
fn generate_writes_the_transport_evidence() {
    // The orchestration fixture project carries the lock and the
    // endpoint symbol planner.api_focus; its transport home joins the
    // generate pipeline exactly like an operator project.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../")
        .join("tests/fixtures/orchestration/project");
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    copy_fixture(&root, &project);
    let load = lekalo_in(&project, &["--json", "load", "--project", "."]);
    assert_eq!(exit_code(&load), 0);
    let model_digest = digest(
        load.stdout
            .strip_suffix(
                b"
",
            )
            .unwrap(),
    );
    let home = json!({
        "schemaVersion": "lekalo/transport-http/v0.4.0",
        "identity": "dev.lekalo.transport-http@0.4.0",
        "attachmentRevision": "0.4.0",
        "projectId": "planner",
        "modelRef": {
            "modelVersion": "0.2.16",
            "digest": model_digest,
        },
        "irRef": {
            "identity": "dev.lekalo.ir@0.2.16",
            "digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
        },
        "wire": {"dialect": "lekalo-http-wire/v1", "contentType": "application/json"},
        "defaults": {
            "errorEnvelope": "canonical-v1",
            "idempotencyHeader": "Idempotency-Key",
            "correlationHeaders": ["X-Request-Id"],
        },
        "securitySchemes": [],
        "endpoints": [
            {
                "endpoint": "planner.api_focus",
                "params": [
                    {"name": "task_id", "in": "path", "field": "input.task_id", "required": true, "style": "simple"},
                ],
                "success": {"status": 202},
                "errorDefaults": {
                    "validation": 400, "auth": 403, "conflict": 409,
                    "not-found": 404, "domain": 422, "infrastructure": 500,
                },
                "auth": {"actor": "identity.user", "schemes": ["user_bearer"]},
            },
        ],
    });
    let schemes = json!([{"id": "user_bearer", "kind": "bearer", "format": "jwt"}]);
    let mut home = home;
    home["securitySchemes"] = schemes;
    fs::write(
        project.join("lekalo").join("transport.yaml"),
        serde_json::to_vec_pretty(&home).unwrap(),
    )
    .unwrap();
    // The pipeline requires the lock; bind the reference adapter.
    let lock = Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .args([
            "--json",
            "lock",
            "--",
            "node",
            "adapters/node-typescript/node-adapter.mjs",
        ])
        .current_dir(alias_free_path(&project))
        .env_remove("LEKALO_PROJECT")
        .output()
        .expect("run the lock");
    assert_eq!(
        exit_code(&lock),
        0,
        "{}",
        String::from_utf8_lossy(&lock.stderr)
    );
    // A dry-run generate through the reference adapter reaches the
    // preflight stage; the evidence file must exist afterwards.
    let output = Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .args([
            "--json",
            "generate",
            "--target",
            "node-typescript",
            "--dry-run",
            "--",
            "node",
            "adapters/node-typescript/node-adapter.mjs",
        ])
        .current_dir(alias_free_path(&project))
        .env_remove("LEKALO_PROJECT")
        .output()
        .expect("run the real lekalo binary");
    assert_eq!(
        exit_code(&output),
        0,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let evidence = project
        .join(".lekalo")
        .join("cache")
        .join("transport")
        .join("planner.json");
    let bytes = fs::read(&evidence).unwrap_or_else(|_| {
        panic!(
            "the transport evidence is written: {}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    let evidence: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(evidence["schemaVersion"], "lekalo/transport-http/v0.4.0",);
    assert_eq!(evidence["endpoints"][0]["endpoint"], "planner.api_focus");
}

#[test]
fn missing_documents_refuse_read_only() {
    let temp = scratch_with_attachment();
    let dir = temp.path();
    let output = lekalo_in(dir, &["--json", "transport", "validate", "missing.json"]);
    assert_eq!(exit_code(&output), 1);
    assert!(output.stdout.is_empty());
    assert!(stderr_text(&output).contains("transport.input-invalid"));
}

/// Build a synthetic Model 1.3.6 project whose command `demo.focus_task` is
/// exposed simultaneously as an HTTP `endpoint` (`POST /tasks/{id}/focus`)
/// and as an MCP tool in `lekalo/transport-mcp.yaml` (issue #187).
fn synthetic_mcp_project() -> (tempfile::TempDir, Value) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::create_dir_all(dir.join("lekalo/modules/demo")).unwrap();
    fs::write(
        dir.join("lekalo/project.yaml"),
        concat!(
            "schema_version: \"1.3.6\"\n",
            "definitions:\n",
            "  - id: demo\n",
            "    kind: project\n",
            "    version: 1\n",
            "    description: Synthetic HTTP+MCP project\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("lekalo/modules/demo/module.yaml"),
        concat!(
            "schema_version: \"1.3.6\"\n",
            "definitions:\n",
            "  - id: demo\n",
            "    kind: module\n",
            "    version: 1\n",
            "    description: Demo module\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("lekalo/modules/demo/entities.yaml"),
        concat!(
            "schema_version: \"1.3.6\"\n",
            "definitions:\n",
            "  - kind: scalar\n",
            "    id: demo.task_id\n",
            "    version: 1\n",
            "    base: string\n",
            "    description: Task identifier\n",
            "  - kind: scalar\n",
            "    id: demo.rank\n",
            "    version: 1\n",
            "    base: integer\n",
            "    description: Priority rank\n",
            "  - kind: value-object\n",
            "    id: demo.focus_result\n",
            "    version: 1\n",
            "    description: Focused task output\n",
            "    fields:\n",
            "      - name: task_id\n",
            "        type:\n",
            "          ref: demo.task_id\n",
            "        required: true\n",
            "      - name: rank\n",
            "        type:\n",
            "          ref: demo.rank\n",
            "        required: true\n",
            "  - kind: entity\n",
            "    id: demo.task\n",
            "    version: 1\n",
            "    description: Task entity\n",
            "    identity:\n",
            "      - id\n",
            "    fields:\n",
            "      - name: id\n",
            "        type:\n",
            "          ref: demo.task_id\n",
            "        required: true\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("lekalo/modules/demo/commands.yaml"),
        concat!(
            "schema_version: \"1.3.6\"\n",
            "definitions:\n",
            "  - kind: effect\n",
            "    id: demo.update_task\n",
            "    version: 1\n",
            "    operation: update\n",
            "    entity: demo.task\n",
            "    description: Update task focus\n",
            "  - kind: command\n",
            "    id: demo.focus_task\n",
            "    version: 1\n",
            "    description: Focus one task\n",
            "    input:\n",
            "      - name: task_id\n",
            "        type:\n",
            "          ref: demo.task_id\n",
            "        required: true\n",
            "      - name: rank\n",
            "        type:\n",
            "          ref: demo.rank\n",
            "    effects:\n",
            "      - demo.update_task\n",
            "    returns:\n",
            "      ref: demo.focus_result\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("lekalo/modules/demo/bindings.yaml"),
        concat!(
            "schema_version: \"1.3.6\"\n",
            "definitions:\n",
            "  - kind: endpoint\n",
            "    id: demo.http_focus_task\n",
            "    version: 1\n",
            "    method: POST\n",
            "    path: /tasks/{id}/focus\n",
            "    invokes: demo.focus_task\n",
            "    description: HTTP focus endpoint\n",
        ),
    )
    .unwrap();
    fs::write(
        dir.join("lekalo/modules/demo/policies.yaml"),
        concat!(
            "schema_version: \"1.3.6\"\n",
            "definitions:\n",
            "  - kind: policy\n",
            "    id: demo.focus_policy\n",
            "    version: 1\n",
            "    decision: allow\n",
            "    applies_to:\n",
            "      - demo.focus_task\n",
            "    description: Allow focusing own task\n",
        ),
    )
    .unwrap();

    // Compute exact Model and IR digests for this synthetic project.
    let load = lekalo_in(dir, &["--json", "load", "--project", "."]);
    assert_eq!(exit_code(&load), 0, "load failed: {}", stderr_text(&load));
    let model_digest = digest(load.stdout.strip_suffix(b"\n").unwrap());

    let ctx_probe = lekalo_in(
        dir,
        &[
            "--json",
            "context",
            "demo.focus_task",
            "--budget",
            "4096",
            "--project",
            ".",
        ],
    );
    assert_eq!(
        exit_code(&ctx_probe),
        0,
        "context probe failed: {}",
        stderr_text(&ctx_probe)
    );
    let ctx_json: Value = serde_json::from_str(&stdout_text(&ctx_probe)).unwrap();
    let ir_digest = ctx_json["context"]["irDigest"]
        .as_str()
        .expect("context irDigest")
        .to_owned();

    let mcp_doc = json!({
        "schemaVersion": "lekalo/transport-mcp/v1.3.7",
        "identity": "dev.lekalo.transport-mcp@1.3.7",
        "attachmentRevision": "1.3.7",
        "projectId": "demo",
        "modelRef": { "modelVersion": "1.3.6", "digest": model_digest },
        "irRef": { "identity": "dev.lekalo.ir@1.3.6", "digest": ir_digest },
        "servers": [
            { "id": "demo_mcp", "surface": "mcp/tools/v1", "title": "Demo MCP Server" }
        ],
        "tools": [
            {
                "server": "demo_mcp",
                "name": "focus_task_tool",
                "title": "Focus a task",
                "description": "Focus a task by wire id",
                "invokes": "demo.focus_task",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "wire_task_id": { "type": "string", "minLength": 1 },
                        "priority_rank": { "type": "integer", "minimum": 1, "maximum": 10 }
                    },
                    "required": ["wire_task_id"],
                    "additionalProperties": false
                },
                "inputBindings": [
                    { "wire": "wire_task_id", "field": "input.task_id", "required": true },
                    { "wire": "priority_rank", "field": "input.rank", "required": false }
                ],
                "result": {
                    "structured": {
                        "schema": {
                            "type": "object",
                            "properties": {
                                "focused_id": { "type": "string" },
                                "effective_rank": { "type": "integer" }
                            },
                            "required": ["focused_id", "effective_rank"],
                            "additionalProperties": false
                        },
                        "bindings": [
                            { "wire": "focused_id", "field": "output.task_id" },
                            { "wire": "effective_rank", "field": "output.rank" }
                        ]
                    },
                    "content": [
                        { "kind": "text", "mimeType": "text/plain", "field": "output.task_id" },
                        { "kind": "image", "mimeType": "image/png" }
                    ],
                    "errors": [
                        {
                            "error": "demo.task_not_found",
                            "isError": true,
                            "code": "TASK_NOT_FOUND",
                            "message": "Task was not found"
                        }
                    ]
                },
                "auth": {
                    "actor": "identity.user",
                    "roles": ["member"],
                    "policyRef": "demo.focus_policy"
                }
            }
        ]
    });
    (temp, mcp_doc)
}

#[test]
fn mcp_transport_shares_semantic_operation_with_http_and_links_native_freshness() {
    let (temp, mcp_doc) = synthetic_mcp_project();
    let dir = temp.path();

    // 1. HTTP-only baseline stays free of `mcpTransport` keys in context & impact.
    let base_val = lekalo_in(dir, &["--json", "validate", "--project", "."]);
    assert_eq!(exit_code(&base_val), 0, "{}", stderr_text(&base_val));
    let base_ctx = lekalo_in(
        dir,
        &[
            "--json",
            "context",
            "demo.focus_task",
            "--budget",
            "4096",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&base_ctx), 0, "{}", stderr_text(&base_ctx));
    let base_ctx_json: Value = serde_json::from_str(&stdout_text(&base_ctx)).unwrap();
    assert!(base_ctx_json.get("mcpTransport").is_none());
    let base_imp = lekalo_in(
        dir,
        &["--json", "impact", "demo.focus_task", "--project", "."],
    );
    assert_eq!(exit_code(&base_imp), 0, "{}", stderr_text(&base_imp));
    let base_imp_json: Value = serde_json::from_str(&stdout_text(&base_imp)).unwrap();
    assert!(base_imp_json.get("mcpTransport").is_none());

    // 2. Write `lekalo/transport-mcp.yaml`: validates via both `lekalo validate` and
    // `lekalo transport mcp validate`, while keeping separate HTTP & MCP projections.
    let mcp_path = dir.join("lekalo/transport-mcp.yaml");
    fs::write(&mcp_path, serde_json::to_vec_pretty(&mcp_doc).unwrap()).unwrap();

    let val_out = lekalo_in(dir, &["--json", "validate", "--project", "."]);
    assert_eq!(exit_code(&val_out), 0, "{}", stderr_text(&val_out));
    let mcp_val = lekalo_in(
        dir,
        &[
            "--json",
            "transport",
            "mcp",
            "validate",
            "lekalo/transport-mcp.yaml",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&mcp_val), 0, "{}", stderr_text(&mcp_val));
    let mcp_val_json: Value = serde_json::from_str(&stdout_text(&mcp_val)).unwrap();
    assert_eq!(
        mcp_val_json["transportMcp"]["schemaVersion"],
        "lekalo/transport-mcp/v1.3.7"
    );
    assert_eq!(mcp_val_json["transportMcp"]["tools"], 1);

    // 3. Inspect shows separate HTTP sibling (`POST /tasks/{id}/focus`) and unbound freshness.
    let insp = lekalo_in(
        dir,
        &[
            "--json",
            "transport",
            "mcp",
            "inspect",
            "lekalo/transport-mcp.yaml",
            "--server",
            "demo_mcp",
            "--tool",
            "focus_task_tool",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&insp), 0, "{}", stderr_text(&insp));
    let insp_json: Value = serde_json::from_str(&stdout_text(&insp)).unwrap();
    assert_eq!(
        insp_json["transportMcpTool"]["operation"]["id"],
        "demo.focus_task"
    );
    assert_eq!(
        insp_json["transportMcpTool"]["httpSiblings"][0]["endpoint"],
        "demo.http_focus_task"
    );
    assert_eq!(
        insp_json["transportMcpTool"]["httpSiblings"][0]["method"],
        "POST"
    );
    assert_eq!(
        insp_json["transportMcpTool"]["freshness"]["freshness"],
        "unbound"
    );

    // 4. Record native binding via `observe update` + `observe confirm` and verify
    // freshness transitions current -> stale in `transport mcp inspect`, `lekalo context`,
    // and `lekalo impact`.
    fs::create_dir_all(dir.join("src")).unwrap();
    let initial_src = b"export function focusTask() { return 1; }\n";
    fs::write(dir.join("src/focus.ts"), initial_src).unwrap();
    let src_fp = digest(initial_src);
    let scan_doc = json!({
        "schemaVersion": "lekalo/observed-scan/v0.2.16",
        "adapter": {
            "id": "demo-mcp-scanner",
            "version": "1.0.0",
            "digest": null
        },
        "project": "demo",
        "revision": src_fp,
        "symbols": [
            {
                "id": "demo.focus_task",
                "kind": "command",
                "stableKey": "src/focus.ts#focusTask",
                "location": { "path": "src/focus.ts", "line": 1 },
                "fingerprint": src_fp,
                "mappingConfidence": "high",
                "evidence": {}
            }
        ]
    });
    fs::write(
        dir.join("scan.json"),
        serde_json::to_vec_pretty(&scan_doc).unwrap(),
    )
    .unwrap();
    let update = lekalo_in(
        dir,
        &[
            "--json",
            "observe",
            "update",
            "--scan",
            "scan.json",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&update), 0, "{}", stderr_text(&update));
    let confirm = lekalo_in(
        dir,
        &[
            "--json",
            "observe",
            "confirm",
            "demo.focus_task",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&confirm), 0, "{}", stderr_text(&confirm));

    let ctx_cur = lekalo_in(
        dir,
        &[
            "--json",
            "context",
            "demo.focus_task",
            "--budget",
            "4096",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&ctx_cur), 0, "{}", stderr_text(&ctx_cur));
    let ctx_cur_json: Value = serde_json::from_str(&stdout_text(&ctx_cur)).unwrap();
    assert_eq!(
        ctx_cur_json["mcpTransport"]["tools"][0]["key"],
        "demo_mcp/focus_task_tool"
    );
    assert_eq!(
        ctx_cur_json["mcpTransport"]["tools"][0]["freshness"]["freshness"],
        "current"
    );
    assert_eq!(
        ctx_cur_json["mcpTransport"]["tools"][0]["freshness"]["completeness"],
        "complete"
    );

    let imp_cur = lekalo_in(
        dir,
        &["--json", "impact", "demo.focus_task", "--project", "."],
    );
    assert_eq!(exit_code(&imp_cur), 0, "{}", stderr_text(&imp_cur));
    let imp_cur_json: Value = serde_json::from_str(&stdout_text(&imp_cur)).unwrap();
    assert_eq!(
        imp_cur_json["mcpTransport"]["affectedTools"][0]["key"],
        "demo_mcp/focus_task_tool"
    );
    assert_eq!(
        imp_cur_json["mcpTransport"]["affectedTools"][0]["freshness"]["freshness"],
        "current"
    );

    // Mutate bound native source -> `observe check` detects staleness (`observed.stale-binding`, exit 1)
    // and persists stale state -> MCP freshness in `context` and `impact` turns `stale`.
    fs::write(
        dir.join("src/focus.ts"),
        "export function focusTask() { return 2; }\n",
    )
    .unwrap();
    let check = lekalo_in(dir, &["--json", "observe", "check", "--project", "."]);
    assert_eq!(exit_code(&check), 1, "{}", stdout_text(&check));
    assert!(stderr_text(&check).contains("observed.stale-binding"));

    let ctx_stale = lekalo_in(
        dir,
        &[
            "--json",
            "context",
            "demo.focus_task",
            "--budget",
            "4096",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&ctx_stale), 0, "{}", stderr_text(&ctx_stale));
    let ctx_stale_json: Value = serde_json::from_str(&stdout_text(&ctx_stale)).unwrap();
    assert_eq!(
        ctx_stale_json["mcpTransport"]["tools"][0]["freshness"]["freshness"],
        "stale"
    );
    assert_eq!(
        ctx_stale_json["mcpTransport"]["tools"][0]["freshness"]["completeness"],
        "incomplete"
    );
}

#[test]
fn mcp_transport_rejects_duplicates_missing_ops_invalid_bindings_and_unsupported_schemas() {
    let (temp, base_doc) = synthetic_mcp_project();
    let dir = temp.path();

    let assert_refused = |label: &str, doc: &Value, expected_rule: &str, expected_detail: &str| {
        let file = dir.join(format!("case-{label}.json"));
        fs::write(&file, serde_json::to_vec_pretty(doc).unwrap()).unwrap();
        let out = lekalo_in(
            dir,
            &[
                "--json",
                "transport",
                "mcp",
                "validate",
                file.to_str().unwrap(),
                "--project",
                ".",
            ],
        );
        assert_eq!(
            exit_code(&out),
            1,
            "case {label} unexpectedly passed: {}",
            stdout_text(&out)
        );
        let parsed: Value = serde_json::from_str(&stderr_text(&out))
            .unwrap_or_else(|_| panic!("case {label} stderr not json: {}", stderr_text(&out)));
        let diag = &parsed["diagnostics"][0];
        assert_eq!(diag["id"], expected_rule, "case {label}: {parsed}");
        assert_eq!(
            diag["data"]["detail"], expected_detail,
            "case {label}: {parsed}"
        );
    };

    // Duplicate tool name on same server
    let mut dup = base_doc.clone();
    let second = dup["tools"][0].clone();
    dup["tools"].as_array_mut().unwrap().push(second);
    assert_refused(
        "duplicate-tool",
        &dup,
        "transport.contract-invalid",
        "duplicate-tool-name",
    );

    // Missing semantic operation
    let mut missing_op = base_doc.clone();
    missing_op["tools"][0]["invokes"] = json!("demo.missing_command");
    assert_refused(
        "missing-op",
        &missing_op,
        "transport.endpoint-unresolved",
        "operation-missing",
    );

    // Wrong semantic kind (invokes HTTP endpoint instead of command/query)
    let mut wrong_kind = base_doc.clone();
    wrong_kind["tools"][0]["invokes"] = json!("demo.http_focus_task");
    assert_refused(
        "wrong-kind",
        &wrong_kind,
        "transport.endpoint-unresolved",
        "operation-wrong-kind",
    );

    // Invalid input field binding
    let mut bad_input = base_doc.clone();
    bad_input["tools"][0]["inputBindings"][0]["field"] = json!("input.nonexistent");
    assert_refused(
        "bad-input-field",
        &bad_input,
        "transport.param-invalid",
        "input-field-unresolved",
    );

    // Input type mismatch (integer wire bound to string Model input)
    let mut bad_type = base_doc.clone();
    bad_type["tools"][0]["inputSchema"]["properties"]["wire_task_id"] = json!({"type": "integer"});
    assert_refused(
        "bad-input-type",
        &bad_type,
        "transport.param-invalid",
        "input-type-mismatch",
    );

    // Required semantic input unmapped
    let mut missing_req = base_doc.clone();
    missing_req["tools"][0]["inputSchema"] = json!({
        "type": "object",
        "properties": {"priority_rank": {"type": "integer"}},
        "additionalProperties": false
    });
    missing_req["tools"][0]["inputBindings"] = json!([
        {"wire": "priority_rank", "field": "input.rank", "required": false}
    ]);
    assert_refused(
        "missing-required-input",
        &missing_req,
        "transport.mapping-missing",
        "required-input-unmapped",
    );

    // Unresolved output field binding
    let mut bad_output = base_doc.clone();
    bad_output["tools"][0]["result"]["structured"]["bindings"][0]["field"] = json!("output.ghost");
    assert_refused(
        "bad-output-field",
        &bad_output,
        "transport.param-invalid",
        "output-field-unresolved",
    );

    // Invalid content MIME for image block
    let mut bad_mime = base_doc.clone();
    bad_mime["tools"][0]["result"]["content"][1]["mimeType"] = json!("text/plain");
    assert_refused(
        "bad-image-mime",
        &bad_mime,
        "transport.param-invalid",
        "content-mime-invalid",
    );

    // Tool error with isError: false
    let mut bad_err_flag = base_doc.clone();
    bad_err_flag["tools"][0]["result"]["errors"][0]["isError"] = json!(false);
    assert_refused(
        "bad-error-flag",
        &bad_err_flag,
        "transport.contract-invalid",
        "error-flag-invalid",
    );

    // Public actor with roles refused
    let mut bad_auth = base_doc.clone();
    bad_auth["tools"][0]["auth"]["actor"] = json!("public");
    assert_refused(
        "public-with-roles",
        &bad_auth,
        "transport.security-invalid",
        "public-with-roles",
    );

    // Unresolved policyRef refused
    let mut bad_policy = base_doc.clone();
    bad_policy["tools"][0]["auth"]["policyRef"] = json!("demo.missing_policy");
    assert_refused(
        "missing-policy",
        &bad_policy,
        "transport.security-invalid",
        "policy-unresolved",
    );

    // Unsupported JSON Schema constructs refuse explicitly, never unconstrained success
    let mut ref_schema = base_doc.clone();
    ref_schema["tools"][0]["inputSchema"]["properties"]["wire_task_id"] =
        json!({"$ref": "#/$defs/task_id"});
    assert_refused(
        "unsupported-ref",
        &ref_schema,
        "transport.capability-unsatisfied",
        "schema-construct-unsupported",
    );

    let mut any_of = base_doc.clone();
    any_of["tools"][0]["inputSchema"]["properties"]["wire_task_id"] =
        json!({"anyOf": [{"type": "string"}, {"type": "integer"}]});
    assert_refused(
        "unsupported-anyof",
        &any_of,
        "transport.capability-unsatisfied",
        "schema-construct-unsupported",
    );

    let mut unconstrained = base_doc.clone();
    unconstrained["tools"][0]["inputSchema"]["additionalProperties"] = json!(true);
    assert_refused(
        "unconstrained-object",
        &unconstrained,
        "transport.contract-invalid",
        "schema-unconstrained",
    );
}

#[test]
fn mcp_transport_rename_and_schema_changes_appear_in_diff_and_impact() {
    let (base_temp, base_doc) = synthetic_mcp_project();
    let workspace = tempfile::tempdir().unwrap();
    let base_dir = workspace.path().join("base");
    let cand_dir = workspace.path().join("cand");
    copy_fixture(base_temp.path(), &base_dir);
    copy_fixture(base_temp.path(), &cand_dir);

    // Candidate renames tool (`focus_task_tool` -> `focus_task_v2`) and tightens minLength.
    let mut cand_doc = base_doc.clone();
    cand_doc["tools"][0]["name"] = json!("focus_task_v2");
    cand_doc["tools"][0]["inputSchema"]["properties"]["wire_task_id"]["minLength"] = json!(4);

    let base_file = base_dir.join("lekalo/transport-mcp.yaml");
    let cand_file = cand_dir.join("lekalo/transport-mcp.yaml");
    fs::write(&base_file, serde_json::to_vec_pretty(&base_doc).unwrap()).unwrap();
    fs::write(&cand_file, serde_json::to_vec_pretty(&cand_doc).unwrap()).unwrap();

    // 1. `lekalo transport mcp diff` classifies the rename as breaking and lists both tools + operation.
    let mcp_diff = lekalo_in(
        workspace.path(),
        &[
            "--json",
            "transport",
            "mcp",
            "diff",
            "base/lekalo/transport-mcp.yaml",
            "cand/lekalo/transport-mcp.yaml",
        ],
    );
    assert_eq!(exit_code(&mcp_diff), 0, "{}", stderr_text(&mcp_diff));
    let diff_json: Value = serde_json::from_str(&stdout_text(&mcp_diff)).unwrap();
    assert_eq!(diff_json["transportMcpDiff"]["equal"], false);
    assert_eq!(diff_json["transportMcpDiff"]["wireConsumerBlocked"], true);
    assert!(diff_json["transportMcpDiff"]["affectedTools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t == "demo_mcp/focus_task_tool"));
    assert!(diff_json["transportMcpDiff"]["affectedTools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t == "demo_mcp/focus_task_v2"));
    assert_eq!(
        diff_json["transportMcpDiff"]["affectedOperations"][0],
        "demo.focus_task"
    );

    // 2. `lekalo transport mcp impact` joins affected tools, sibling HTTP endpoint, and freshness.
    let mcp_impact = lekalo_in(
        workspace.path(),
        &[
            "--json",
            "transport",
            "mcp",
            "impact",
            "base/lekalo/transport-mcp.yaml",
            "cand/lekalo/transport-mcp.yaml",
            "--project",
            "base",
        ],
    );
    assert_eq!(exit_code(&mcp_impact), 0, "{}", stderr_text(&mcp_impact));
    let impact_json: Value = serde_json::from_str(&stdout_text(&mcp_impact)).unwrap();
    assert_eq!(impact_json["transportMcpImpact"]["breaking"], true);
    assert_eq!(
        impact_json["transportMcpImpact"]["httpSiblings"][0]["endpoint"],
        "demo.http_focus_task"
    );
    assert!(!impact_json["transportMcpImpact"]["freshness"]
        .as_array()
        .unwrap()
        .is_empty());

    // 3. Project-level `lekalo diff` also surfaces `mcpTransport` when schema changes in place.
    let mut schema_change_doc = base_doc.clone();
    schema_change_doc["tools"][0]["inputSchema"]["properties"]["wire_task_id"]["minLength"] =
        json!(8);
    fs::write(
        &cand_file,
        serde_json::to_vec_pretty(&schema_change_doc).unwrap(),
    )
    .unwrap();
    let proj_diff = lekalo_in(workspace.path(), &["--json", "diff", "base", "cand"]);
    assert_eq!(exit_code(&proj_diff), 0, "{}", stderr_text(&proj_diff));
    let proj_diff_json: Value = serde_json::from_str(&stdout_text(&proj_diff)).unwrap();
    assert_eq!(proj_diff_json["mcpTransport"]["equal"], false);
    assert_eq!(proj_diff_json["mcpTransport"]["breaking"], true);
    assert!(proj_diff_json["mcpTransport"]["paths"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["path"]
            == "tools/demo_mcp/focus_task_tool/inputSchema/properties/wire_task_id/minLength"
            && p["class"] == "breaking"));
}
