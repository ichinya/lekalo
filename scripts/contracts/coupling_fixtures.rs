use crate::{coupling_schemas::VERSION, read};
use lekalo_contract_gates::{capture, sha256, Result};
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::{fs, io};

const HOME: &str = "tests/fixtures/coupling";
const OPERATIONS: &str = "crates/lekalo-core/src/provider/operations.rs";

fn compact(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string()
}

fn write(path: &str, content: &str) -> Result<()> {
    let file = Path::new(HOME).join(path);
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, content)?;
    Ok(())
}

fn write_json(path: &str, value: &Value) -> Result<()> {
    write(path, &(serde_json::to_string_pretty(value)? + "\n"))
}

fn known(value: Value) -> Value {
    json!({"state": "known", "value": value})
}

fn record(family: &str, mut fields: Value) -> Value {
    let mut document = json!({
        "schemaVersion": format!("lekalo/coupling-{family}/v{VERSION}"),
        "identity": format!("dev.lekalo.coupling-{family}@{VERSION}"),
    });
    document
        .as_object_mut()
        .unwrap()
        .extend(std::mem::take(fields.as_object_mut().unwrap()));
    document
}

fn def(id: &str, kind: &str, mut fields: Value) -> Value {
    let mut document = json!({"id": id, "kind": kind, "version": 1});
    document
        .as_object_mut()
        .unwrap()
        .extend(std::mem::take(fields.as_object_mut().unwrap()));
    document
}

fn field(name: &str, kind: &str) -> Value {
    json!({"name": name, "type": kind, "required": true})
}

fn structure(id: &str, fields: &[(&str, &str)]) -> Value {
    def(
        id,
        "value-object",
        json!({"fields": fields.iter().map(|(name, kind)| field(name, kind)).collect::<Vec<_>>()}),
    )
}

fn command(id: &str, fields: &[(&str, &str)]) -> Value {
    def(
        id,
        "command",
        json!({
            "input": fields.iter().map(|(name, kind)| field(name, kind)).collect::<Vec<_>>(),
            "effects": [],
        }),
    )
}

fn enumeration(id: &str, values: &[&str]) -> Value {
    def(
        id,
        "enum",
        json!({"values": values.iter().map(|value| json!({"value": value})).collect::<Vec<_>>()}),
    )
}

fn yaml(value: &Value, depth: usize, output: &mut String) {
    match value {
        Value::Array(values) => {
            for value in values {
                if value.is_object() || value.is_array() {
                    writeln!(output, "{:depth$}-", "").unwrap();
                    yaml(value, depth + 2, output);
                } else {
                    writeln!(output, "{:depth$}- {value}", "").unwrap();
                }
            }
        }
        Value::Object(object) => {
            for (key, value) in object {
                if value.as_array().is_some_and(Vec::is_empty) {
                    continue;
                }
                if value.is_object() || value.is_array() {
                    writeln!(output, "{:depth$}{key}:", "").unwrap();
                    yaml(value, depth + 2, output);
                } else {
                    writeln!(output, "{:depth$}{key}: {value}", "").unwrap();
                }
            }
        }
        _ => unreachable!("a generated model has an object root"),
    }
}

