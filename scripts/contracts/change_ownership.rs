use crate::{
    harness::{check_status, sha256, Project, Result},
    CHANGE_WIRE,
};
use serde_json::{json, Value};
use std::fs;

const HOME: &str = "lekalo/ownership.json";
const COVERAGE: &str = "coverage.json";
const ALLOW: &[&str] = &["--allow-breaking"];

fn formatted(document: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(document)? + "\n")
}

fn load(project: &mut Project, ir: bool) -> Result<String> {
    let mut args = vec!["load", "--project", ".", "--json"];
    if ir {
        args.push("--ir");
    }
    let output = project.invoke("", &args)?;
    check_status(&output, &args, 0)?;
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn request(
    project: &mut Project,
    subject: &str,
    mode: &str,
    evidence: &Value,
    flags: &[&str],
    expected: i32,
) -> Result<Value> {
    let operations = json!([{"operation": "ownership:set", "subject": subject, "mode": mode, "evidence": evidence}]);
    if expected == 0 {
        return project.request(operations, flags, expected);
    }
    project.send_request(
        &json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations}),
        flags,
        expected,
    )
}

fn sugar<'a>(mode: &'a str, evidence: &'a str) -> [&'a str; 9] {
    [
        "change",
        "ownership:set",
        "--module",
        "planner",
        "--mode",
        mode,
        "--evidence-json",
        evidence,
        "--allow-breaking",
    ]
}

