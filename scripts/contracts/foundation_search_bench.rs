use crate::foundation_format::copy_fixture;
use crate::foundation_search_scoring::{
    answer_keys, rounded_millis, score, RgSample, SearchSamples, Task,
};
use lekalo_contract_gates::{
    capture, check_status, checkout_binary, physical_project_path, sha256, Result,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Instant;
use std::{env, fs};

const BENCHMARK_ID: &str = "dev.lekalo.search-benchmark";
const RECIPE: &str = "semantic-search/1";
const TASKS: &str = "tests/fixtures/search/benchmark/tasks.json";
const PLANNER: &str = "tests/fixtures/search/planner";
const CONSUMER: &str = "tests/fixtures/pilot/taskhub";
const SCAN: &str = "tests/fixtures/pilot/taskhub-scans/taskhub.scan.v0_2_16.json";
const INPUTS: &str = "evidence/search-inputs.json";
const TRIALS: usize = 5;
const MAX_OUTPUT: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tasks {
    benchmark_id: String,
    fixture: Option<String>,
    tasks: Vec<Task>,
}

fn require(condition: bool, reason: &str, detail: Value) -> Result<()> {
    if !condition {
        return Err(json!({"ok":false, "reason":reason, "detail":detail})
            .to_string()
            .into());
    }
    Ok(())
}

fn rg_binary() -> Result<PathBuf> {
    let name = format!("rg{}", env::consts::EXE_SUFFIX);
    let paths = env::var_os("PATH").unwrap_or_default();
    let candidate = env::split_paths(&paths)
        .map(|path| path.join(&name))
        .find(|path| {
            let Ok(metadata) = path.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            }
            #[cfg(not(unix))]
            metadata.is_file()
        })
        .ok_or("rg-missing: install ripgrep for the search benchmark")?;
    Ok(std::path::absolute(candidate)?)
}

fn sorted_entries(dir: &Path) -> Result<Vec<(String, fs::DirEntry)>> {
    let mut entries = fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "benchmark fixture filename is not UTF-8")?;
            Ok((name, entry))
        })
        .collect::<Result<Vec<_>>>()?;
    // Keep case-insensitive ordering for the pinned ASCII fixture names.
    entries.sort_by_cached_key(|(name, _)| {
        (name.to_ascii_lowercase(), std::cmp::Reverse(name.clone()))
    });
    Ok(entries)
}

fn tree_digest(dir: &Path, prefix: &str) -> Result<String> {
    let mut bytes = Vec::new();
    for (name, entry) in sorted_entries(dir)? {
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        bytes.extend_from_slice(relative.as_bytes());
        if entry.file_type()?.is_dir() {
            let subtree = tree_digest(&entry.path(), &relative)?;
            bytes.extend_from_slice(
                subtree
                    .strip_prefix("sha256:")
                    .ok_or("invalid directory digest")?
                    .as_bytes(),
            );
        } else {
            bytes.extend_from_slice(sha256(fs::read(entry.path())?).as_bytes());
        }
    }
    Ok(sha256(bytes))
}

