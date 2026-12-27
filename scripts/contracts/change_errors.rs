use crate::{
    harness::{repository, sha256, Project, Result},
    CHANGE_HISTORY_WIRE, HISTORY,
};
use serde_json::{json, Value};
use std::fs;

const HOME: &str = "lekalo/error-registry.json";
const TARGET: &str = "planner.focus_task";

fn binding<'a>(registry: &'a Value, operation: &str) -> &'a Value {
    registry["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|binding| binding["operation"] == operation)
        .expect("expected operation binding")
}

fn request(
    project: &mut Project,
    target: &str,
    definition: &Value,
    flags: &[&str],
    expected: i32,
) -> Result<Value> {
    let operations = json!([{"operation": "operation-error:set", "operationTarget": target, "definition": definition}]);
    if expected == 0 {
        return project.request(operations, flags, expected);
    }
    project.send_request(
        &json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations}),
        flags,
        expected,
    )
}

pub fn run() -> Result<Value> {
    let mut project = Project::fixture(
        "tests/fixtures/model-v1/valid-planner",
        CHANGE_HISTORY_WIRE,
        false,
    )?;
    let before = fs::read(repository().join("contracts/error-registry.v0.2.16.json"))?;
    let registry: Value = serde_json::from_slice(&before)?;
    let errors: Vec<_> = binding(&registry, TARGET)["errors"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|value| **value != "planner.focus_conflict")
        .cloned()
        .collect();
    let definition = json!({"errors": errors, "registryDigest": sha256(&before)});
    let allow = ["--allow-breaking"];
    request(&mut project, TARGET, &definition, &allow, 3)?;
    assert!(
        !project.path(HOME).exists(),
        "absence never installs the global planner seed"
    );
    project.write(HOME, &before)?;
    request(&mut project, TARGET, &definition, &[], 3)?;
    let mut stale = definition.clone();
    stale["registryDigest"] = json!(format!("sha256:{}", "0".repeat(64)));
    request(&mut project, TARGET, &stale, &allow, 3)?;
    for (field, replacement) in [
        ("errors", json!([])),
        ("errors", json!([errors[0], errors[0]])),
        ("path", json!("outside.json")),
    ] {
        let mut invalid = definition.clone();
        invalid[field] = replacement;
        request(&mut project, TARGET, &invalid, &[], 1)?;
    }
    let mut undeclared = definition.clone();
    undeclared["errors"] = json!(["planner.undeclared"]);
    request(&mut project, TARGET, &undeclared, &allow, 1)?;
    assert_eq!(fs::read(project.path(HOME))?, before);
    assert!(!project.path(HISTORY).exists());

    let wire = definition.to_string();
    let sugar = [
        "change",
        "operation-error:set",
        "--operation",
        TARGET,
        "--definition-json",
        &wire,
        "--allow-breaking",
    ];
    let preview = project.run(&[sugar.as_slice(), &["--dry-run"]].concat(), 0)?;
    let mut reversed = definition.clone();
    reversed["errors"].as_array_mut().unwrap().reverse();
    assert_eq!(
        request(&mut project, TARGET, &reversed, &allow, 0)?["planId"],
        preview["planId"]
    );
    assert_eq!(
        preview["semanticDiff"]["classification"],
        json!(["source-breaking"])
    );
    assert_eq!(
        preview["semanticDiff"]["changes"][0]["kind"],
        "error.union-member-removed"
    );
    let owner = preview["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["path"] == HOME)
        .unwrap();
    assert_eq!(owner["digest"], sha256(&before));
    let apply = [
        sugar.as_slice(),
        &["--apply", "--idempotency-key", "error-first"],
    ]
    .concat();
    let pinned = [
        apply.as_slice(),
        &["--expect-plan", preview["planId"].as_str().unwrap()],
    ]
    .concat();
    let receipt = project.run(&pinned, 0)?;
    assert_eq!(receipt["state"], "committed");
    let paths: Vec<_> = receipt["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| &file["path"])
        .collect();
    assert_eq!(json!(paths), json!([HOME]));
    let after = fs::read(project.path(HOME))?;
    let registry: Value = serde_json::from_slice(&after)?;
    assert_eq!(binding(&registry, TARGET)["errors"], json!(errors));
    project.run(&apply, 3)?;
    assert_eq!(project.run(&pinned, 0)?["state"], "replayed");
    let current = json!({"errors": errors, "registryDigest": sha256(&after)});
    assert_eq!(
        request(&mut project, TARGET, &current, &[], 0)?["semanticDiff"]["equal"],
        true
    );
    assert_eq!(
        request(
            &mut project,
            TARGET,
            &current,
            &["--apply", "--idempotency-key", "error-noop"],
            0
        )?["state"],
        "no-op"
    );
    request(&mut project, TARGET, &definition, &allow, 3)?;

    let target = "planner.list_tasks";
    let query_definition =
        json!({"errors": ["planner.store_unavailable"], "registryDigest": sha256(&after)});
    request(
        &mut project,
        target,
        &query_definition,
        &[
            "--allow-breaking",
            "--apply",
            "--idempotency-key",
            "query-error",
        ],
        0,
    )?;
    let updated: Value = serde_json::from_str(&project.read(HOME)?)?;
    assert_eq!(
        binding(&updated, target)["output"],
        binding(&registry, target)["output"]
    );
    const QUERIES: &str = "lekalo/modules/planner/queries.yaml";
    let mut queries: Value = serde_json::from_str(&project.read(QUERIES)?)?;
    let probe = "planner.error_probe";
    queries["definitions"].as_array_mut().unwrap().push(json!({
        "id": probe, "kind": "query", "version": 1, "reads": ["planner.task"],
        "returns": {"list": {"ref": "planner.task"}}
    }));
    project.write_json(QUERIES, &queries)?;
    let new_binding = json!({"errors": ["planner.store_unavailable"], "registryDigest": sha256(fs::read(project.path(HOME))?)});
    let additive = request(&mut project, probe, &new_binding, &[], 0)?;
    assert_eq!(
        additive["semanticDiff"]["classification"],
        json!(["additive"])
    );
    assert_eq!(
        additive["semanticDiff"]["changes"][0]["kind"],
        "error.binding-added"
    );
    request(
        &mut project,
        probe,
        &new_binding,
        &["--apply", "--idempotency-key", "new-binding"],
        0,
    )?;
    assert_eq!(project.run(&["validate"], 0)?["status"], "valid");
    let budget = project.run(
        &["context-budget", "--symbol", probe, "--budget", "100000"],
        0,
    )?;
    assert!(budget
        .to_string()
        .contains("error-contracts-unrepresentable"));
    assert_eq!(project.run(&pinned, 0)?["state"], "replayed");
    let history: Value = serde_json::from_str(&project.read(HISTORY)?)?;
    project.contracts.validate("change-history", &history)?;
    assert_eq!(history["records"].as_array().unwrap().len(), 4);
    Ok(
        json!({"ok": true, "gate": "change-errors", "calls": project.calls, "committed": 3, "noOp": 1, "replay": true, "ownerOutputPreserved": true, "localConsumers": 2}),
    )
}
