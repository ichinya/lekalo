use crate::{
    harness::{check_status, read_json, Project, Result},
    CHANGE_HISTORY_WIRE, ENTITIES, HISTORY,
};
use serde_json::{json, Value};
use std::fs;

fn invoke(project: &mut Project, command: &[&str], flags: &[&str], expected: i32) -> Result<Value> {
    let args = [command, &["--project", "."], flags, &["--json"]].concat();
    let output = project.invoke("", &args)?;
    check_status(&output, &args, expected)?;
    let stdout = std::str::from_utf8(&output.stdout)?;
    let wire = if stdout.trim().is_empty() {
        std::str::from_utf8(&output.stderr)?
    } else {
        stdout
    };
    Ok(serde_json::from_str(wire)?)
}

fn change(project: &mut Project, verb: &str, flags: &[&str], expected: i32) -> Result<Value> {
    invoke(project, &["change", verb], flags, expected)
}

fn request(project: &mut Project, path: &str, flags: &[&str], expected: i32) -> Result<Value> {
    let args = [&["--request", path][..], flags].concat();
    change(project, "request", &args, expected)
}

fn write_document(project: &Project, name: &str, document: &Value, pretty: bool) -> Result<String> {
    let path = project.path(name);
    let json = if pretty {
        serde_json::to_string_pretty(document)?
    } else {
        serde_json::to_string(document)?
    };
    project.write(name, json + "\n")?;
    Ok(path
        .to_str()
        .ok_or("Project fixture path must be UTF-8")?
        .to_owned())
}

fn reason(response: &Value, id: &str) {
    assert!(
        response["reasonCodes"]
            .as_array()
            .is_some_and(|codes| codes.iter().any(|code| code == id)),
        "{id}: {response}"
    );
}

fn assert_golden(actual: &Value, expected: &Value, members: &[&str]) {
    for member in members {
        assert_eq!(
            actual[member].to_string(),
            expected[member].to_string(),
            "{member} golden drift"
        );
    }
}

fn sugar(project: &mut Project, preview: &Value, before: &str) -> Result<()> {
    let field = [
        "--entity",
        "tasks.task",
        "--name",
        "priority",
        "--type",
        "tasks.priority",
    ];
    let hinted = change(
        project,
        "entity-field:add",
        &[field.as_slice(), &["--dry-run"]].concat(),
        0,
    )?;
    assert_eq!(hinted["planId"], preview["planId"]);
    assert_eq!(hinted["requestDigest"], preview["requestDigest"]);
    project.contracts.validate("change-plan", &hinted)?;
    let wrong = format!("sha256:{}", "0".repeat(64));
    let apply = [
        field.as_slice(),
        &[
            "--apply",
            "--idempotency-key",
            "gate-expect-plan-01",
            "--expect-plan",
            &wrong,
        ],
    ]
    .concat();
    reason(
        &change(project, "entity-field:add", &apply, 3)?,
        "change.precondition-failed",
    );
    let case = change(
        project,
        "enum-case:change",
        &[
            "--enum",
            "tasks.priority",
            "--name",
            "low",
            "--description",
            "Lowest tier",
            "--dry-run",
        ],
        0,
    )?;
    project.contracts.validate("change-plan", &case)?;
    assert_eq!(case["semanticDiff"]["equal"], true);
    assert_eq!(case["fileEdits"].as_array().unwrap().len(), 1);
    assert!(case["fileDiff"][0]["after"]
        .as_str()
        .unwrap()
        .contains("      - value: low\n        description: \"Lowest tier\"\n"));
    assert_eq!(project.read(ENTITIES)?, before);
    let input = r#"[{"name":"id","type":{"ref":"tasks.text"},"required":true}]"#;
    let definition = change(
        project,
        "definition:add",
        &[
            "--kind",
            "command",
            "--module",
            "tasks",
            "--name",
            "complete",
            "--input-json",
            input,
            "--dry-run",
        ],
        0,
    )?;
    project.contracts.validate("change-plan", &definition)?;
    let emission = change(
        project,
        "command-effect:add",
        &[
            "--command",
            "tasks.complete",
            "--emit",
            "tasks.event.completed",
            "--dry-run",
        ],
        4,
    )?;
    reason(&emission, "change.operation-unsupported");
    let request = change(
        project,
        "operation-input:set",
        &[
            "--operation",
            "tasks.complete",
            "--input-json",
            input,
            "--dry-run",
        ],
        1,
    )?;
    reason(&request, "change.subject-conflict");
    let request = change(
        project,
        "operation-output:set",
        &[
            "--operation",
            "tasks.task",
            "--type",
            "list<tasks.task>",
            "--dry-run",
        ],
        1,
    )?;
    reason(&request, "change.subject-conflict");
    assert_eq!(project.read(ENTITIES)?, before);
    Ok(())
}

