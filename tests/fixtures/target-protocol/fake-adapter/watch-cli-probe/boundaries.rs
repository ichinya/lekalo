use crate::{copy_tree, platform, process, Suite, FIXTURES};
use lekalo_contract_gates::{Contracts, SchemaResource};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io};

const PAIRS: usize = 2050;
const GENERATED: &str = ".lekalo/generated";

pub fn event_schema(root: &Path) -> io::Result<Contracts> {
    let name = "watch-event.schema.v0.8.14.json";
    let action = || {
        Contracts::compile(vec![SchemaResource::read(
            root,
            "event",
            name,
            Some(format!("https://dev.lekalo/{name}")),
        )?])
    };
    action().map_err(|error| io::Error::other(error.to_string()))
}

pub fn validate_event(schema: &Contracts, event: &Value) -> io::Result<()> {
    schema
        .validate("event", event)
        .map_err(|error| io::Error::other(error.to_string()))
}

fn pair_custody(suite: &Suite, schema: &Contracts, project: &Path) -> io::Result<usize> {
    let generated = project.join(GENERATED);
    fs::create_dir_all(&generated)?;
    for index in 0..PAIRS {
        fs::write(
            generated.join(format!("old-{index}.txt")),
            index.to_string(),
        )?;
    }
    let mut completed: Vec<Value> = Vec::new();
    let mut events = 0;
    let output = process::stream_with_status(
        suite.command(project).args([
            "watch",
            "--generate-check",
            "--backend",
            "poll",
            "--json-lines",
            "--poll-interval-ms",
            "100",
            "--reconcile-ms",
            "1000",
            "--debounce-ms",
            "1000",
            "--max-wait-ms",
            "4000",
            "--stop-after-runs",
            "2",
        ]),
        Instant::now() + Duration::from_secs(90),
        1024 * 1024,
        |event| {
            validate_event(schema, event)?;
            events += 1;
            if event["event"] == "run-completed" {
                completed.push(event.clone());
                if completed.len() == 1 {
                    for index in 0..PAIRS {
                        fs::rename(
                            generated.join(format!("old-{index}.txt")),
                            generated.join(format!("new-{index}.txt")),
                        )?;
                    }
                }
            }
            Ok(())
        },
    )?;
    output.assert_exit(3);
    assert_eq!(completed.len(), 2);
    let refused = &completed[1]["result"];
    assert_eq!(refused["status"], "denied");
    assert_eq!(
        refused["previousSourceRevision"],
        completed[0]["sourceRevision"]
    );
    assert_eq!(refused["changedInputs"], json!([]));
    assert_eq!(refused["counts"]["changedFiles"], 0);
    assert!(refused["stages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|stage| stage["state"] != "not-requested")
        .all(|stage| stage["state"] == "unavailable" && stage["coverage"] == "partial"));
    assert!(refused["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|diagnostic| {
            diagnostic["id"] == "watch.resource-limit"
                && diagnostic["data"]["limit"] == "changed-inputs"
                && diagnostic["data"]["count"] == PAIRS * 2
        }));
    Ok(events)
}

#[cfg(unix)]
fn link(target: &Path, path: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(windows)]
fn link(target: &Path, path: &Path) -> io::Result<()> {
    let output = std::process::Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(path.components().collect::<std::path::PathBuf>())
        .arg(target.components().collect::<std::path::PathBuf>())
        .output()?;
    assert!(output.status.success(), "mklink: {output:?}");
    Ok(())
}

fn generated_link(
    suite: &Suite,
    schema: &Contracts,
    project: &Path,
    outside: &Path,
) -> io::Result<()> {
    let generated = project.join(GENERATED);
    fs::remove_dir_all(&generated)?;
    fs::create_dir(&generated)?;
    fs::create_dir(outside)?;
    let sentinel = outside.join("secret.txt");
    let marker = "outside-marker-never-read";
    fs::write(&sentinel, marker)?;
    link(outside, &generated.join("link"))?;

    let refusal = process::capture(
        suite
            .command(project)
            .args(["watch", "--generate-check", "--json-lines"]),
        Instant::now() + Duration::from_secs(30),
    )?;
    assert_eq!(
        refusal.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&refusal.stderr)
    );
    assert!(refusal.stdout.len() <= 1024 * 1024);
    let mut denied = false;
    for line in refusal
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let event: Value = serde_json::from_slice(line)?;
        validate_event(schema, &event)?;
        if event["event"] == "recovery-required" && event["status"] == "denied" {
            assert!(event["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|diagnostic| {
                    diagnostic["id"] == "structure.path-link"
                        && diagnostic.get("source").is_none_or(Value::is_null)
                }));
            denied = true;
        }
    }
    assert!(denied);
    assert!(!String::from_utf8_lossy(&refusal.stdout).contains(marker));
    assert_eq!(fs::read_to_string(sentinel)?, marker);
    Ok(())
}

pub fn verify(suite: &Suite) -> io::Result<Value> {
    let schema = event_schema(&suite.root)?;
    let temporary = tempfile::tempdir()?;
    let project = temporary.path().join("project");
    copy_tree(&suite.root.join(FIXTURES).join("project"), &project)?;
    process::capture(
        suite.command(&project).arg("lock"),
        Instant::now() + Duration::from_secs(30),
    )?
    .assert_success();
    let pair_events = pair_custody(suite, &schema, &project)?;
    generated_link(suite, &schema, &project, &temporary.path().join("outside"))?;
    Ok(json!({
        "ok": true, "pairEvents": pair_events, "pairRows": PAIRS * 2,
        "generatedLinkRefusal": true, "platform": platform(),
    }))
}
