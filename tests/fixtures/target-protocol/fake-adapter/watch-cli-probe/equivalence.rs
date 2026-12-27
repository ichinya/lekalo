use crate::{
    assert_inventory, copy_tree, inventory, inventory_tree, platform, process, replace, Suite,
    FIXTURES, PLANNER,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use std::{fs, io};

fn validate_flags(strict: bool, module: Option<&str>) -> Vec<&str> {
    let mut flags = Vec::new();
    if strict {
        flags.push("--strict");
    }
    if let Some(module) = module {
        flags.extend(["--module", module]);
    }
    flags
}

fn owned(output: &process::Output) -> io::Result<Value> {
    let bytes = if output.stdout.iter().all(u8::is_ascii_whitespace) {
        &output.stderr
    } else {
        &output.stdout
    };
    Ok(serde_json::from_slice(bytes)?)
}

fn one_run(suite: &Suite) -> io::Result<usize> {
    let mut cases = 0;
    for fixture in [
        "watch/project",
        "authorization/planner",
        "authorization/uncovered",
        "authorization/malformed",
        "authorization/stale",
        "authorization/mapping-partial",
    ] {
        let home = tempfile::tempdir()?;
        let project = home.path().join("project");
        copy_tree(&suite.root.join("tests/fixtures").join(fixture), &project)?;
        let before = inventory(&project)?;
        let modules: &[Option<&str>] = if fixture == "watch/project" {
            &[None, Some("planner"), Some("unrelated"), Some("missing")]
        } else {
            &[None, Some("planner")]
        };
        for strict in [false, true] {
            for &module in modules {
                let flags = validate_flags(strict, module);
                let clean = process::capture(
                    suite
                        .command(&project)
                        .args(["--json", "--no-cache", "validate"])
                        .args(&flags),
                    Instant::now() + Duration::from_secs(20),
                )?;
                let expected = owned(&clean)?;
                let watched = process::capture(
                    suite
                        .command(&project)
                        .args([
                            "watch",
                            "--backend",
                            "poll",
                            "--json-lines",
                            "--stop-after-runs",
                            "1",
                            "--validate",
                        ])
                        .args(&flags),
                    Instant::now() + Duration::from_secs(20),
                )?;
                let events: Vec<Value> = watched
                    .stdout
                    .split(|byte| *byte == b'\n')
                    .filter(|line| !line.is_empty())
                    .map(serde_json::from_slice)
                    .collect::<serde_json::Result<_>>()?;
                let terminal = events
                    .iter()
                    .find(|event| event["event"] == "run-completed")
                    .or_else(|| {
                        events.iter().find(|event| {
                            event["event"] == "recovery-required" && event.get("status").is_some()
                        })
                    })
                    .expect("watch must publish a terminal state");
                let actual = terminal.get("result").unwrap_or(terminal);
                let exit = clean.status.code().expect("clean validation signal");
                assert_eq!(
                    watched.status.code(),
                    Some(exit),
                    "{fixture} strict={strict} module={module:?}"
                );
                assert_eq!(actual["status"], expected["status"], "{fixture}");
                assert_eq!(
                    actual["diagnostics"],
                    *expected.get("diagnostics").unwrap_or(&json!([])),
                    "{fixture} strict={strict} module={module:?}"
                );
                assert_inventory(&project, &before)?;
                cases += 1;
            }
        }
    }
    Ok(cases)
}

fn cli(suite: &Suite, project: &Path, args: &[&str]) -> io::Result<Value> {
    let output = process::capture(
        suite
            .command(project)
            .args(["--json", "--no-cache"])
            .args(args),
        Instant::now() + Duration::from_secs(30),
    )?;
    assert!(
        output.status.code().is_some(),
        "{args:?} terminated by signal"
    );
    owned(&output)
}

fn git(project: &Path, args: &[&str]) -> io::Result<()> {
    let output = process::capture(
        Command::new("git")
            .current_dir(project)
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "user.name=Watch fixture",
                "-c",
                "user.email=watch-fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args),
        Instant::now() + Duration::from_secs(30),
    )?;
    output.assert_success();
    Ok(())
}

fn commit(project: &Path) -> io::Result<()> {
    git(project, &["add", "-A"])?;
    git(
        project,
        &["commit", "--allow-empty", "-qm", "captured oracle baseline"],
    )
}

#[derive(Clone, Copy)]
enum Scenario {
    SemanticAndFormat,
    SemanticMembership,
    ParseRecovery,
    GeneratedAndLock,
}

impl Scenario {
    const ALL: [Self; 4] = [
        Self::SemanticAndFormat,
        Self::SemanticMembership,
        Self::ParseRecovery,
        Self::GeneratedAndLock,
    ];

    fn stages(self) -> &'static [&'static str] {
        match self {
            Self::GeneratedAndLock => &["--generate-check"],
            _ => &["--validate", "--impact", "--generate-check"],
        }
    }

    fn edits(self) -> usize {
        match self {
            Self::SemanticAndFormat | Self::SemanticMembership => 3,
            Self::ParseRecovery => 2,
            Self::GeneratedAndLock => 4,
        }
    }

    fn edit(
        self,
        index: usize,
        project: &Path,
        original: &str,
        lock: &[u8],
        deadline: Instant,
    ) -> io::Result<()> {
        let source = project.join(PLANNER);
        let lockfile = project.join("lekalo.lock");
        let generated = project.join(".lekalo/generated/probe.ts");
        let (destination, content) = match (self, index) {
            (Self::SemanticAndFormat, 0) => {
                (&source, original.replacen("version: 1", "version: 2", 1))
            }
            (Self::SemanticAndFormat, 1) => (&source, fs::read_to_string(&source)? + "\n"),
            (Self::SemanticAndFormat, 2) => (
                &source,
                fs::read_to_string(&source)?.replacen("version: 2", "version: 3", 1),
            ),
            (Self::SemanticMembership, 0) => (
                &source,
                original.to_owned()
                    + "  - id: planner.extra\n    kind: scalar\n    version: 1\n    base: string\n",
            ),
            (Self::SemanticMembership, 1) => (&source, original.to_owned()),
            (Self::SemanticMembership, 2) => (
                &source,
                original.replace("planner.title", "planner.newtitle"),
            ),
            (Self::ParseRecovery, 0) => (&source, "schema_version: [\n".to_owned()),
            (Self::ParseRecovery, 1) => (&source, original.replacen("version: 1", "version: 4", 1)),
            (Self::GeneratedAndLock, 0) => {
                fs::create_dir_all(generated.parent().unwrap())?;
                return fs::write(generated, "// synthetic orphan\n");
            }
            (Self::GeneratedAndLock, 1) => return fs::remove_file(generated),
            (Self::GeneratedAndLock, 2) => (&lockfile, "invalid lock\n".to_owned()),
            (Self::GeneratedAndLock, 3) => {
                return replace_content(project, &lockfile, lock, deadline)
            }
            _ => unreachable!("invalid settled trace edit"),
        };
        replace_content(project, destination, content.as_bytes(), deadline)
    }
}