fn clear_index(project: &Path) -> Result<()> {
    match fs::remove_dir_all(project.join(".lekalo")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn timed(program: &Path, cwd: &Path, args: &[&str]) -> Result<(Output, f64)> {
    let mut command = Command::new(program);
    command
        .current_dir(cwd)
        .args(args)
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap_or_default());
    if let Some(services) = env::var_os("LEKALO_SERVICES").filter(|value| !value.is_empty()) {
        command.env("LEKALO_SERVICES", services);
    }
    #[cfg(windows)]
    command.env("SystemRoot", env::var_os("SystemRoot").unwrap_or_default());
    let start = Instant::now();
    let output = capture(&mut command, MAX_OUTPUT)?;
    Ok((output, start.elapsed().as_secs_f64() * 1000.0))
}

fn setup_consumer(binary: &Path, project: &Path, scan: &Path) -> Result<()> {
    let run = |command: &[&str]| -> Result<()> {
        let args = [&["--json"][..], command, &["--project", "."]].concat();
        let (output, _) = timed(binary, project, &args)?;
        check_status(&output, &args, 0)
    };
    run(&["init", "--adopt", "--project-id", "taskhub"])?;
    for module in [
        "taskhub_tasks",
        "taskhub_events",
        "taskhub_integrations",
        "taskhub_sync",
        "taskhub_api",
    ] {
        run(&["module", "new", module])?;
    }
    run(&[
        "observe",
        "update",
        "--scan",
        scan.to_str().ok_or("non-UTF-8 Taskhub scan path")?,
    ])?;
    fs::create_dir(project.join("evidence"))?;
    fs::copy(
        project.join(".lekalo/import/observed/index.json"),
        project.join("evidence/observed.index.json"),
    )?;
    let inputs = json!({
        "schemaVersion":"lekalo/search-inputs/v0.8.0", "identity":"dev.lekalo.search-inputs@0.8.0", "projectId":"taskhub",
        "inputs":[{"kind":"observed-index", "path":"evidence/observed.index.json", "identity":"dev.lekalo.observed-index@0.2.16"}],
    });
    fs::write(project.join(INPUTS), serde_json::to_vec(&inputs)?)?;
    run(&["search-index", "build", "--inputs", INPUTS])
}

fn cost_classes(binary: &Path, project: &Path) -> Result<Value> {
    let build = [
        "search-index",
        "build",
        "--project",
        ".",
        "--inputs",
        INPUTS,
    ];
    let update = [
        "--json",
        "search-index",
        "update",
        "--project",
        ".",
        "--inputs",
        INPUTS,
    ];
    let (built, cold) = timed(binary, project, &build)?;
    check_status(&built, &build, 0)?;
    let (noop, noop_time) = timed(binary, project, &update)?;
    check_status(&noop, &update, 0)?;
    require(
        std::str::from_utf8(&noop.stdout)?.contains("\"reused\":true"),
        "incremental-noop-failed",
        Value::Null,
    )?;

    let path = project.join("evidence/effects.detected.json");
    let original = fs::read(&path)?;
    let changed = [original.as_slice(), b" "].concat();
    fs::write(&path, changed)?;
    let (drifted, drift_time) = timed(binary, project, &update)?;
    check_status(&drifted, &update, 0)?;
    require(
        !std::str::from_utf8(&drifted.stdout)?.contains("\"reused\":true"),
        "incremental-drift-not-detected",
        Value::Null,
    )?;
    fs::write(&path, original)?;
    clear_index(project)?;

    let (rebuilt, rebuild_time) = timed(binary, project, &build)?;
    check_status(&rebuilt, &build, 0)?;
    Ok(json!({
        "coldIndexBuildMillis": rounded_millis(cold),
        "coldRebuildMillis": rounded_millis(rebuild_time),
        "warmQueryMillis":"registered queries without --inputs: per-task distributions below",
        "explicitAdmissionQueryMillis":"per-task measurements below",
        "incrementalUpdateNoopMillis": rounded_millis(noop_time),
        "incrementalUpdateDriftMillis": rounded_millis(drift_time),
    }))
}

fn sample(binary: &Path, rg: &Path, project: &Path, task: &Task) -> Result<Value> {
    let args = task.query_args()?;
    let explicit = [&args[..], &["--inputs", INPUTS]].concat();
    let (output, explicit_millis) = timed(binary, project, &explicit)?;
    check_status(&output, &explicit, 0)?;
    let explicit_document: Value = serde_json::from_slice(&output.stdout)?;
    let expected_keys = answer_keys(&explicit_document)?;

    let mut search = SearchSamples {
        document: Value::Null,
        explicit_millis,
        millis: Vec::with_capacity(TRIALS),
        bytes: 0,
    };
    for trial in 0..TRIALS {
        let (output, millis) = timed(binary, project, &args)?;
        check_status(&output, &args, 0)?;
        let document = serde_json::from_slice(&output.stdout)?;
        require(
            answer_keys(&document)? == expected_keys,
            "registered-explicit-parity",
            json!(task.id),
        )?;
        search.millis.push(millis);
        if trial == 0 {
            search.document = document;
            search.bytes = output.stdout.len();
        }
    }
    let (output, millis) = timed(
        rg,
        project,
        &["-n", "--fixed-strings", "--", &task.rg_pattern, "."],
    )?;
    score(
        task,
        search,
        &RgSample {
            stdout: output.stdout,
            exit_code: output.status.code(),
            millis,
        },
    )
}

fn summarize(rows: &[Value]) -> Result<Value> {
    let failing: Vec<_> = rows
        .iter()
        .filter(|row| row["lekaloCorrect"] != true || row["ambiguityHonest"] != true)
        .collect();
    let honest = rows
        .iter()
        .filter(|row| row["ambiguityHonest"] == true)
        .count();
    require(
        failing.is_empty(),
        "benchmark-correctness",
        json!({
            "fullyCorrect": rows.len() - failing.len(), "ambiguityHonest": honest,
            "failing": failing.iter().map(|row| json!({"id":row["id"], "failures":row["failures"], "selection":row["lekalo"]["selection"]})).collect::<Vec<_>>(),
        }),
    )?;
    let rg_failures: Vec<_> = rows.iter().filter(|row| row["rgCorrect"] != true).collect();
    require(
        rg_failures.is_empty(),
        "rg-leg-correctness",
        json!({
            "failing": rg_failures.iter().map(|row| json!({"id":row["id"], "recallOverDeclaredAnswerFiles":row["rg"]["recallOverDeclaredAnswerFiles"]})).collect::<Vec<_>>(),
        }),
    )?;
    Ok(json!({
        "taskCount": rows.len(), "fullyCorrect": rows.len() - failing.len(), "ambiguityHonest": honest,
        "rgCorrect": rows.len() - rg_failures.len(),
        "lekaloPrecision": rows.iter().map(|row| &row["lekalo"]["precision"]).collect::<Vec<_>>(),
        "rgAnswerFilePrecision": rows.iter().map(|row| &row["rg"]["answerFilePrecision"]).collect::<Vec<_>>(),
    }))
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let binary = checkout_binary()?;
    require(binary.is_file(), "binary-missing", json!(binary))?;
    let rg = rg_binary()?;
    let (version, _) = timed(&rg, root, &["--version"])?;
    check_status(&version, &["rg", "--version"], 0)?;
    let rg_version = std::str::from_utf8(&version.stdout)?
        .lines()
        .next()
        .ok_or("rg version is empty")?;
    let task_bytes = fs::read(root.join(TASKS))?;
    let tasks: Tasks = serde_json::from_slice(&task_bytes)?;
    require(
        tasks.benchmark_id == BENCHMARK_ID,
        "benchmark-identity",
        json!(tasks.benchmark_id),
    )?;
    require(!tasks.tasks.is_empty(), "tasks-empty", Value::Null)?;

    let planner_source = root.join(PLANNER);
    let consumer_source = root.join(CONSUMER);
    let scan = root.join(SCAN);
    let planner_temp = tempfile::Builder::new()
        .prefix("lekalo-search-bench-")
        .tempdir()?;
    let consumer_temp = tempfile::Builder::new()
        .prefix("lekalo-search-consumer-")
        .tempdir()?;
    let project = physical_project_path(planner_temp.path())?;
    let consumer = physical_project_path(consumer_temp.path())?;
    copy_fixture(&planner_source, &project)?;
    clear_index(&project)?;
    let costs = cost_classes(&binary, &project)?;
    copy_fixture(&consumer_source, &consumer)?;
    setup_consumer(&binary, &consumer, &scan)?;

    let mut rows = Vec::with_capacity(tasks.tasks.len());
    for task in &tasks.tasks {
        let fixture = if task.fixture.as_deref() == Some("taskhub") {
            &consumer
        } else {
            &project
        };
        rows.push(sample(&binary, &rg, fixture, task)?);
    }
    let summary = summarize(&rows)?;
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        env::consts::OS
    };
    let binary_label = env::var_os("LEKALO_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(format!("target/debug/lekalo{}", env::consts::EXE_SUFFIX))
        });
    Ok(json!({
        "benchmarkId": BENCHMARK_ID,
        "recipe": RECIPE,
        "environment": {
            "platform": platform,
            "harness": "rust",
            "rg": rg_version,
            "fixture": tasks.fixture.as_deref().unwrap_or(PLANNER),
            "fixtureTreeDigest": tree_digest(&planner_source, "")?,
            "fixtureManifestDigest": sha256(fs::read(planner_source.join("lekalo/project.yaml"))?),
            "taskManifestDigest": sha256(task_bytes),
            "binary": binary_label,
            "binaryDigest": sha256(fs::read(binary)?),
            "rgBinary": rg,
            "rgDigest": sha256(fs::read(rg)?),
            "consumerFixture": CONSUMER,
            "consumerFixtureTreeDigest": tree_digest(&consumer_source, "")?,
            "consumerScanDigest": sha256(fs::read(scan)?),
            "trials": TRIALS,
            "note":"Timings are local-run distributions, never universal claims; rg file opens are explicitly modeled (see filesOpenedModel).",
        },
        "costClasses": costs,
        "tasks": rows,
        "summary": summary,
    }))
}
