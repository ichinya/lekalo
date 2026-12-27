use super::{
    field, fixture, recover, request, request_fixture, run, write_journal, Project, Reply, Result,
    CUSTODY, ENTITIES, WRITER_LOCK, ZERO,
};
use crate::harness::sha256;
use serde_json::json;
use std::fs;

pub fn siblings() -> Result<usize> {
    let mut project = fixture()?;
    write_journal(
        &project,
        "change-gateser01",
        json!([]),
        "replacing",
        ZERO,
        true,
    )?;
    run(
        &mut project,
        &["migrate", "--project", ".", "--to", "0.7.0", "--json"],
    )?
    .refused();
    run(&mut project, &["format", "--project", ".", "--json"])?.refused();
    let file = request_fixture(&project, "serialize-request.json", false)?;
    let blocked = request(&mut project, &file, "gate-serialize-01")?;
    blocked.expect(3);
    blocked.reason("change.recovery-required");
    let before = fs::read(project.path(ENTITIES))?;
    write_journal(
        &project,
        "change-gateser02",
        json!([]),
        "replacing",
        ZERO,
        false,
    )?;
    recover(&mut project, "change-gateser02")?.refused();
    assert_eq!(fs::read(project.path(ENTITIES))?, before);
    let calls = project.calls;

    let mut project = fixture()?;
    let plan = format!("sha256:{}{}", "a".repeat(32), "b".repeat(32));
    let home = format!(
        ".lekalo/import/adoption/recovery/{}/{}",
        "a".repeat(32),
        "b".repeat(32)
    );
    fs::create_dir_all(project.path(&home))?;
    let journal = format!("{home}/journal.json");
    project.write(&journal, serde_json::to_string_pretty(&json!({
        "schema_version": "lekalo/adoption-journal/v0.8.0", "plan": plan, "phase": "apply", "steps": [],
    }))?)?;
    let file = request_fixture(&project, "adoptbarrier-request.json", false)?;
    let blocked = request(&mut project, &file, "gate-adoptbar-01")?;
    blocked.expect(3);
    blocked.reason("change.precondition-failed");
    let rollback = run(
        &mut project,
        &[
            "migrate",
            "--project",
            ".",
            "--rollback",
            &"e".repeat(64),
            "--json",
        ],
    )?;
    rollback.expect(1);
    rollback.reason("versioning.migration-in-progress");
    let format = run(&mut project, &["format", "--project", ".", "--json"])?;
    format.expect(3);
    format.reason("format.locked");
    run(
        &mut project,
        &[
            "adoption",
            "recovery",
            "--digest",
            &plan,
            "--project",
            ".",
            "--json",
        ],
    )?
    .expect(0);
    fs::remove_file(project.path(&journal))?;
    request(&mut project, &file, "gate-adoptbar-02")?.expect(0);
    Ok(calls + project.calls)
}

fn restore(project: &mut Project, plan: &str) -> Result<Reply> {
    run(
        project,
        &[
            "adoption",
            "recovery",
            "--project",
            ".",
            "--digest",
            plan,
            "--restore",
            "--json",
        ],
    )
}

#[cfg(windows)]
pub fn live_lock() -> Result<(usize, &'static str)> {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;

    let mut project = fixture()?;
    let lock = project.path(WRITER_LOCK);
    fs::create_dir_all(lock.parent().unwrap())?;
    fs::write(&lock, [])?;
    let holder = OpenOptions::new().read(true).share_mode(0).open(lock)?;
    let digest = format!("sha256:{}", "c".repeat(64));
    let args = [
        "adoption",
        "recovery",
        "--digest",
        &digest,
        "--restore",
        "--project",
        ".",
        "--json",
    ];
    let adoption = run(&mut project, &args)?;
    adoption.expect(3);
    adoption.reason("adoption.writer-locked");
    let migrate = run(
        &mut project,
        &[
            "migrate",
            "--project",
            ".",
            "--rollback",
            &"d".repeat(64),
            "--json",
        ],
    )?;
    migrate.expect(1);
    migrate.reason("versioning.migration-in-progress");
    drop(holder);
    let released = run(&mut project, &args)?;
    assert!(!(released.code == Some(3) && released.has_reason("adoption.writer-locked")));
    Ok((project.calls, "shared-writer-held-live"))
}

#[cfg(not(windows))]
pub fn live_lock() -> Result<(usize, &'static str)> {
    Ok((
        0,
        "shared-writer-held-live (skipped: POSIX handle sharing does not exclude flock)",
    ))
}

pub fn partial_adoption() -> Result<usize> {
    let mut project = fixture()?;
    let (parent, leaf) = ("c".repeat(32), "d".repeat(32));
    let plan = format!("sha256:{parent}{leaf}");
    let recovery = format!(".lekalo/import/adoption/recovery/{parent}/{leaf}");
    fs::create_dir_all(project.path(&format!("{recovery}/snapshots")))?;
    let mut rows = Vec::new();
    for path in ["one.txt", "two.txt"] {
        let digest = sha256(path);
        let hex = digest.strip_prefix("sha256:").unwrap();
        let snapshot = format!("{recovery}/snapshots/{}.bin", &hex[..32]);
        project.write(&snapshot, [])?;
        rows.push(json!({
            "path": path, "state": "written", "snapshot": snapshot, "action": "create",
            "before": null, "after": sha256("installed"),
        }));
    }
    project.write("two.txt", "installed")?;
    let journal = json!({
        "schema_version": "lekalo/adoption-journal/v0.8.0", "plan": plan, "phase": "apply", "steps": rows,
    });
    project.write_json(&format!("{recovery}/journal.json"), &journal)?;
    let mut restored = rows[0].clone();
    restored.as_object_mut().unwrap().shift_remove("action");
    restored["state"] = json!("restored");
    let mut progress = journal;
    progress["phase"] = json!("recovery");
    progress["steps"] = json!([restored]);
    project.write_json(&format!("{recovery}/recovery.json"), &progress)?;
    let receipts = format!(".lekalo/import/adoption/receipts/{parent}");
    fs::create_dir_all(project.path(&receipts))?;
    let receipt = format!("{receipts}/{leaf}.json");
    for malformed in ["", "{}", r#"{"outcome":"completed"}"#] {
        project.write(&receipt, malformed)?;
        let blocked = field(&mut project, "priority", "r10-partial-adoption")?;
        blocked.expect(3);
        blocked.reason("change.precondition-failed");
        assert!(project.path("two.txt").is_file());
    }
    fs::remove_file(project.path(&receipt))?;
    restore(&mut project, &plan)?.expect(0);
    assert!(!project.path("two.txt").exists());
    field(&mut project, "priority", "r10-partial-adoption")?.expect(0);
    run(
        &mut project,
        &["cache", "clear", "--project", ".", "--yes", "--json"],
    )?
    .expect(0);
    assert!(project.path(WRITER_LOCK).is_file());
    assert!(project.path(CUSTODY).is_file());
    let replay = field(&mut project, "priority", "r10-partial-adoption")?;
    replay.expect(0);
    assert_eq!(replay.json["state"], "replayed");
    Ok(project.calls)
}