fn replace_content(
    project: &Path,
    destination: &Path,
    content: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    let temporary = project.join(".watch-edit.tmp");
    fs::write(&temporary, content)?;
    replace::replace(&temporary, destination, deadline)?;
    Ok(())
}

fn digest(value: &Value) -> String {
    format!("sha256:{}", lekalo_fake_adapter::digest(value.to_string()))
}

fn assert_impact(actual: &Value, oracle: &Value, previous: &Value, current: &Value) {
    assert_eq!(oracle["status"], "valid");
    let mut expected = oracle["impact"].clone();
    let original = expected["digest"].clone();

    // Verify the clean CLI receipt before rebinding just the two revision pins
    // to the watch source-set namespace. Compare the entire rebound document.
    expected["digest"] = json!("");
    assert_eq!(original, digest(&expected));
    for (field, event) in [
        ("baseRevisionRef", previous),
        ("candidateRevisionRef", current),
    ] {
        assert_eq!(expected["input"][field], Value::Null);
        let revision = event["sourceRevision"].as_str().unwrap();
        expected["input"][field] = json!(revision.strip_prefix("sha256:").unwrap());
    }
    expected["digest"] = json!(digest(&expected));
    assert_eq!(
        actual, &expected,
        "all impact fields and rebound digest equal the clean command"
    );
}

fn assert_drift(actual: Option<&Value>, expected: &Value) {
    if expected["status"] != "valid" {
        assert!(
            actual.is_none(),
            "failed check cannot retain an old receipt"
        );
        return;
    }
    let counts = &expected["counts"];
    let receipt = json!({
        "verdict": expected["verdict"], "clean": counts["clean"], "stale": counts["stale"],
        "manualDrift": counts["manualDrift"], "missing": counts["missing"], "orphan": counts["orphan"],
        "reported": counts["reported"], "findings": expected["findings"].as_array().unwrap().len(),
    });
    assert_eq!(actual, Some(&receipt));
}

fn diagnostics<'a>(documents: impl IntoIterator<Item = &'a Value>) -> BTreeSet<String> {
    documents
        .into_iter()
        .filter_map(|doc| doc["diagnostics"].as_array())
        .flatten()
        .map(|row| {
            let mut row = row.clone();
            row.sort_all_objects();
            row.to_string()
        })
        .collect()
}

