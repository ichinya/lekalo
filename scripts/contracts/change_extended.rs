use crate::harness::{Project, Result};
use crate::ENTITIES;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

const QUERIES: &str = "lekalo/modules/tasks/queries.yaml";
const MODULE: &str = "lekalo/modules/tasks";

fn snapshot(module: &Path) -> Result<BTreeMap<OsString, Vec<u8>>> {
    fs::read_dir(module)?
        .map(|entry| {
            let entry = entry?;
            Ok((entry.file_name(), fs::read(entry.path())?))
        })
        .collect()
}

pub fn run() -> Result<Value> {
    let mut project =
        Project::field_vertical(&["change-plan", "change-receipt", "change-history"], false)?;
    let mut entities = project.read(ENTITIES)?;
    entities.push_str("  - id: tasks.note\n    kind: entity\n    version: 1\n    fields:\n      - name: title\n        type: tasks.text\n        required: true\n    identity:\n      - title\n");
    project.write(ENTITIES, &entities)?;
    project.write(QUERIES, "schema_version: \"0.2.16\"\ndefinitions:\n  - id: tasks.list_tasks\n    kind: query\n    version: 1\n    reads:\n      - tasks.task\n")?;
    let sugar = [
        "change",
        "requirement:link",
        "--symbol",
        "tasks.task",
        "--requirement",
        "TASK-REQ-001",
    ];
    let preview = project.run(&[&sugar[..], &["--dry-run"]].concat(), 0)?;
    assert_eq!(project.read(ENTITIES)?, entities);
    project.write_json("request.json", &json!({"schemaVersion":"lekalo/change-request/v0.8.0",
        "operations":[{"operation":"requirement:link","symbol":"tasks.task","requirement":"TASK-REQ-001"}]}))?;
    let explicit = project.run(
        &[
            "change",
            "request",
            "--request",
            "request.json",
            "--dry-run",
        ],
        0,
    )?;
    assert_eq!(explicit["planId"], preview["planId"]);
    let apply = [&sugar[..], &["--apply", "--idempotency-key", "req-link"]].concat();
    assert_eq!(project.run(&apply, 0)?["state"], "committed");
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    project.run(
        &[
            "change",
            "requirement:unlink",
            "--symbol",
            "tasks.task",
            "--requirement",
            "TASK-REQ-001",
            "--apply",
            "--idempotency-key",
            "req-unlink",
        ],
        0,
    )?;
    assert_eq!(
        project.read(ENTITIES)?,
        entities,
        "link/unlink preserves exact source bytes"
    );

    for (verb, key) in [
        ("query-effect:add", "read-add"),
        ("query-effect:remove", "read-remove"),
    ] {
        project.run(
            &[
                "change",
                verb,
                "--query",
                "tasks.list_tasks",
                "--effect",
                "tasks.note",
                "--apply",
                "--idempotency-key",
                key,
                "--allow-breaking",
            ],
            0,
        )?;
    }
    let query_before = project.read(QUERIES)?;
    project.run(
        &[
            "change",
            "query-effect:remove",
            "--query",
            "tasks.list_tasks",
            "--effect",
            "tasks.task",
            "--apply",
            "--idempotency-key",
            "invalid-last-read",
            "--allow-breaking",
        ],
        1,
    )?;
    assert_eq!(project.read(QUERIES)?, query_before);

    project.breaking_policy()?;
    let parameters = json!({"entity":"tasks.task","name":"title","to":"label"}).to_string();
    let migration = [
        "change",
        "migration:apply",
        "--step",
        "model.entity-field-rename.v0.8.0",
        "--parameters-json",
        &parameters,
        "--policy",
        "policy.json",
        "--allow-breaking",
    ];
    let plan = project.run(&[&migration[..], &["--dry-run"]].concat(), 0)?;
    assert_eq!(
        plan["operations"][0]["detail"],
        "model.entity-field-rename.v0.8.0"
    );
    let apply = [
        &migration[..],
        &["--apply", "--idempotency-key", "rename-step"],
    ]
    .concat();
    let receipt = project.run(&apply, 0)?;
    assert_eq!(receipt["operations"][0]["operation"], "migration:apply");
    assert_eq!(
        receipt["operations"][0]["detail"],
        plan["operations"][0]["detail"]
    );
    assert_eq!(project.run(&apply, 0)?["state"], "replayed");
    let after = project.read(ENTITIES)?;
    project.run(
        &[
            "change",
            "migration:apply",
            "--step",
            "unknown.recipe",
            "--dry-run",
        ],
        4,
    )?;
    assert_eq!(project.read(ENTITIES)?, after);

    // A long preserved source line forces a partial patch when moving the module.
    project.write(ENTITIES, format!("{after}\n# {}\n", "x".repeat(513)))?;
    let module_before = snapshot(&project.path(MODULE))?;
    let move_module = [
        "change",
        "module:move",
        "--module",
        "tasks",
        "--directory",
        "task_sources",
    ];
    let move_plan = project.run(&[&move_module[..], &["--dry-run"]].concat(), 0)?;
    assert_eq!(
        move_plan["fileEdits"].as_array().unwrap().len(),
        module_before.len() * 2
    );
    assert_eq!(move_plan["completeReason"], "change.file-diff-limit");
    assert!(move_plan["fileDiff"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["path"].as_str().unwrap().ends_with("/entities.yaml"))
        .all(|file| file["patch"].as_array().unwrap().is_empty()));
    let apply_move = [
        &move_module[..],
        &["--apply", "--idempotency-key", "physical-move"],
    ]
    .concat();
    project.run(&apply_move, 0)?;
    assert!(!project.path(MODULE).exists());
    assert_eq!(
        snapshot(&project.path("lekalo/modules/task_sources"))?,
        module_before
    );
    assert_eq!(project.run(&apply_move, 0)?["state"], "replayed");
    assert_eq!(
        project.run(&apply, 0)?["state"],
        "replayed",
        "a semantic edit replays after its source home moves"
    );
    let history: Value = serde_json::from_str(&project.read("lekalo/change-history.json")?)?;
    project.contracts.validate("change-history", &history)?;
    assert_eq!(history["records"].as_array().unwrap().len(), 6);
    Ok(json!({"ok":true,"gate":"change-extended","calls":project.calls,"committed":6,"verbs":6}))
}