fn model_file(path: &str, definitions: &Value) -> Result<()> {
    let mut output = String::new();
    yaml(
        &json!({"schema_version": "0.2.16", "definitions": definitions}),
        0,
        &mut output,
    );
    write(&format!("{path}.yaml"), &output)?;
    match fs::remove_file(Path::new(HOME).join(format!("{path}.json"))) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn model(path: &str, project: &str, modules: Value) -> Result<()> {
    model_file(
        &format!("{path}/lekalo/project"),
        &json!([def(project, "project", json!({}))]),
    )?;
    for (module, buckets) in modules.as_object().unwrap() {
        for (kind, definitions) in buckets.as_object().unwrap() {
            model_file(
                &format!("{path}/lekalo/modules/{module}/{kind}"),
                definitions,
            )?;
        }
    }
    Ok(())
}

fn taskhub() -> Result<()> {
    model(
        "taskhub",
        "taskhub",
        json!({
            "tasks": {
                "module": [def("tasks", "module", json!({}))],
                "entities": [
                    def("tasks.text", "scalar", json!({"base": "string"})),
                    def("tasks.count", "scalar", json!({"base": "number"})),
                    enumeration("tasks.state", &["backlog", "focused", "done"]),
                    def("tasks.task", "entity", json!({"fields": [field("task_id", "tasks.text"), field("title", "tasks.text"),
                        field("state", "tasks.state")], "identity": ["task_id"]})),
                    structure("tasks.new_task_input", &[("task_id", "tasks.text"), ("title", "tasks.text")]),
                    structure("tasks.task_page", &[("total", "tasks.count"), ("open", "tasks.count"), ("items", "list<tasks.task>")]),
                ],
            },
            "integrations": {
                "module": [def("integrations", "module", json!({}))],
                "entities": [
                    def("integrations.text", "scalar", json!({"base": "string"})),
                    enumeration("integrations.target_kind", &["calendar", "webhook"]),
                    structure("integrations.calendar_payload", &[("calendar_id", "integrations.text"),
                        ("date", "integrations.text"), ("title", "integrations.text")]),
                    structure("integrations.webhook_payload", &[("endpoint", "integrations.text"), ("body", "integrations.text")]),
                    structure("integrations.client", &[("kind", "integrations.target_kind"), ("endpoint", "integrations.text")]),
                    structure("integrations.delivery_ack", &[("target", "integrations.text"), ("accepted_at", "integrations.text")]),
                ],
                "commands": [
                    command("integrations.deliver_calendar", &[("payload", "integrations.calendar_payload")]),
                    command("integrations.deliver_webhook", &[("payload", "integrations.webhook_payload")]),
                ],
            },
            "sync": {
                "module": [def("sync", "module", json!({"imports": ["tasks", "integrations"]}))],
                "entities": [
                    structure("sync.request", &[("task", "tasks.task"), ("target", "integrations.target_kind")]),
                    def("sync.local_request", "value-object", json!({"visibility": "module", "fields": [field("request", "sync.request")]})),
                ],
                "commands": [
                    command("sync.sync_event", &[("request", "sync.local_request"), ("client", "integrations.client")]),
                    command("sync.to_payload", &[("request", "sync.request")]),
                ],
            },
        }),
    )
}

fn provider() -> Result<()> {
    let source = fs::read_to_string(OPERATIONS)?;
    let operations: Vec<_> = source
        .lines()
        .filter(|line| line.starts_with(char::is_whitespace))
        .filter_map(|line| line.trim_start().strip_prefix("id: \""))
        .filter_map(|line| line.split_once("\",").map(|(name, _)| name))
        .filter(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'.')
        })
        .map(|name| {
            command(
                &format!("provider.{}", name.replace('.', "_")),
                &[("manifest", "provider.manifest")],
            )
        })
        .collect();
    model(
        "provider",
        "workflow_provider",
        json!({"provider": {
            "module": [def("provider", "module", json!({}))],
            "entities": [def("provider.text", "scalar", json!({"base": "string"})),
                structure("provider.manifest", &[("provider_id", "provider.text"), ("protocol_version", "provider.text"),
                    ("operations", "list<provider.text>")])],
            "commands": operations,
        }}),
    )
}