fn apply_and_replay(project: &mut Project, path: &str) -> Result<()> {
    let golden_receipt = read_json("tests/fixtures/change/golden/receipt-committed.json")?;
    let golden_history = read_json("tests/fixtures/change/golden/change-history.json")?;
    let apply = ["--apply", "--idempotency-key", "task-priority-v1"];
    let applied = request(project, path, &apply, 0)?;
    assert_eq!(applied["state"], "committed");
    assert_golden(
        &applied,
        &golden_receipt,
        &[
            "state",
            "requestDigest",
            "keyDigest",
            "operations",
            "files",
            "history",
            "transaction",
        ],
    );
    project.contracts.validate("change-receipt", &applied)?;
    let history: Value = serde_json::from_str(&project.read(HISTORY)?)?;
    project.contracts.validate("change-history", &history)?;
    assert_eq!(history.to_string(), golden_history.to_string());
    assert!(project.read(ENTITIES)?.contains("- name: \"priority\""));
    let replayed = request(project, path, &apply, 0)?;
    assert_eq!(replayed["state"], "replayed");
    assert_eq!(replayed["planId"], applied["planId"]);
    let history: Value = serde_json::from_str(&project.read(HISTORY)?)?;
    assert_eq!(history["records"].as_array().unwrap().len(), 1);

    let conflict = write_document(
        project,
        "gate-conflict.json",
        &json!({
            "schemaVersion": "lekalo/change-request/v0.8.0",
            "operations": [{"operation": "enum-case:add", "enum": "tasks.priority", "case": {"name": "blocked"}}],
        }),
        false,
    )?;
    reason(
        &request(project, &conflict, &apply, 3)?,
        "change.idempotency-conflict",
    );
    let receipt = change(
        project,
        "receipt",
        &["--idempotency-key", "task-priority-v1"],
        0,
    )?;
    assert_eq!(receipt["state"], "committed");
    assert_eq!(receipt["planId"], applied["planId"]);
    Ok(())
}

fn breaking(project: &mut Project) -> Result<()> {
    let removal = write_document(
        project,
        "gate-removal.json",
        &json!({
            "schemaVersion": "lekalo/change-request/v0.8.0",
            "operations": [{"operation": "entity-field:remove", "entity": "tasks.task", "name": "priority"}],
        }),
        false,
    )?;
    let apply = ["--apply", "--idempotency-key", "gate-remove-v1"];
    reason(
        &request(project, &removal, &apply, 3)?,
        "change.compatibility-denied",
    );
    request(
        project,
        &removal,
        &[
            "--apply",
            "--idempotency-key",
            "gate-remove-v2",
            "--allow-breaking",
        ],
        3,
    )?;
    let evidence = format!("sha256:{}", "a".repeat(64));
    let policy = write_document(
        project,
        "gate-evidence-policy.json",
        &json!({
            "schemaVersion": "lekalo/change-policy/v0.8.0",
            "identity": "dev.lekalo.change-policy@0.8.0",
            "allowBreakingClasses": ["data-loss-risk", "source-breaking"],
            "evidence": {"migrationPlanDigest": evidence},
        }),
        false,
    )?;
    let approved = request(
        project,
        &removal,
        &[apply.as_slice(), &["--policy", &policy]].concat(),
        0,
    )?;
    assert_eq!(approved["state"], "committed");
    assert_eq!(approved["policy"]["evidence"], evidence);
    assert!(!project.read(ENTITIES)?.contains("- name: \"priority\""));
    Ok(())
}

fn refusing_and_recovering(project: &mut Project) -> Result<()> {
    let unsupported = write_document(
        project,
        "gate-unsupported.json",
        &json!({
            "schemaVersion": "lekalo/change-request/v0.8.0",
            "operations": [{"operation": "ownership:set", "subject": "tasks.task", "mode": "observed",
                "evidence": {"ownershipDigest": format!("sha256:{}", "0".repeat(64))}}],
        }),
        false,
    )?;
    reason(
        &request(project, &unsupported, &["--dry-run"], 4)?,
        "change.operation-unsupported",
    );
    let wrong = write_document(
        project,
        "gate-version.json",
        &json!({
            "schemaVersion": "lekalo/change-request/v0.6.4", "operations": [],
        }),
        false,
    )?;
    request(project, &wrong, &["--dry-run"], 5)?;

    const ID: &str = "change-gatecafe-1";
    let dir = format!(".lekalo/cache/change/{ID}");
    fs::create_dir_all(project.path(&dir))?;
    let journal = json!({
        "schemaVersion": "lekalo/change-journal/1", "transaction": ID,
        "planId": format!("sha256:{}", "0".repeat(64)), "state": "staging", "files": [], "history": false,
    });
    write_document(project, &format!("{dir}/journal.json"), &journal, false)?;
    let mut record = journal;
    record
        .as_object_mut()
        .unwrap()
        .shift_remove("schemaVersion");
    write_document(
        project,
        ".lekalo/pending-transactions.json",
        &json!({
            "schemaVersion": "lekalo/change-pending/1", "records": [record],
        }),
        false,
    )?;
    reason(
        &invoke(project, &["load"], &[], 3)?,
        "change.recovery-required",
    );
    change(project, "recover", &["--transaction", ID], 0)?;
    assert_eq!(invoke(project, &["load"], &[], 0)?["status"], "valid");
    Ok(())
}

