use super::{
    file_edit, fixture, load, receipt, recover, request, request_fixture, run, unique_json,
    write_journal, write_line, Project, Result, ENTITIES, HISTORY, SCHEMAS, WRITER_LOCK, ZERO,
};
use crate::harness::{sha256, FIELD_VERTICAL};
use serde_json::json;
use std::fs;

pub fn paths() -> Result<usize> {
    let parent = tempfile::tempdir()?;
    let name = "lekalo-escape-sibling.txt";
    let sibling = parent.path().join(name);
    let absolute = parent.path().join("absolute.txt");
    let mut calls = 0;
    for (id, path, outside) in [
        ("change-gateesc01", format!("../{name}"), sibling),
        (
            "change-gateabs01",
            absolute.to_str().unwrap().to_owned(),
            absolute,
        ),
    ] {
        let mut project =
            Project::fixture_under(FIELD_VERTICAL, SCHEMAS, "path-probe-", parent.path())?;
        assert!(!outside.exists());
        let dir = write_journal(
            &project,
            id,
            json!([file_edit(&path, ZERO, ZERO, false)]),
            "replacing",
            ZERO,
            true,
        )?;
        recover(&mut project, id)?.refused();
        assert!(!outside.exists(), "recovery created an outside file");
        assert!(project.path(&format!("{dir}/journal.json")).is_file());
        calls += project.calls;
    }
    Ok(calls)
}