fn run(binary: &Path, args: &[&str]) -> Result<Value> {
    let output = capture(
        Command::new(binary).arg("--json").args(args),
        32 * 1024 * 1024,
    )?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail: String = detail.chars().take(1500).collect();
        return Err(format!("coupling {args:?}: {}: {detail}", output.status).into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn artifact(inputs: &Value) -> Result<Value> {
    let mut manifest = read("tests/fixtures/artifacts/wire/valid/one-generated.manifest.json")?;
    manifest["inputs"]["ir"]["digest"] = inputs["irDigest"].clone();
    manifest["inputs"]["model"]["digest"] = inputs["modelDigest"]["value"].clone();
    manifest
        .as_object_mut()
        .unwrap()
        .shift_remove("manifest_digest");
    manifest["manifest_digest"] = json!(sha256(compact(&manifest)));
    let bytes = compact(&manifest) + "\n";
    Ok(known(json!({"digest": sha256(&bytes), "bytes": bytes})))
}

fn trace(inputs: &Value, source: &str) -> Value {
    let relations: Vec<_> = [
        ("implements", "symbol:planner.focus_task", "requirement:COUPLING-REQ-001"),
        ("verifies", "test:planner-focus", "symbol:planner.focus_task"),
        ("evidences", "gate:planner-focus", "test:planner-focus"),
    ].into_iter().map(|(kind, from, to)| {
        let occurrence = "coupling.fixture";
        let relation = json!(["lekalo/trace-manifest/v0.2.16/relation", kind, from, to, occurrence]);
        json!({"relationId": sha256(relation.to_string()), "relationKind": kind, "fromNode": from, "toNode": to,
            "occurrence": occurrence, "provenance": {"origin": "declared", "sourceSystem": "lekalo", "sourceRevision": source,
                "sourceDigest": inputs["semanticDigest"], "recordedBy": "lekalo.core"},
            "confidence": "exact", "status": "confirmed", "evidenceRefs": ["gate:planner-focus"]})
    }).collect();
    let bytes = json!({
        "schemaVersion": "lekalo/trace-manifest/v0.2.16", "identity": "dev.lekalo.trace-manifest@0.2.16",
        "manifestId": "coupling-planner-trace", "projectRef": "planner", "completeness": "full", "sourceRevision": source,
        "modelRef": {"schemaVersion": "0.2.16", "digest": inputs["modelDigest"]["value"]},
        "irRef": {"schemaVersion": "0.2.16", "digest": inputs["irDigest"]},
        "graphRef": {"schemaVersion": "0.2.16", "digest": inputs["graphDigest"]}, "exportProfile": "requirement-to-gate",
        "nodes": [
            {"nodeId": "requirement:COUPLING-REQ-001", "nodeKind": "requirement", "requirementId": "COUPLING-REQ-001"},
            {"nodeId": "symbol:planner.focus_task", "nodeKind": "symbol", "semanticId": "planner.focus_task", "contractVersion": "0.2.16"},
            {"nodeId": "test:planner-focus", "nodeKind": "native_test", "testId": "planner.test.focus", "contractVersion": "0.2.16"},
            {"nodeId": "gate:planner-focus", "nodeKind": "gate", "gateId": "planner.gate.focus", "contractVersion": "0.2.16"},
        ],
        "relations": relations, "gaps": [],
    }).to_string();
    known(json!({"digest": sha256(&bytes), "bytes": bytes}))
}

fn readme() -> Result<()> {
    let mut documentation = String::from(concat!(
        "# Coupling synthetic conformance corpus\n\n",
        "Planner is copied from the accepted context-budget workload. Taskhub and provider are authored semantic reference projections of the existing synthetic fixtures and production provider contract. They are not scanner output or measurements of the repository implementation.\n\n",
        "| Reference | Searchable anchors | Bytes SHA-256 |\n",
        "| --- | --- | --- |\n",
    ));
    for (path, anchors) in [
        (
            "tests/fixtures/context-budget/planner",
            "planner.task / planner.focus_task",
        ),
        (
            "tests/fixtures/pilot/taskhub/packages/tasks/src/index.ts",
            "Task, TASK_STATE, TaskPage, NewTaskInput",
        ),
        (
            "tests/fixtures/pilot/taskhub/packages/integrations/src/index.ts",
            "IntegrationClient, CalendarSyncPayload, WebhookSyncPayload, DeliveryAck",
        ),
        (
            "tests/fixtures/pilot/taskhub/packages/sync/src/index.ts",
            "SyncRequest, toPayload, syncEvent",
        ),
        (OPERATIONS, "OPERATIONS"),
        (
            "contracts/provider-capabilities.schema.v0.6.4.json",
            "provider manifest public boundary",
        ),
    ] {
        let digest = if path.ends_with("planner") {
            "directory copy, byte parity checked by gate".to_owned()
        } else {
            sha256(fs::read(path)?)
        };
        writeln!(documentation, "| `{path}` | `{anchors}` | {digest} |").unwrap();
    }
    documentation.push_str(concat!(
        "\nTaskPage.at is represented by an items reference to Task. SyncPayload union alternatives remain separate records because Model has no union type. Callable argument footprints use command inputs without declared writes. The local_request bridge is an explicit synthetic stress case. The normalized manifest has a shared operation input; it does not advertise coupling in the live provider. These limitations are intentional visible projections. transitionTask returns a copy and this corpus declares no shared mutable writes for it.\n\n",
        "Evidence fixtures rebind current IR/graph/effect pins and pass each attachment owner's parser. Native trace rows are synthetic confirmed declarations; no native test or provider was executed. The fixture revision is the semantic digest used as an explicit current revision alias. Golden report/comparison/profile/evidence/change-input payloads are produced by the built CLI; invalid vectors test closed decoding and semantic joins. Regenerate deliberately with `cargo run --manifest-path scripts/contracts/Cargo.toml --locked --bin protocol-schema-tool -- coupling-fixtures --write`; gates remain read-only.\n",
    ));
    write("README.md", &documentation)
}

fn copy_model(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for item in source.read_dir()? {
        let item = item?;
        let target = destination.join(item.file_name());
        if item.file_type()?.is_dir() {
            copy_model(&item.path(), &target)?;
        } else {
            fs::copy(item.path(), target)?;
        }
    }
    Ok(())
}

pub fn generate() -> Result<Value> {
    let binary = Path::new("target/debug").join(format!("lekalo{}", std::env::consts::EXE_SUFFIX));
    let binary = std::path::absolute(binary)?;
    if !binary.is_file() {
        return Err("binary-missing".into());
    }
    taskhub()?;
    provider()?;

    let planner = [
        "coupling",
        "--symbol",
        "planner.task",
        "--project",
        "tests/fixtures/coupling/planner",
    ];
    let report = run(&binary, &planner)?["coupling"].clone();
    write_json("golden/planner.report.json", &report)?;
    write_json("golden/advisory.profile.json", &report["profile"])?;
    let path = std::path::absolute(Path::new(HOME).join("golden/planner.report.json"))?;
    let path = path.to_str().ok_or("non-UTF-8 planner report path")?;
    let args: Vec<_> = planner.into_iter().chain(["--baseline", path]).collect();
    let comparison = run(&binary, &args)?["couplingComparison"].clone();
    write_json("golden/planner.comparison.json", &comparison)?;
    let unknown = json!({"state": "unknown"});
    let change = record(
        "change-input",
        json!({
            "mode": "worktree", "baseRevision": unknown, "candidateRevision": unknown,
            "entries": [{"symbolIds": ["planner.task"], "members": [], "path": "lekalo/modules/planner/entities.yaml",
                "fromPath": unknown, "change": "modified", "evidence": "canonical"}],
        }),
    );
    write_json("golden/planner.change-input.json", &change)?;

    let pins = &report["provenance"]["inputs"];
    let revision = pins["semanticDigest"]
        .as_str()
        .and_then(|pin| pin.strip_prefix("sha256:"))
        .ok_or("planner report has no semantic revision")?;
    let mut inputs = pins.clone();
    inputs["sourceRevision"] = known(json!(revision));
    let evidence = record(
        "evidence",
        json!({
            "inputs": inputs, "artifacts": artifact(pins)?, "trace": trace(pins, revision),
            "queries": unknown, "transactions": unknown, "replicas": [],
        }),
    );
    write_json("golden/planner.evidence.json", &evidence)?;
    let path = std::path::absolute(Path::new(HOME).join("golden/planner.evidence.json"))?;
    let path = path.to_str().ok_or("non-UTF-8 planner evidence path")?;
    let args: Vec<_> = planner
        .into_iter()
        .chain(["--source-revision", revision, "--evidence", path])
        .collect();
    write_json(
        "golden/planner.evidence-report.json",
        &run(&binary, &args)?["coupling"],
    )?;
    for (family, symbol, project) in [
        ("taskhub", "tasks.task", "tests/fixtures/coupling/taskhub"),
        (
            "provider",
            "provider.manifest",
            "tests/fixtures/coupling/provider",
        ),
    ] {
        let args = ["coupling", "--symbol", symbol, "--project", project];
        write_json(
            &format!("golden/{family}.report.json"),
            &run(&binary, &args)?["coupling"],
        )?;
    }

    let mut invalid = report.clone();
    invalid["subjects"][0]["metrics"]["fanInSymbols"] = known(json!(999));
    write_json("invalid/forged-count.report.json", &invalid)?;
    let mut invalid = report["profile"].clone();
    invalid["extra"] = json!(true);
    write_json("invalid/unknown-member.profile.json", &invalid)?;
    let mut invalid = evidence;
    invalid["inputs"]["irDigest"] = json!(format!("sha256:{}", "0".repeat(64)));
    write_json("invalid/stale-input.evidence.json", &invalid)?;
    let mut invalid = comparison;
    invalid["rows"][0]["absolute"] = json!({"state": "unknown", "value": 0});
    write_json("invalid/unavailable-value.comparison.json", &invalid)?;
    let mut invalid = change;
    invalid["entries"][0]["path"] = json!("../secret.txt");
    write_json("invalid/traversal.change-input.json", &invalid)?;
    readme()?;
    copy_model(
        &Path::new(HOME).join("planner/lekalo"),
        Path::new("crates/lekalo-core/tests/fixtures/coupling/planner/lekalo"),
    )?;
    Ok(
        json!({"ok": true, "fixtureFamily": "coupling", "contractFamilies": 5, "sourceRevision": revision}),
    )
}