#[cfg(windows)]
fn link_custody(project: &mut Project, path: &str) -> Result<&'static str> {
    use std::os::windows::fs::symlink_file;
    use std::process::Command;

    let outside = tempfile::tempdir()?;
    let victim = outside.path().join("victim.yaml");
    fs::write(&victim, b"untouched: true\n")?;
    let module = project.path("lekalo/modules/tasks");
    let original = project.path("lekalo/modules/tasks.real");
    fs::rename(&module, &original)?;
    let junction = Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(module.components().collect::<std::path::PathBuf>())
        .arg(outside.path())
        .output()?;
    assert!(junction.status.success(), "mklink: {junction:?}");
    let outcome = project.invoke(
        "",
        &[
            "change",
            "request",
            "--project",
            ".",
            "--request",
            path,
            "--apply",
            "--idempotency-key",
            "gate-junction-ok",
            "--json",
        ],
    );
    fs::remove_dir(&module)?;
    fs::rename(&original, &module)?;
    let outcome = outcome?;
    assert!(!outcome.status.success(), "junction apply accepted");
    let stdout = std::str::from_utf8(&outcome.stdout)?;
    let stderr = std::str::from_utf8(&outcome.stderr)?;
    let parsed = serde_json::from_str::<Value>(if stdout.trim().is_empty() {
        stderr
    } else {
        stdout
    })
    .ok();
    let reasons = parsed.as_ref().and_then(|doc| doc.get("reasonCodes"));
    let wire = format!("{stdout}{stderr}");
    assert!(
        wire.contains("structure.path-link") || reasons.is_none(),
        "{wire}"
    );
    assert_eq!(fs::read(victim)?, b"untouched: true\n");

    let history = project.path(HISTORY);
    if history.exists() {
        fs::remove_file(&history)?;
    }
    let foreign = outside.path().join("foreign-ledger.json");
    fs::write(&foreign, b"{}\n")?;
    let linked = symlink_file(&foreign, &history).is_ok();
    let outcome = project.invoke(
        "",
        &[
            "change",
            "receipt",
            "--project",
            ".",
            "--idempotency-key",
            "gate-never-key",
            "--json",
        ],
    )?;
    assert!(!outcome.status.success(), "symlinked ledger accepted");
    assert_eq!(fs::read(foreign)?, b"{}\n");
    if linked {
        fs::remove_file(history)?;
        Ok("windows-junction-custody")
    } else {
        Ok("windows-junction-custody (symlink leg skipped: no privilege)")
    }
}

#[cfg(not(windows))]
fn link_custody(_: &mut Project, _: &str) -> Result<&'static str> {
    eprintln!(
        "{}",
        json!({"warning": "junction-leg-skipped", "detail": "posix host has no junctions"})
    );
    Ok("windows-junction-custody-skipped (posix host)")
}

pub fn verify() -> Result<Value> {
    let mut project = Project::field_vertical(CHANGE_HISTORY_WIRE, false)?;
    let document = read_json("tests/fixtures/change/golden/request-add-field.json")?;
    project.contracts.validate("change-request", &document)?;
    let path = write_document(&project, "gate-request.json", &document, true)?;
    let before = project.read(ENTITIES)?;
    let preview = request(&mut project, &path, &["--dry-run"], 0)?;
    let golden_plan = read_json("tests/fixtures/change/golden/plan-preview.json")?;
    assert_eq!(preview["status"], "valid");
    assert_golden(
        &preview,
        &golden_plan,
        &[
            "planId",
            "requestDigest",
            "catalogDigest",
            "policyDigest",
            "fileEdits",
            "fileDiff",
            "semanticDiff",
            "impact",
            "generation",
            "breakingClasses",
            "complete",
        ],
    );
    project.contracts.validate("change-plan", &preview)?;
    assert!(!project.path(HISTORY).exists());
    assert!(!project.path(".lekalo").exists());
    assert_eq!(project.read(ENTITIES)?, before);
    sugar(&mut project, &preview, &before)?;
    apply_and_replay(&mut project, &path)?;
    breaking(&mut project)?;
    refusing_and_recovering(&mut project)?;
    let link_flow = link_custody(&mut project, &path)?;
    Ok(json!({
        "ok": true, "gate": "test-change-cli.mjs", "steps": project.calls,
        "flows": ["preview-golden", "sugar-parity", "apply-golden", "replay", "conflict",
            "receipt", "breaking", "exits", "recovery", link_flow],
    }))
}
