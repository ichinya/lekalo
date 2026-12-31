use super::{
    field, fixture, history, load, receipt, run, Project, Reply, Result, CUSTODY, ENTITIES,
    HISTORY, PENDING,
};
use crate::harness::{copy_source, repository, sha256, snapshot_files};
use serde_json::{json, Value};
use std::fs;

const COMMANDS: &str = "lekalo/modules/tasks/commands.yaml";
const COMMAND: &str = "schema_version: \"0.2.16\"\ndefinitions:\n  - id: tasks.act\n    kind: command\n    version: 1\n    input:\n      - name: title\n        type: tasks.text\n";

fn canonical(mut document: Value) -> Value {
    document.sort_all_objects();
    document
}

fn rechain(document: &mut Value) {
    let project = document["project"].as_str().unwrap().to_owned();
    let mut previous = sha256("");
    let rows = document["records"].as_array_mut().unwrap();
    for row in rows.iter_mut() {
        let mut projection = row["receipt"].clone();
        projection["history"]
            .as_object_mut()
            .unwrap()
            .shift_remove("recordDigest");
        let intent = row["intentDigest"].as_str().unwrap();
        previous = sha256(format!(
            "{previous}\x1f{project}\x1f{intent}\x1f{}",
            canonical(projection)
        ));
        row["receipt"]["history"]["recordDigest"] = json!(previous);
    }
    document["tip"] = json!({"sequence": rows.len(), "recordDigest": previous});
}

fn batch(project: &mut Project, operations: Value, key: &str) -> Result<Reply> {
    let document =
        json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations});
    project.write_json("batch.json", &document)?;
    super::request(project, "batch.json", key)
}

fn init(project: &mut Project, bytes: impl AsRef<[u8]>) -> Result<Reply> {
    run(
        project,
        &[
            "change",
            "custody-init",
            "--project",
            ".",
            "--expect-history",
            &sha256(bytes),
            "--json",
        ],
    )
}

fn noop() -> Value {
    json!({
        "operation": "operation-input:set", "operationTarget": "tasks.act",
        "definition": {"input": [{"name": "title", "type": {"ref": "tasks.text"}}]},
    })
}

fn add(name: &str) -> Value {
    json!({
        "operation": "entity-field:add", "entity": "tasks.task",
        "field": {"name": name, "type": {"ref": "tasks.text"}},
    })
}

pub fn edited_history() -> Result<(usize, Value)> {
    let mut project = fixture()?;
    field(&mut project, "priority", "r10-custody")?.expect(0);
    let genuine = history(&project)?;
    field(&mut project, "escalation", "r10-successor")?.expect(0);
    let successor = history(&project)?;
    let mut truncated = successor.clone();
    truncated["records"].as_array_mut().unwrap().pop();
    truncated["nextSequence"] = json!(2);
    project.write_json(HISTORY, &truncated)?;
    for key in ["r10-custody", "r10-successor"] {
        let failed = receipt(&mut project, key)?;
        failed.expect(1);
        failed.reason("change.history-invalid");
    }
    let mut calls = project.calls;
    for edit in [
        "current-digest",
        "different-file",
        "empty-files",
        "fake-no-op",
        "later-successor",
    ] {
        let mut project = fixture()?;
        let source = fs::read(project.path(ENTITIES))?;
        let mut forged = if edit == "later-successor" {
            successor.clone()
        } else {
            genuine.clone()
        };
        match edit {
            "current-digest" => {
                let file = &mut forged["records"][0]["receipt"]["files"][0];
                file["afterDigest"] = json!(sha256(&source));
                file["beforeDigest"] = json!(sha256("invented preimage"));
            }
            "different-file" => {
                let path = "lekalo/project.yaml";
                forged["records"][0]["files"] = json!([path]);
                let file = &mut forged["records"][0]["receipt"]["files"][0];
                file["path"] = json!(path);
                file["afterDigest"] = json!(sha256(fs::read(project.path(path))?));
            }
            "later-successor" => {
                forged["records"][1]["receipt"]["files"][0]["afterDigest"] = json!(sha256(&source));
            }
            "empty-files" | "fake-no-op" => {
                let record = &mut forged["records"][0];
                record["files"] = json!([]);
                record["receipt"]["files"] = json!([]);
                if edit == "fake-no-op" {
                    record["receipt"]["state"] = json!("no-op");
                }
            }
            _ => unreachable!(),
        }
        rechain(&mut forged);
        if edit != "empty-files" {
            project.contracts.validate("change-history", &forged)?;
        }
        project.write_json(HISTORY, &forged)?;
        let result = field(&mut project, "priority", "r10-custody")?;
        result.expect(1);
        result.reason("change.history-invalid");
        assert_eq!(fs::read(project.path(ENTITIES))?, source, "{edit}");
        calls += project.calls;
    }
    Ok((calls, genuine))
}