pub fn run() -> Result<Value> {
    let provider = lekalo_contract_gates::managed_fixture::Provider::new()?;
    let mut project = Project::fixture("tests/fixtures/managed/planner", CHANGE_WIRE, false)?;
    project.use_managed_fixture(&provider);
    let model_payload = load(&mut project, false)?;
    let ir_payload = load(&mut project, true)?;
    let ir: Value = serde_json::from_str(&ir_payload)?;
    let version = ir["modelVersion"].as_str().unwrap();
    let prefix = format!(r#"{{"status":"valid","modelVersion":"{version}","ir":"#);
    let canonical_ir = ir_payload
        .strip_prefix(&prefix)
        .and_then(|value| value.strip_suffix('}'))
        .ok_or("Unexpected IR response envelope")?;
    let mut qualified: Value = serde_json::from_str(&project.read(COVERAGE)?)?;
    qualified["authority"]["value"]["model"] = json!(sha256(&model_payload));
    qualified["authority"]["value"]["ir"] = json!(sha256(canonical_ir));
    project.write(COVERAGE, formatted(&qualified)?)?;

    let mut policy: Value = serde_json::from_str(&project.read("ownership.json")?)?;
    policy["modules"][0]["mode"] = json!("observed");
    let mut legacy = policy["modules"][0].clone();
    legacy["module"] = json!("legacy");
    legacy["targets"][0]["generatedRoot"] = json!("apps/legacy/gen");
    policy["modules"].as_array_mut().unwrap().insert(0, legacy);
    let before = formatted(&policy)?;
    let evidence = json!({"ownershipDigest": sha256(&before)});
    request(&mut project, "planner", "contracted", &evidence, ALLOW, 3)?;
    assert!(
        !project.path(HOME).exists(),
        "absence never installs an owner seed"
    );
    project.write(HOME, &before)?;
    let untouched = [
        "ownership.json",
        "adapters/managed.mjs",
        "model/planner.model.json",
        "lekalo/project.yaml",
        "lekalo/modules/planner/commands.yaml",
        "lekalo/modules/planner/queries.yaml",
    ]
    .into_iter()
    .map(|path| fs::read(project.path(path)).map(|bytes| (path, bytes)))
    .collect::<std::io::Result<Vec<_>>>()?;
    request(&mut project, "planner", "contracted", &evidence, &[], 3)?;
    request(
        &mut project,
        "planner.focus_task",
        "contracted",
        &evidence,
        ALLOW,
        4,
    )?;
    let mut open = evidence.clone();
    open["writePath"] = json!("outside.json");
    request(&mut project, "planner", "contracted", &open, &[], 1)?;
    let mut outside = evidence.clone();
    outside["coverage"] = json!([{"target": "node-typescript", "path": "../coverage.json", "digest": sha256(&before)}]);
    request(&mut project, "planner", "managed", &outside, &[], 1)?;
    request(&mut project, "planner", "managed", &evidence, ALLOW, 4)?;

    let evidence_wire = evidence.to_string();
    let args = sugar("contracted", &evidence_wire);
    let preview = project.run(&args, 0)?;
    assert_eq!(project.read(HOME)?, before);
    assert_eq!(
        request(&mut project, "planner", "contracted", &evidence, ALLOW, 0)?["planId"],
        preview["planId"]
    );
    assert_eq!(
        preview["semanticDiff"]["changes"][0]["kind"],
        "ownership.mode-changed"
    );
    assert_eq!(preview["impact"]["seeds"][0]["id"], "planner");
    let pin = preview["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["path"] == HOME)
        .unwrap();
    assert_eq!(pin["digest"], sha256(&before));
    let mut changed = policy;
    changed["modules"][1]["mode"] = json!("managed");
    let external = changed.to_string();
    project.write(HOME, &external)?;
    let apply = [
        args.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "ownership-contract",
            "--expect-plan",
            preview["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    project.run(&apply, 3)?;
    assert_eq!(
        project.read(HOME)?,
        external,
        "a stale request preserves the caller's policy edit"
    );
    project.write(HOME, &before)?;
    let receipt = project.run(&apply, 0)?;
    assert_eq!(receipt["state"], "committed");
    let files: Vec<_> = receipt["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| &file["path"])
        .collect();
    assert_eq!(json!(files), json!([HOME]));
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    let current = project.read(HOME)?;
    let policy: Value = serde_json::from_str(&current)?;
    assert_eq!(policy["modules"][0]["mode"], "observed");
    assert_eq!(policy["modules"][1]["mode"], "contracted");
    let current_digest = sha256(&current);
    assert_eq!(
        request(
            &mut project,
            "planner",
            "contracted",
            &json!({"ownershipDigest": current_digest}),
            &["--apply", "--idempotency-key", "ownership-noop"],
            0
        )?["state"],
        "no-op"
    );

    let coverage = project.read(COVERAGE)?;
    let managed = json!({
        "ownershipDigest": current_digest,
        "coverage": [{"target": "node-typescript", "path": COVERAGE, "digest": sha256(&coverage)}],
    });
    let managed_wire = managed.to_string();
    let args = sugar("managed", &managed_wire);
    let preview = project.run(&args, 0)?;
    assert!(preview["inputs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|pin| pin["path"] == "adapters/managed.mjs"));
    project.write(COVERAGE, format!("{coverage}\n"))?;
    let apply = [
        args.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "ownership-managed",
            "--expect-plan",
            preview["planId"].as_str().unwrap(),
        ],
    ]
    .concat();
    project.run(&apply, 3)?;
    assert_eq!(project.read(HOME)?, current);
    let mut partial: Value = serde_json::from_str(&coverage)?;
    partial["complete"] = json!(false);
    let partial = partial.to_string();
    project.write(COVERAGE, &partial)?;
    let mut incomplete = managed;
    incomplete["coverage"][0]["digest"] = json!(sha256(&partial));
    request(&mut project, "planner", "managed", &incomplete, ALLOW, 4)?;
    project.write(COVERAGE, coverage)?;
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    let after: Value = serde_json::from_str(&project.read(HOME)?)?;
    assert_eq!(after["modules"][1]["mode"], "managed");
    assert!(
        !project.path("apps").exists(),
        "policy mutation cannot generate native code"
    );
    for (path, bytes) in untouched {
        assert_eq!(fs::read(project.path(path))?, bytes, "{path}");
    }
    Ok(
        json!({"ok": true, "calls": project.calls, "commits": 2, "noOp": 1, "managedOwnerAdmission": true, "nativeWrites": 0}),
    )
}
