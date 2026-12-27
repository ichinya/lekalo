use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, sha256, unique_json, Contracts, Result};
use serde_json::{json, Value};
use std::fs;

const ROOT: &str = "tests/fixtures/scenario";
const SEMANTIC: [&str; 13] = [
    "duplicate-step-id",
    "replay-not-prior-action",
    "actor-undeclared",
    "forward-step-output",
    "given-dangling",
    "output-not-prior-action",
    "then-unreachable",
    "conflicting-setup",
    "idempotency-without-control",
    "undeclared-actor",
    "control-kind",
    "control-dangling",
    "replay-not-prior",
];

fn scenario_goldens(schemas: &Contracts) -> Result<(usize, usize)> {
    let goldens = format!("{ROOT}/valid");
    let invalid = format!("{ROOT}/invalid");
    let mut golden_count = 0;
    for name in fixtures(&goldens)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
    {
        let path = repository().join(&goldens).join(&name);
        let source = fs::read_to_string(path)?;
        let payload = source.strip_suffix('\n').unwrap_or(&source);
        let mut document = unique_json::parse(payload)?;
        schemas.validate("scenario", &document)?;
        document.sort_all_objects();
        assert_eq!(
            document.to_string(),
            payload,
            "{name}: golden bytes must remain canonical"
        );
        assert_eq!(sha256(payload).len(), 71);
        golden_count += 1;
    }
    assert!(golden_count > 0, "missing canonical scenario goldens");

    let mut invalid_count = 0;
    for name in fixtures(&invalid)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !name.ends_with(".expect.json"))
    {
        let base = name.strip_suffix(".json").unwrap();
        let path = repository().join(&invalid).join(&name);
        let source = fs::read_to_string(path)?;
        let expected = read_json(&format!("{invalid}/{base}.expect.json"))?;
        let detail = expected["detail"]
            .as_str()
            .ok_or("scenario expectation must record a detail")?;
        assert!(
            expected["rule"].is_string(),
            "scenario expectation must record a rule"
        );
        let semantic = SEMANTIC.contains(&detail);
        match serde_json::from_str::<Value>(&source) {
            Ok(document) => assert_eq!(
                schemas.validate("scenario", &document).is_ok(),
                semantic,
                "scenario wire decision: {name} ({detail})"
            ),
            Err(error) if !semantic => {
                return Err(format!("{name}: unparseable schema refusal vector: {error}").into())
            }
            Err(_) => {}
        }
        invalid_count += 1;
    }
    assert!(invalid_count > 0, "missing scenario refusal vectors");
    Ok((golden_count, invalid_count))
}

fn refuse(schemas: &Contracts, schema: &str, baseline: &Value, pointer: &str, value: Value) {
    let mut candidate = baseline.clone();
    if let Some((parent, name)) = pointer.rsplit_once('/') {
        candidate
            .pointer_mut(parent)
            .expect("scenario witness parent")[name] = value;
    }
    schemas.rejects(schema, &candidate);
}

fn test_port(schemas: &Contracts) -> Result<usize> {
    let port = read_json("tests/fixtures/orchestration/project/lekalo/test-port.json")?;
    schemas.validate("port", &port)?;
    let controls = [
        ("/extra", json!(1)),
        ("/port/exports/invoke", json!(false)),
        ("/port/exports/mystery", json!(true)),
        ("/port/path", json!("../escape.mjs")),
        ("/port/path", json!("/port.mjs")),
        ("/port/path", json!("src/port.json")),
        ("/identity", json!("dev.lekalo.test-port@0.2.16")),
    ];
    let count = controls.len();
    for (path, value) in controls {
        refuse(schemas, "port", &port, path, value);
    }
    Ok(count)
}

fn scenario_run(schemas: &Contracts) -> Result<usize> {
    let record = json!({
        "assertions": [{"kind": "result", "observes": "run", "outcome": "pass", "step_id": "output"}],
        "binding_mode": "generated",
        "identity": "dev.lekalo.scenario-run@0.4.0", "profile": null,
        "runner": {"id": "node:test", "version": "24.13.0"}, "schema_version": "lekalo/scenario-run/v0.4.0",
        "scenario": {"id": "planner.scenario.focus_happy", "ir_digest": format!("sha256:{}", "1".repeat(64)),
            "operations": ["planner.focus_task"], "symbols": [], "version": "0.2.16"},
        "started_by": "lekalo-scenario-harness", "test": {"fingerprint": format!("sha256:{}", "2".repeat(64)),
            "id": "planner.scenario.focus_happy",
            "path": "src/generated/node-typescript/scenario-tests/planner/planner.scenario.focus_happy.test.ts"},
    });
    schemas.validate("run", &record)?;
    let controls = [
        ("/extra", json!(1)),
        ("/assertions/0/outcome", json!("skipped")),
        ("/scenario/ir_digest", json!("sha256:short")),
        ("/identity", json!("dev.lekalo.scenario-run@0.2.16")),
        ("/binding_mode", json!("mystery")),
        ("/assertions", json!([])),
    ];
    let count = controls.len() + 1;
    for (path, value) in controls {
        refuse(schemas, "run", &record, path, value);
    }
    let mut missing_step = record;
    missing_step["assertions"][0]
        .as_object_mut()
        .unwrap()
        .shift_remove("step_id");
    schemas.rejects("run", &missing_step);
    Ok(count)
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[
        ("scenario", "scenario-ir.schema.v0.2.16.json"),
        ("port", "test-port.schema.v0.4.0.json"),
        ("run", "scenario-run.schema.v0.4.0.json"),
    ])?;
    let (goldens, invalid) = scenario_goldens(&schemas)?;
    Ok(json!({
        "ok": true, "checked": "scenario-contracts-v1", "goldenCount": goldens, "invalidCount": invalid,
        "portInvalidCount": test_port(&schemas)?, "runInvalidCount": scenario_run(&schemas)?,
    }))
}
