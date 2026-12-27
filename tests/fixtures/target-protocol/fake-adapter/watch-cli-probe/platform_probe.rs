use crate::boundaries::{event_schema, validate_event};
use crate::{
    assert_inventory, copy_tree, inventory, platform, process, replace, Suite, FIXTURES, PLANNER,
};
use lekalo_contract_gates::Contracts;
use process::Observation;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{fs, io};

const TIMEOUT: Duration = Duration::from_secs(45);
const STDERR_LIMIT: usize = 1024 * 1024;

#[cfg(unix)]
fn temporary_alias(path: &Path) -> io::Result<PathBuf> {
    let path = path.canonicalize()?;
    let alias = path.join("alias");
    std::os::unix::fs::symlink(&path, &alias)?;
    Ok(alias)
}

#[cfg(windows)]
fn temporary_alias(path: &Path) -> io::Result<PathBuf> {
    Ok(PathBuf::from(path.to_string_lossy().to_uppercase()))
}

fn command(suite: &Suite, project: &Path, backend: &str, count: &str) -> Command {
    let mut command = suite.command(project);
    command.args([
        "watch",
        "--backend",
        backend,
        "--poll-interval-ms",
        "100",
        "--reconcile-ms",
        "100",
        "--debounce-ms",
        "20",
        "--json-lines",
        "--stop-after-runs",
        count,
    ]);
    command
}

fn edited_source(project: &Path, settled: usize, deadline: Instant) -> io::Result<()> {
    let source = project.join(PLANNER);
    let moved = project.join("lekalo/modules/moved");
    match settled {
        1 => {
            for (previous, next) in [(1, 2), (2, 3), (3, 4)] {
                let before = fs::read_to_string(&source)?;
                let after = before.replacen(
                    &format!("version: {previous}"),
                    &format!("version: {next}"),
                    1,
                );
                assert_ne!(before, after);
                assert_eq!(before.len(), after.len(), "fixed-size in-place edit");
                // Keep the original file length so each visible revision is valid.
                fs::OpenOptions::new()
                    .write(true)
                    .open(&source)?
                    .write_all(after.as_bytes())?;
            }
        }
        2 => {
            let temporary = source.with_extension("yaml.tmp");
            fs::write(
                &temporary,
                fs::read_to_string(&source)?.replacen("version: 4", "version: 5", 1),
            )?;
            replace::replace(&temporary, &source, deadline)?;
        }
        3 => fs::rename(project.join("lekalo/modules/planner"), moved)?,
        4 => fs::remove_file(moved.join("entities.yaml"))?,
        _ => {}
    }
    Ok(())
}