fn compare_stages(
    suite: &Suite,
    project: &Path,
    scenario: Scenario,
    event: &Value,
    previous: Option<&Value>,
) -> io::Result<usize> {
    let result = &event["result"];
    let drift = cli(suite, project, &["generate", "--check", "--locked"])?;
    assert_drift(result.get("drift"), &drift);
    let include_model = !matches!(scenario, Scenario::GeneratedAndLock);
    let validation = if include_model {
        cli(suite, project, &["validate"])?
    } else {
        json!({"status": "valid", "diagnostics": []})
    };
    let mut comparisons = 1 + usize::from(include_model);
    assert_eq!(
        diagnostics([result]),
        diagnostics([&drift, &validation]),
        "complete diagnostic replacement"
    );
    let status = if drift["status"] == "valid" {
        &validation["status"]
    } else {
        &drift["status"]
    };
    assert_eq!(&event["status"], status);
    if let Some(previous) = previous.filter(|_| include_model && validation["status"] == "valid") {
        let impact = cli(suite, project, &["impact", "--changed", "--worktree"])?;
        assert_impact(&result["impact"], &impact, previous, event);
        let stages = result["stages"].as_array().unwrap();
        let coverage = stages
            .iter()
            .find(|stage| stage["stage"] == "impact")
            .unwrap();
        assert_eq!(coverage["coverage"], "complete");
        comparisons += 1;
    }
    Ok(comparisons)
}

fn trace(suite: &Suite, fixture: &str, scenario: Scenario) -> io::Result<(usize, usize)> {
    let home = tempfile::tempdir()?;
    let project = home.path().join("project");
    copy_tree(&suite.root.join(FIXTURES).join(fixture), &project)?;
    assert_eq!(cli(suite, &project, &["lock"])?["status"], "valid");
    git(&project, &["init", "-q"])?;
    commit(&project)?;
    let original = fs::read_to_string(project.join(PLANNER))?;
    let lock = fs::read(project.join("lekalo.lock"))?;
    let mut completed: Vec<Value> = Vec::new();
    let mut comparisons = 0;
    let deadline = Instant::now() + Duration::from_secs(60);
    let runs = (scenario.edits() + 1).to_string();
    let output = process::stream_with_status(
        suite
            .command(&project)
            .args([
                "watch",
                "--backend",
                "poll",
                "--poll-interval-ms",
                "100",
                "--reconcile-ms",
                "100",
                "--debounce-ms",
                "30",
                "--max-wait-ms",
                "150",
                "--json-lines",
                "--stop-after-runs",
                &runs,
            ])
            .args(scenario.stages()),
        deadline,
        1024 * 1024,
        |event| {
            if event["event"] != "run-completed" {
                return Ok(());
            }
            assert_eq!(event["diagnosticsMode"], "replace");
            let before = inventory_tree(&project, true)?;
            let previous = completed
                .iter()
                .find(|prior| prior["sourceRevision"] == event["result"]["previousSourceRevision"]);
            comparisons += compare_stages(suite, &project, scenario, event, previous)?;
            assert_eq!(
                inventory_tree(&project, true)?,
                before,
                "watch and the clean CLI must leave the tree untouched"
            );
            let edit = completed.len();
            completed.push(event.clone());
            // A parse error is observable, but does not replace the base used
            // by the independent change impact calculation.
            if event["result"]["affected"]["reason"] != "parse-invalid" {
                commit(&project)?;
            }
            if edit < scenario.edits() {
                scenario.edit(edit, &project, &original, &lock, deadline)?;
            }
            Ok(())
        },
    )?;
    assert_eq!(completed.len(), scenario.edits() + 1);
    let exit = match completed.last().unwrap()["status"].as_str() {
        Some("valid") => 0,
        Some("unsupported-version") => 5,
        _ => 1,
    };
    output.assert_exit(exit);
    Ok((comparisons, completed.len()))
}

pub fn verify(suite: &Suite) -> io::Result<Value> {
    let cases = one_run(suite)?;
    let mut comparisons = 0;
    let mut settled = 0;
    for fixture in ["project", "project-successor"] {
        for scenario in Scenario::ALL {
            let (checked, runs) = trace(suite, fixture, scenario)?;
            comparisons += checked;
            settled += runs;
        }
    }
    Ok(json!({
        "ok": true, "cases": cases, "multiStage": {
            "comparisons": comparisons, "settled": settled, "modelVersions": ["0.2.16", "0.8.0"],
        },
        "platform": platform(),
    }))
}