pub fn backups_and_lock() -> Result<usize> {
    let mut project = fixture()?;
    let ones = format!("sha256:{}", "1".repeat(64));
    let dir = write_journal(
        &project,
        "change-gatecor01",
        json!([file_edit(ENTITIES, &ones, ZERO, false)]),
        "replacing",
        ZERO,
        true,
    )?;
    fs::create_dir(project.path(&format!("{dir}/backups")))?;
    project.write(
        &format!("{dir}/backups/0"),
        "GARBAGE-CORRUPTED-BYTES-NOT-YAML\n",
    )?;
    let before = fs::read(project.path(ENTITIES))?;
    recover(&mut project, "change-gatecor01")?.refused();
    assert!(project.path(&format!("{dir}/journal.json")).is_file());
    let blocked = load(&mut project)?;
    blocked.expect(3);
    blocked.reason("change.recovery-required");
    assert_eq!(fs::read(project.path(ENTITIES))?, before);
    let mut calls = project.calls;

    let mut project = fixture()?;
    let dir = write_journal(
        &project,
        "change-gatest01",
        json!([]),
        "replacing",
        ZERO,
        true,
    )?;
    project.write(WRITER_LOCK, "held-by-a-dead-process\n")?;
    write_line(
        &project,
        ".lekalo/cache/change/writer.lock.json",
        &json!({
            "pid": 999999999, "boot": "not-this-boot",
        }),
    )?;
    recover(&mut project, "change-gatest01")?.expect(0);
    assert!(project.path(WRITER_LOCK).is_file());
    assert!(!project.path(&format!("{dir}/journal.json")).exists());
    load(&mut project)?.expect(0);
    calls += project.calls;

    let mut project = fixture()?;
    let before = fs::read(project.path(ENTITIES))?;
    let dir = write_journal(
        &project,
        "change-gatestg1",
        json!([file_edit(ENTITIES, ZERO, &ones, false)]),
        "staging",
        ZERO,
        true,
    )?;
    let staging = recover(&mut project, "change-gatestg1")?;
    staging.expect(0);
    assert_eq!(staging.json["state"], "rolled-back");
    assert!(staging.json["files"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(project.path(ENTITIES))?, before);
    assert!(!project.path(&dir).exists());
    Ok(calls + project.calls)
}

pub fn provenance() -> Result<usize> {
    let mut project = fixture()?;
    let sentinel = "UNRELATED-SENTINEL.txt";
    project.write(sentinel, "UNRELATED\n")?;
    let twos = format!("sha256:{}", "2".repeat(64));
    let dir = write_journal(
        &project,
        "change-gateforg1",
        json!([file_edit(sentinel, ZERO, &twos, true)]),
        "replacing",
        ZERO,
        true,
    )?;
    recover(&mut project, "change-gateforg1")?.refused();
    assert!(project.path(sentinel).is_file());
    assert!(project.path(&format!("{dir}/journal.json")).is_file());
    let calls = project.calls;

    let mut project = fixture()?;
    let original = fs::read(project.path(ENTITIES))?;
    let alternate = [original.as_slice(), b"# ATTACKER-CONTROLLED LINE\n"].concat();
    let original_digest = sha256(&original);
    let dir = write_journal(
        &project,
        "change-gateprov1",
        json!([file_edit(
            ENTITIES,
            &sha256(&alternate),
            &original_digest,
            false
        )]),
        "replacing",
        ZERO,
        false,
    )?;
    fs::create_dir(project.path(&format!("{dir}/backups")))?;
    project.write(&format!("{dir}/backups/0"), alternate)?;
    let denied = recover(&mut project, "change-gateprov1")?;
    denied.refused();
    denied.reason("change.commit-failed");
    assert_eq!(fs::read(project.path(ENTITIES))?, original);
    assert!(project.path(&format!("{dir}/journal.json")).is_file());

    let dir = write_journal(
        &project,
        "change-gateprov2",
        json!([file_edit(ENTITIES, ZERO, &original_digest, true)]),
        "replacing",
        ZERO,
        false,
    )?;
    recover(&mut project, "change-gateprov2")?.refused();
    assert!(project.path(ENTITIES).is_file());
    assert!(project.path(&format!("{dir}/journal.json")).is_file());
    load(&mut project)?.expect(3);
    Ok(calls + project.calls)
}

pub fn forged_history() -> Result<usize> {
    let mut project = fixture()?;
    let key = "sha256:426fcff9463b3f01eb47cc6e5f40b36d473534083837305a5500634e1a624ca7";
    let document = json!({
        "schemaVersion": "lekalo/change-history/v0.8.0",
        "identity": "dev.lekalo.change-history@0.8.0", "project": "tasks", "nextSequence": 2,
        "records": [{
            "sequence": 1, "keyDigest": key, "requestDigest": ZERO, "planId": ZERO,
            "operations": ["entity-field:add"], "files": [ENTITIES],
            "receipt": {
                "status": "valid", "schemaVersion": "lekalo/change-receipt/v0.8.0",
                "identity": "dev.lekalo.change-receipt@0.8.0", "state": "committed",
                "planId": ZERO, "requestDigest": ZERO, "keyDigest": key,
                "operations": [{"operation": "entity-field:add", "subject": "tasks.task",
                    "subjectFamily": "entity", "status": "resolved"}],
                "files": [{"path": ENTITIES, "beforeDigest": ZERO, "afterDigest": ZERO, "outcome": "replaced"}],
                "history": {"sequence": 1, "recordDigest": ZERO},
                "transaction": {"id": "change-gateforge01", "state": "committed"},
                "diagnosticIds": [], "replayed": false,
            },
        }],
    });
    write_line(&project, HISTORY, &document)?;
    let file = request_fixture(&project, "gate-forged-request.json", false)?;
    let refusal = request(&mut project, &file, "gate-forged-v1")?;
    refusal.expect(1);
    refusal.reason("change.history-invalid");
    Ok(project.calls)
}

pub fn rollback() -> Result<usize> {
    let mut project = fixture()?;
    let file = request_fixture(&project, "gate-flow-request.json", true)?;
    let applied = request(&mut project, &file, "gate-flow-v1")?;
    applied.expect(0);
    unique_json::parse(&applied.stdout)?;
    project
        .contracts
        .validate("change-receipt", &applied.json)?;
    let history = unique_json::parse(&project.read(HISTORY)?)?;
    project.contracts.validate("change-history", &history)?;

    const ID: &str = "change-gateflow1";
    let current = fs::read(project.path(ENTITIES))?;
    let files = &applied.json["files"][0];
    let edits = json!([file_edit(
        ENTITIES,
        files["afterDigest"].as_str().unwrap(),
        files["beforeDigest"].as_str().unwrap(),
        false
    )]);
    let dir = write_journal(
        &project,
        ID,
        edits,
        "replacing",
        applied.json["planId"].as_str().unwrap(),
        true,
    )?;
    fs::create_dir(project.path(&format!("{dir}/backups")))?;
    project.write(&format!("{dir}/backups/0"), &current)?;
    load(&mut project)?.expect(3);
    let blocked = run(&mut project, &["cache", "clear", "--yes", "--json"])?;
    blocked.expect(3);
    blocked.reason("change.recovery-required");
    assert!(project.path(&format!("{dir}/journal.json")).is_file());
    assert!(project.path(&format!("{dir}/backups/0")).is_file());
    load(&mut project)?.expect(3);
    let blocked = receipt(&mut project, "gate-flow-v1")?;
    blocked.expect(3);
    blocked.reason("change.recovery-required");
    let recovered = recover(&mut project, ID)?;
    recovered.expect(0);
    unique_json::parse(&recovered.stdout)?;
    assert_eq!(recovered.json["state"], "rolled-back");
    assert_eq!(recovered.json["transaction"]["state"], "rolled-back");
    assert_eq!(recovered.json["status"], "valid");
    assert!(recovered.json.get("change").is_none());
    project
        .contracts
        .validate("change-receipt", &recovered.json)?;
    assert_eq!(fs::read(project.path(ENTITIES))?, current);
    load(&mut project)?.expect(0);
    fs::create_dir_all(project.path(".lekalo/cache/change/leftover-tx/backups"))?;
    let residue = ".lekalo/cache/change/leftover-tx/backups/0";
    project.write(residue, "recovered-transaction residue\n")?;
    run(&mut project, &["cache", "clear", "--yes", "--json"])?.expect(0);
    assert!(project.path(residue).is_file());
    Ok(project.calls)
}