pub fn live_audit() -> Result<(usize, Value, Value)> {
    let mut project = fixture()?;
    project.write(COMMANDS, COMMAND)?;
    let commit = batch(&mut project, json!([noop()]), "noop-key")?;
    commit.expect(0);
    assert_eq!(commit.json["state"], "no-op");
    assert_eq!(commit.json["operations"].as_array().unwrap().len(), 1);
    project.contracts.validate("change-receipt", &commit.json)?;
    let unchanged = history(&project)?;
    project.contracts.validate("change-history", &unchanged)?;
    assert_eq!(
        unchanged["records"][0]["operations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        unchanged["records"][0]["receipt"]["operations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let replay = batch(&mut project, json!([noop()]), "noop-key")?;
    replay.expect(0);
    assert_eq!(replay.json["state"], "replayed");
    assert_eq!(replay.json["operations"].as_array().unwrap().len(), 1);
    project.contracts.validate("change-receipt", &replay.json)?;
    let actions = [noop(), add("mixed"), noop()];
    let commit = batch(&mut project, json!(actions), "mixed-key")?;
    commit.expect(0);
    assert_eq!(commit.json["state"], "committed");
    let mixed = history(&project)?;
    project.contracts.validate("change-history", &mixed)?;
    let expected: Vec<_> = actions.iter().map(|action| &action["operation"]).collect();
    let actual: Vec<_> = commit.json["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["operation"])
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(mixed["records"][1]["operations"], json!(expected));
    assert_eq!(project.read(COMMANDS)?, COMMAND);
    Ok((project.calls, unchanged, mixed))
}

fn assert_no_publication(project: &Project) {
    assert!(!project.path(PENDING).exists());
    assert!(!project.path(".lekalo/cache/change").exists());
}

pub fn legacy_history() -> Result<usize> {
    let bytes = fs::read(repository().join("tests/fixtures/change/legacy/r10-no-op-history.json"))?;
    let digest = sha256(&bytes);
    assert_eq!(
        digest,
        "sha256:7642c43decb40d5275b4727ab8defb76bafb3e71eda404c5608cbb411d4786a9"
    );
    let legacy: Value = serde_json::from_slice(&bytes)?;
    let mut calls = 0;
    for pin_version in [None, Some(1), Some(2)] {
        let mut project = fixture()?;
        let errors = project
            .contracts
            .rejection_details("change-history", &legacy)?;
        for path in ["/records/0/operations", "/records/0/receipt/operations"] {
            assert!(
                errors["errors"].as_array().unwrap().iter().any(|error| {
                    error["instanceLocation"] == path
                        && error["keywordLocation"]
                            .as_str()
                            .is_some_and(|location| location.ends_with("/minItems"))
                }),
                "{path}: {errors}"
            );
        }
        project.write(COMMANDS, COMMAND)?;
        project.write(HISTORY, &bytes)?;
        let mut original_pin = None;
        if let Some(version) = pin_version {
            fs::create_dir_all(project.path(".lekalo"))?;
            let mut pin = json!({
                "schemaVersion": format!("lekalo/change-history-pin/{version}"), "project": "tasks",
                "recordCount": 1, "tipDigest": legacy["tip"]["recordDigest"], "historyDigest": digest,
            });
            if version == 2 {
                pin["firstLocalSequence"] = json!(2);
            }
            let wire = serde_json::to_vec(&pin)?;
            project.write(CUSTODY, &wire)?;
            original_pin = Some(wire);
        }
        let before = snapshot_files(&project.path("lekalo"))?;
        let unchanged = |project: &Project| -> Result<()> {
            assert_eq!(snapshot_files(&project.path("lekalo"))?, before);
            if let Some(expected) = &original_pin {
                assert_eq!(&fs::read(project.path(CUSTODY))?, expected);
            } else {
                assert!(!project.path(CUSTODY).exists());
            }
            assert_no_publication(project);
            Ok(())
        };
        let refused = |project: &Project, result: Reply| -> Result<()> {
            result.expect(1);
            result.reason("change.history-invalid");
            assert_eq!(result.json["status"], "invalid");
            assert_eq!(
                result.json["diagnostics"][0]["data"]["detail"],
                "history-schema"
            );
            unchanged(project)
        };
        let response = init(&mut project, &bytes)?;
        refused(&project, response)?;
        let response = field(&mut project, "priority", "after-r10-upgrade")?;
        refused(&project, response)?;
        for key in ["after-r10-noop", "base-noop"] {
            let response = batch(&mut project, json!([noop()]), key)?;
            refused(&project, response)?;
        }
        let response = receipt(&mut project, "base-noop")?;
        refused(&project, response)?;
        load(&mut project)?.expect(0);
        unchanged(&project)?;
        calls += project.calls;
    }
    Ok(calls)
}

pub fn malformed_prefix(mixed: &Value) -> Result<usize> {
    let mut calls = 0;
    for edit in [
        "foreign-member",
        "foreign-family",
        "malformed-operation",
        "missing-status",
        "over-count",
        "non-object",
    ] {
        let mut project = fixture()?;
        let mut document = mixed.clone();
        let record = &mut document["records"][1];
        match edit {
            "foreign-member" => record["receipt"]["operations"][0]["foreign"] = json!(true),
            "foreign-family" => {
                record["receipt"]["operations"][0]["subjectFamily"] = json!("foreign")
            }
            "malformed-operation" => {
                record["receipt"]["operations"][0]["operation"] = json!("foreign");
                record["operations"][0] = json!("foreign");
            }
            "missing-status" => {
                record["receipt"]["operations"][0]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("status");
            }
            "over-count" => {
                let row = record["receipt"]["operations"][0].clone();
                record["operations"] = json!(vec![row["operation"].clone(); 101]);
                record["receipt"]["operations"] = json!(vec![row; 101]);
            }
            "non-object" => {
                record["receipt"]["operations"][0] =
                    record["receipt"]["operations"][0]["operation"].clone()
            }
            _ => unreachable!(),
        }
        rechain(&mut document);
        project.contracts.rejects("change-history", &document);
        let wire = serde_json::to_vec(&document)?;
        project.write(HISTORY, &wire)?;
        let before = snapshot_files(&project.path("lekalo"))?;
        for blocked in [
            init(&mut project, &wire)?,
            field(&mut project, "priority", "schema-invalid-prefix")?,
        ] {
            blocked.expect(1);
            blocked.reason("change.history-invalid");
            assert_eq!(snapshot_files(&project.path("lekalo"))?, before, "{edit}");
            assert!(!project.path(CUSTODY).exists());
            assert_no_publication(&project);
        }
        calls += project.calls;
    }
    Ok(calls)
}

pub fn history_capacity(prior: &Value) -> Result<usize> {
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    let mut project = fixture()?;
    project.write(COMMANDS, COMMAND)?;
    let mut boundary = prior.clone();
    boundary["records"] = json!([]);
    boundary["nextSequence"] = json!(1);
    let mut estimated = serde_json::to_vec_pretty(&canonical(boundary.clone()))?.len();
    let rows = boundary["records"].as_array_mut().unwrap();
    for index in 1..=4096 {
        let mut record = prior["records"][0].clone();
        record["sequence"] = json!(index);
        let key = json!(sha256(format!("boundary-{index}")));
        record["keyDigest"] = key.clone();
        record["receipt"]["keyDigest"] = key;
        record["receipt"]["history"]["sequence"] = json!(index);
        record["receipt"]["transaction"]["id"] = json!(format!("change-aabbccdd-{index}"));
        let row = serde_json::to_string_pretty(&canonical(record.clone()))?;
        let bytes = row.len() + row.lines().count() * 4 + 2;
        if estimated + bytes > MAX_BYTES - 1024 {
            break;
        }
        estimated += bytes;
        rows.push(record);
    }
    boundary["nextSequence"] = json!(rows.len() + 1);
    rechain(&mut boundary);
    let boundary_bytes = serde_json::to_vec_pretty(&canonical(boundary.clone()))?;
    assert!(
        (MAX_BYTES - 4096..=MAX_BYTES).contains(&boundary_bytes.len()),
        "capacity fixture size"
    );
    project.contracts.validate("change-history", &boundary)?;
    fs::create_dir_all(project.path(".lekalo"))?;
    project.write(HISTORY, &boundary_bytes)?;
    project.write_json(CUSTODY, &json!({
        "schemaVersion": "lekalo/change-history-pin/1", "project": boundary["project"],
        "recordCount": boundary["records"].as_array().unwrap().len(), "tipDigest": boundary["tip"]["recordDigest"],
        "historyDigest": sha256(&boundary_bytes),
    }))?;
    receipt(&mut project, "boundary-1")?.expect(0);
    let before = fs::read(project.path(ENTITIES))?;
    let pin = fs::read(project.path(CUSTODY))?;
    let operations: Vec<_> = (0..20)
        .map(|index| add(&format!("capacity_{index}")))
        .collect();
    let refused = batch(&mut project, json!(operations), "capacity-crossing")?;
    refused.expect(3);
    refused.reason("change.precondition-failed");
    assert_eq!(
        refused.json["diagnostics"][0]["data"]["detail"],
        "history-byte-limit"
    );
    assert_eq!(fs::read(project.path(ENTITIES))?, before);
    assert_eq!(fs::read(project.path(HISTORY))?, boundary_bytes);
    assert_eq!(fs::read(project.path(CUSTODY))?, pin);
    assert_no_publication(&project);
    receipt(&mut project, "boundary-1")?.expect(0);
    let replay = batch(&mut project, json!([noop()]), "boundary-1")?;
    replay.expect(0);
    assert_eq!(replay.json["state"], "replayed");
    Ok(project.calls)
}

pub fn checkout_epoch(genuine: &Value) -> Result<usize> {
    let mut donor = fixture()?;
    field(&mut donor, "priority", "epoch-old")?.expect(0);
    field(&mut donor, "escalation", "epoch-second")?.expect(0);
    let mut project = fixture()?;
    let canonical = project.path("lekalo");
    fs::remove_dir_all(&canonical)?;
    fs::create_dir(&canonical)?;
    copy_source(&donor.path("lekalo"), &canonical)?;
    let history = fs::read(project.path(HISTORY))?;
    let source = fs::read(project.path(ENTITIES))?;
    field(&mut project, "local_one", "epoch-local")?.expect(1);
    init(&mut project, "stale")?.expect(3);
    assert!(!project.path(CUSTODY).exists());
    let initialized = init(&mut project, &history)?;
    initialized.expect(0);
    project
        .contracts
        .validate("change-receipt", &initialized.json)?;
    assert_eq!(fs::read(project.path(HISTORY))?, history);
    assert_eq!(fs::read(project.path(ENTITIES))?, source);
    for (name, key) in [("local_one", "epoch-local"), ("local_two", "epoch-next")] {
        let local = field(&mut project, name, key)?;
        local.expect(0);
        assert_eq!(local.json["state"], "committed");
        let replay = field(&mut project, name, key)?;
        replay.expect(0);
        assert_eq!(replay.json["state"], "replayed");
        let old = field(&mut project, "priority", "epoch-old")?;
        old.expect(1);
        assert_eq!(
            old.json["diagnostics"][0]["data"]["detail"],
            "commit-custody-epoch"
        );
        let pin: Value = serde_json::from_str(&project.read(CUSTODY)?)?;
        assert_eq!(pin["firstLocalSequence"], 3);
    }
    let pin = fs::read(project.path(CUSTODY))?;
    let updated = fs::read(project.path(HISTORY))?;
    init(&mut project, updated)?.expect(3);
    assert_eq!(fs::read(project.path(CUSTODY))?, pin);
    let old = receipt(&mut project, "epoch-old")?;
    old.expect(0);
    assert_eq!(old.json["state"], "committed");
    let calls = donor.calls + project.calls;

    let mut project = fixture()?;
    let mut document = genuine.clone();
    let file = &mut document["records"][0]["receipt"]["files"][0];
    file["afterDigest"] = json!(sha256(fs::read(project.path(ENTITIES))?));
    file["beforeDigest"] = json!(sha256("invented preimage"));
    rechain(&mut document);
    let wire = serde_json::to_vec(&document)?;
    project.write(HISTORY, &wire)?;
    init(&mut project, &wire)?.expect(0);
    field(&mut project, "unrelated", "graft-local")?.expect(0);
    let before = fs::read(project.path(ENTITIES))?;
    let refused = field(&mut project, "priority", "r10-custody")?;
    refused.expect(1);
    assert_eq!(
        refused.json["diagnostics"][0]["data"]["detail"],
        "commit-custody-epoch"
    );
    assert_eq!(fs::read(project.path(ENTITIES))?, before);
    Ok(calls + project.calls)
}
