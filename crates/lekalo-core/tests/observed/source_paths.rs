use super::Sandbox;
use lekalo_core::ai_lint::{self, input};
use lekalo_core::observed::{self, version, BindingState, HistoryEvent};
use lekalo_core::project_fs::Fs;
use lekalo_core::target_protocol::wire;
use serde_json::{json, Value};

const COMMAND: &str = "taskboard.create_task";
const SOURCE: &str = "Service.src";
const CONTENT: &[u8] = b"fixture command\n";

fn command_scan(version: &str, path: &str) -> Value {
    json!({
        "schemaVersion": version,
        "adapter": {"id": "fixture", "version": "1.0.0", "digest": null},
        "project": "taskboard",
        "revision": input::digest(b"first revision"),
        "symbols": [{
            "id": COMMAND, "kind": "command", "stableKey": "create_task",
            "location": {"path": path, "line": 1},
            "fingerprint": input::digest(CONTENT), "mappingConfidence": "high"
        }],
        "endpoints": [], "schemas": [],
        "nativeSymbols": [], "bindingEvidence": [], "nativeUncertainty": []
    })
}

#[test]
fn older_scan_preserves_current_index_with_mixed_case_location_and_history() {
    let sandbox = Sandbox::new("source-history");
    let ctx = sandbox.context();
    let mut scan = command_scan(version::SOURCE_SCAN_SCHEMA_VERSION, SOURCE);
    observed::update_index(&ctx, &input::canonical(&scan)).expect("record command");
    let revision = input::digest(b"second revision");
    scan["schemaVersion"] = json!(version::NATIVE_SCAN_SCHEMA_VERSION);
    scan["revision"] = json!(revision);
    scan["symbols"] = json!([]);
    let receipt =
        observed::update_index(&ctx, &input::canonical(&scan)).expect("accept older scan");
    assert_eq!(receipt.staled, [COMMAND]);

    let index = sandbox.index();
    assert_eq!(index.schema_version, version::SOURCE_INDEX_SCHEMA_VERSION);
    assert_eq!(index.identity, version::SOURCE_INDEX_IDENTITY);
    let command = index.symbol(COMMAND).expect("retained command");
    assert_eq!(command.state, BindingState::Stale);
    assert_eq!(command.location.as_ref().unwrap().path, SOURCE);
    let [recorded, staled] = command.history.as_slice() else {
        panic!("expected recorded and staled events: {:?}", command.history);
    };
    assert_eq!(recorded.event, HistoryEvent::Recorded);
    assert_eq!(recorded.to.as_deref(), Some(SOURCE));
    assert_eq!(staled.event, HistoryEvent::Staled);
    assert_eq!(staled.revision, revision);
    assert_eq!(staled.from.as_deref(), Some(SOURCE));
    assert_eq!(staled.to, None);
}

#[test]
fn current_scan_accepts_case_sensitive_routes_and_predecessor_refuses_them() {
    let sandbox = Sandbox::new("source-route");
    let ctx = sandbox.context();
    let mut scan = command_scan(version::NATIVE_SCAN_SCHEMA_VERSION, "service.src");
    scan["endpoints"] = json!([{
        "id": "taskboard.tasks_route", "method": "POST", "path": "/Tasks", "symbol": COMMAND
    }]);
    let refusal =
        observed::update_index(&ctx, &input::canonical(&scan)).expect_err("legacy route grammar");
    assert!(serde_json::to_string(refusal.as_slice())
        .unwrap()
        .contains("endpoint-path"));
    scan["schemaVersion"] = json!(version::SOURCE_SCAN_SCHEMA_VERSION);
    observed::update_index(&ctx, &input::canonical(&scan)).expect("case-sensitive route");
    let index = sandbox.index();
    assert_eq!(index.endpoints.len(), 1);
    assert_eq!(index.endpoints[0].path, "/Tasks");
}

#[test]
fn lint_reads_confirmed_mixed_case_source_and_negotiates_its_path() {
    let sandbox = Sandbox::new("source-lint");
    sandbox.write_source(SOURCE, CONTENT);
    let ctx = sandbox.context();
    let fs = Fs::open(&ctx.root).expect("project root");
    let scan = command_scan(version::SOURCE_SCAN_SCHEMA_VERSION, SOURCE);
    observed::update_index(&ctx, &input::canonical(&scan)).expect("record command");
    observed::confirm_binding(&ctx, COMMAND).expect("confirm command");

    let scope = vec![COMMAND.to_owned()];
    let model = input::digest(b"model");
    let ir = input::digest(b"ir");
    let lint = ai_lint::collect::request(Some(&sandbox.index()), &fs, &model, &ir, scope, vec![])
        .expect("collect confirmed binding");
    assert_eq!(lint.files, [SOURCE]);
    assert_eq!(lint.bindings.len(), 1);
    assert_eq!(lint.bindings[0].path, SOURCE);
    assert_eq!(lint.bindings[0].fingerprint, input::digest(CONTENT));
    let mut envelope = json!({
        "protocol": "lekalo.target/v1", "protocol_version": "1.3.1", "operation": "lint",
        "request_id": format!("req-{}", "0".repeat(64)), "project_root": ".", "target": "fixture",
        "lint_request": lint
    });
    let decoded = wire::decode_request(&input::canonical(&envelope)).expect("current lint request");
    assert_eq!(decoded.lint_request, Some(lint));
    envelope["protocol_version"] = json!("1.1.0");
    assert!(wire::decode_request(&input::canonical(&envelope)).is_err());
    envelope["lint_request"]["files"][0] = json!("service.src");
    envelope["lint_request"]["bindings"][0]["path"] = json!("service.src");
    wire::decode_request(&input::canonical(&envelope)).expect("legacy lowercase request");
}

#[test]
fn lint_evidence_replay_reads_mixed_case_source_under_its_declared_schema() {
    let sandbox = Sandbox::new("source-lint-replay");
    sandbox.write_source(SOURCE, CONTENT);
    let fs = Fs::open(&sandbox.root).expect("project root");
    let scope = vec![COMMAND.to_owned()];
    let fingerprint = input::digest(CONTENT);
    let sources = vec![ai_lint::Source {
        id: input::hash(&(SOURCE, &fingerprint)),
        path: SOURCE.to_owned(),
        fingerprint,
        bytes: CONTENT.len() as u64,
    }];
    let unknown = json!({"state": "unknown"});
    let mut evidence = json!({
        "schemaVersion": "lekalo/ai-lint-evidence/v1.3.2",
        "identity": "dev.lekalo.ai-lint-evidence@1.3.2",
        "target": "fixture", "scope": scope,
        "producer": {
            "id": "fixture", "version": "1.0.0", "artifactDigest": input::digest(b"fixture"),
            "tool": "fixture", "compiler": unknown, "framework": unknown, "recipe": "ai-readability/1"
        },
        "pins": {
            "model": unknown, "ir": unknown, "observed": unknown, "revision": unknown,
            "profile": unknown, "capabilities": unknown
        },
        "inputManifestDigest": input::hash(&sources), "sources": sources,
        "locations": [], "coverage": [], "records": [], "limitations": []
    });
    let replay = |document: &Value| {
        let typed = input::parse(&input::canonical(document))?;
        input::admit_evidence(
            &typed,
            &fs,
            &input::digest(b"model"),
            &input::digest(b"ir"),
            &scope,
        )
    };
    replay(&evidence).expect("source evidence replay");
    let (schema, identity) = input::header("evidence");
    evidence["schemaVersion"] = json!(schema);
    evidence["identity"] = json!(identity);
    assert!(replay(&evidence).is_err());
}
