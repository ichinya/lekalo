use crate::{
    harness::{repository, sha256, Project, Result},
    CHANGE_HISTORY_WIRE, HISTORY,
};
use serde_json::{json, Value};
use std::fs;

fn request(
    project: &mut Project,
    symbol: &Value,
    definition: &Value,
    flags: &[&str],
    expected: i32,
) -> Result<Value> {
    let operations =
        json!([{"operation": "binding:add", "symbol": symbol, "definition": definition}]);
    if expected == 0 {
        return project.request(operations, flags, expected);
    }
    project.send_request(
        &json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations}),
        flags,
        expected,
    )
}

fn symbol<'a>(rows: &'a Value, key: &str, id: &Value) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row[key] == *id)
        .expect("expected symbol")
}

pub fn run() -> Result<Value> {
    let mut canonical = Project::field_vertical(CHANGE_HISTORY_WIRE, false)?;
    fs::create_dir_all(canonical.path("lekalo/targets"))?;
    canonical.write(
        "lekalo/targets/node-typescript.yaml",
        "target: node-typescript\n",
    )?;
    let id = json!("tasks.binding_node");
    let definition = json!({
        "kind": "canonical-target-binding",
        "target": "node-typescript",
        "description": "Explicit binding"
    });
    let wire = definition.to_string();
    let sugar = [
        "change",
        "binding:add",
        "--symbol",
        id.as_str().unwrap(),
        "--definition-json",
        &wire,
    ];
    let preview = canonical.run(&[sugar.as_slice(), &["--dry-run"]].concat(), 0)?;
    assert_eq!(
        request(&mut canonical, &id, &definition, &[], 0)?["planId"],
        preview["planId"]
    );
    let home = canonical.path("lekalo/modules/tasks/bindings.yaml");
    assert!(!home.exists());
    let mut invalid = definition.clone();
    invalid["target"] = json!("unknown");
    request(&mut canonical, &id, &invalid, &[], 3)?;
    let mut open = definition.clone();
    open["path"] = json!("src/anything.ts");
    request(&mut canonical, &id, &open, &[], 1)?;
    let apply = [
        sugar.as_slice(),
        &["--apply", "--idempotency-key", "canonical"],
    ]
    .concat();
    canonical.run(&apply, 0)?;
    assert!(home.exists());
    assert_eq!(canonical.run(&apply, 0)?["state"], "replayed");

    let mut observed = Project::fixture("tests/fixtures/bindings/app", CHANGE_HISTORY_WIRE, false)?;
    let mut scan: Value = serde_json::from_slice(&fs::read(
        repository().join("tests/fixtures/bindings/scans/app-ambiguous.scan.v1_1_0.json"),
    )?)?;
    for row in scan["symbols"].as_array_mut().unwrap() {
        if let Some(path) = row["location"]["path"]
            .as_str()
            .map(|path| observed.path(path))
        {
            if path.exists() {
                row["fingerprint"] = json!(sha256(fs::read(path)?));
            }
        }
        if let Some(candidates) = row["candidates"].as_array_mut() {
            for candidate in candidates {
                let path = observed.path(candidate["path"].as_str().unwrap());
                if path.exists() {
                    candidate["fingerprint"] = json!(sha256(fs::read(path)?));
                }
            }
        }
    }
    observed.write_json("scan.json", &scan)?;
    observed.run(&["observe", "update", "--scan", "scan.json"], 0)?;
    let proposals = observed.run(&["bindings", "propose"], 0)?;
    let offer = symbol(
        &proposals["proposals"],
        "symbol",
        &json!("taskboard.focus_task"),
    );
    assert_eq!(offer["ambiguous"], true);
    let id = &offer["symbol"];
    const INDEX: &str = ".lekalo/import/observed/index.json";
    const NATIVE: &str = "src/tasks.ts";
    let before = fs::read(observed.path(INDEX))?;
    let original: Value = serde_json::from_slice(&before)?;
    let payload = json!({
        "kind": "observed-confirmation",
        "proposal": offer["proposal"],
        "candidate": "src/tasks.ts#focusTask",
        "indexDigest": sha256(&before),
    });
    let plan = request(&mut observed, id, &payload, &[], 0)?;
    assert_eq!(fs::read(observed.path(INDEX))?, before);
    for (field, value, status) in [
        ("candidate", json!("unrecorded-native"), 3),
        (
            "indexDigest",
            json!(format!("sha256:{}", "0".repeat(64))),
            3,
        ),
        ("candidate", Value::Null, 1),
    ] {
        let mut invalid = payload.clone();
        invalid[field] = value;
        request(&mut observed, id, &invalid, &[], status)?;
    }
    let native = fs::read(observed.path(NATIVE))?;
    observed.write(NATIVE, [native.as_slice(), b"// later edit\n"].concat())?;
    request(
        &mut observed,
        id,
        &payload,
        &["--apply", "--idempotency-key", "confirm"],
        3,
    )?;
    assert!(!observed.path(HISTORY).exists());
    assert_eq!(fs::read(observed.path(INDEX))?, before);
    observed.write(NATIVE, &native)?;
    let flags = [
        "--apply",
        "--idempotency-key",
        "confirm",
        "--expect-plan",
        plan["planId"].as_str().unwrap(),
    ];
    let committed = request(&mut observed, id, &payload, &flags, 0)?;
    assert_eq!(committed["files"].as_array().unwrap().len(), 1);
    assert_eq!(committed["files"][0]["path"], INDEX);
    let confirmed: Value = serde_json::from_slice(&fs::read(observed.path(INDEX))?)?;
    let record = symbol(&confirmed["symbols"], "id", id);
    assert_eq!(record["status"], "confirmed");
    assert_eq!(
        record["provenance"],
        symbol(&original["symbols"], "id", id)["provenance"]
    );
    assert_eq!(record["stable_key"], payload["candidate"]);
    assert_eq!(fs::read(observed.path(NATIVE))?, native);
    assert_eq!(
        request(&mut observed, id, &payload, &flags, 0)?["state"],
        "replayed"
    );
    let proposals = observed.run(&["bindings", "propose"], 0)?;
    let second = symbol(&proposals["proposals"], "symbol", &json!("taskboard.task"));
    let confirmation = json!({
        "kind": "observed-confirmation",
        "proposal": second["proposal"],
        "candidate": second["candidates"][0]["native"],
        "indexDigest": sha256(fs::read(observed.path(INDEX))?)
    });
    request(
        &mut observed,
        &second["symbol"],
        &confirmation,
        &["--apply", "--idempotency-key", "confirm-second"],
        0,
    )?;
    assert_eq!(
        request(&mut observed, id, &payload, &flags, 0)?["state"],
        "replayed",
        "later confirmations retain the original chain endpoint proof"
    );
    let history: Value = serde_json::from_str(&observed.read(HISTORY)?)?;
    observed.contracts.validate("change-history", &history)?;
    assert_eq!(history["records"].as_array().unwrap().len(), 2);

    Ok(
        json!({"ok": true, "gate": "change-bindings", "calls": canonical.calls + observed.calls, "committed": 3, "ambiguousExplicitSelection": true}),
    )
}