fn revisions(suite: &Suite, schema: &Contracts, backend: &str) -> io::Result<Value> {
    let home = tempfile::tempdir()?;
    let project = home.path().join("project");
    let private = tempfile::tempdir()?;
    let alias = temporary_alias(private.path())?;
    copy_tree(&suite.root.join(FIXTURES).join("project"), &project)?;
    let mut expected = inventory(&project)?;
    let mut events = Vec::new();
    let mut settled = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    process::stream(
        command(suite, &project, backend, "5")
            .args(["--max-wait-ms", "100"])
            .env("TEMP", &alias)
            .env("TMP", &alias)
            .env("TMPDIR", &alias),
        deadline,
        STDERR_LIMIT,
        |event| {
            validate_event(schema, event)?;
            events.push(event.clone());
            if event["event"] == "run-completed" {
                assert_eq!(event["result"]["status"], "valid", "{backend}: {event}");
                assert_inventory(&project, &expected)?;
                settled.push(event.clone());
                edited_source(&project, settled.len(), deadline)?;
                expected = inventory(&project)?;
            }
            Ok(())
        },
    )?;
    assert_eq!(settled.len(), 5);
    assert_eq!(events[0]["backend"], backend);
    let result = &settled[1]["result"];
    assert_eq!(result["affected"]["scope"], "selective");
    assert_eq!(result["affected"]["modules"], json!(["planner"]));
    let work = result["work"].as_array().unwrap();
    for (module, mode) in [("planner", "executed"), ("unrelated", "reused")] {
        assert_eq!(
            work.iter().find(|unit| unit["module"] == module).unwrap()["state"],
            mode
        );
    }
    let counts = &result["pipelineCounts"];
    for field in [
        "decodedDocuments",
        "decodedDefinitions",
        "emittedGraphUnits",
    ] {
        assert_eq!(counts[field], 1, "{field}");
    }
    assert_eq!(counts["reusedGraphUnits"], 4);
    assert_eq!(
        settled[2]["result"]["pipelineCounts"]["emittedGraphUnits"],
        1
    );
    assert_eq!(
        settled[3]["result"]["pipelineCounts"]["emittedGraphUnits"],
        0
    );
    assert!(settled[3]["result"]["changedInputs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row.get("renameOf").is_some()));
    let removed = &settled[4]["result"];
    assert!(removed["capsuleInvalidations"]
        .as_array()
        .unwrap()
        .contains(&json!("planner.title")));
    assert_eq!(removed["pipelineCounts"]["assembledGraphNodes"], 4);
    for event in &settled {
        assert_eq!(event["result"]["diagnostics"], json!([]));
    }
    assert_eq!(source_revisions(&settled).len(), 5);
    assert_eq!(events.last().unwrap()["event"], "session-stopped");
    assert_inventory(&project, &expected)?;
    Ok(
        json!({"backend": backend, "platform": platform(), "events": events.len(), "settled": settled.len()}),
    )
}

fn source_revisions(events: &[Value]) -> BTreeSet<&str> {
    events
        .iter()
        .map(|event| event["sourceRevision"].as_str().unwrap())
        .collect()
}

fn generated_feedback(suite: &Suite, schema: &Contracts, backend: &str) -> io::Result<Value> {
    const QUIET: Duration = Duration::from_millis(700);
    let home = tempfile::tempdir()?;
    let project = home.path().join("project");
    copy_tree(&suite.root.join(FIXTURES).join("project"), &project)?;
    process::capture(
        suite
            .command(&project)
            .args(["--no-cache", "--json", "lock"]),
        Instant::now() + Duration::from_secs(20),
    )?
    .assert_success();
    let generated = project.join(".lekalo/generated/probe.ts");
    fs::create_dir_all(generated.parent().unwrap())?;
    let mut expected = inventory(&project)?;
    let mut events = 0;
    let mut started = 0;
    let mut settled = Vec::new();
    let stream = process::stream_with_alarms(
        command(suite, &project, backend, "3").args(["--validate", "--generate-check"]),
        Instant::now() + TIMEOUT,
        STDERR_LIMIT,
        |observation, alarm| {
            match observation {
                Observation::Event(event) => {
                    validate_event(schema, event)?;
                    events += 1;
                    if event["event"] == "run-started" {
                        started += 1;
                    }
                    if event["event"] == "run-completed" {
                        assert_inventory(&project, &expected)?;
                        settled.push(event.clone());
                        if settled.len() == 1 {
                            for path in [
                                ".lekalo/cache/feedback.txt",
                                "target/feedback.txt",
                                "dist/feedback.txt",
                                "node_modules/pkg/feedback.js",
                            ] {
                                let destination = project.join(path);
                                fs::create_dir_all(destination.parent().unwrap())?;
                                fs::write(destination, "synthetic excluded feedback\n")?;
                            }
                            expected = inventory(&project)?;
                        }
                        if settled.len() < 3 {
                            *alarm = Some(Instant::now() + QUIET);
                        }
                    }
                }
                Observation::Alarm => {
                    if settled.len() == 1 {
                        assert_eq!(started, 1, "excluded writes cannot start a feedback run");
                        fs::write(&generated, "// synthetic orphan\n")?;
                    } else {
                        assert_eq!(settled.len(), 2);
                        assert_eq!(
                            started, 2,
                            "one generated save must stay quiet across reconciliation intervals"
                        );
                        fs::remove_file(&generated)?;
                    }
                    expected = inventory(&project)?;
                }
            }
            Ok(())
        },
    )?;
    stream.assert_exit(0);
    let statuses: Vec<_> = settled
        .iter()
        .map(|event| event["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["valid", "invalid", "valid"]);
    let revisions = source_revisions(&settled).len();
    assert_eq!(
        revisions, 1,
        "generated changes must preserve the semantic revision"
    );
    let orphan = &settled[1]["result"];
    assert!(orphan["changedInputs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["class"] == "generated"));
    assert!(
        orphan.get("drift").is_none(),
        "failed drift must discard the previous receipt"
    );
    assert_eq!(settled[2]["result"]["drift"]["verdict"], "clean");
    for event in &settled[1..] {
        assert!(event["result"]["work"]
            .as_array()
            .unwrap()
            .iter()
            .all(|unit| unit["state"] == "reused"));
    }
    assert_inventory(&project, &expected)?;
    Ok(json!({"events": events, "settled": settled.len(), "semanticRevisions": revisions}))
}

pub fn verify(suite: &Suite) -> io::Result<Value> {
    let schema = event_schema(&suite.root)?;
    let mut results = Vec::new();
    for backend in ["native", "poll"] {
        let mut report = revisions(suite, &schema, backend)?;
        report["generatedFeedback"] = generated_feedback(suite, &schema, backend)?;
        results.push(report);
    }
    Ok(json!({"ok": true, "results": results}))
}
