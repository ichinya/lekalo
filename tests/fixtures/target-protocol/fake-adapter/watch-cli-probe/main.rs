//! Drives the real CLI against private projects through its JSON-lines stream.
#[cfg(feature = "watch-contract-probes")]
mod boundaries;
mod consumers;
#[cfg(feature = "watch-contract-probes")]
mod equivalence;
#[cfg(feature = "watch-contract-probes")]
mod platform_probe;
mod process;
mod replace;

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, io};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const CONTROL: &str = "src/control.txt";
const PLANNER: &str = "lekalo/modules/planner/entities.yaml";
const FIXTURES: &str = "tests/fixtures/watch";

type Inventory = BTreeMap<PathBuf, Vec<u8>>;

struct Suite {
    root: PathBuf,
    cli: PathBuf,
    adapters: PathBuf,
}

impl Suite {
    fn discover() -> io::Result<Self> {
        let root = env::current_dir()?;
        let cli = env::var_os("LEKALO_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("target/debug").join(executable("lekalo")));
        let adapters = env::var_os("LEKALO_WATCH_FIXTURE_DIR")
            .map(PathBuf::from)
            .unwrap_or(env::current_exe()?.parent().unwrap().to_path_buf());
        Ok(Self {
            root,
            cli: std::path::absolute(cli)?,
            adapters: std::path::absolute(adapters)?,
        })
    }

    fn command(&self, project: &Path) -> Command {
        let mut command = Command::new(&self.cli);
        command.current_dir(project).env_remove("LEKALO_PROJECT");
        command
    }

    fn with_target(
        &self,
        project: &Path,
        variant: &str,
        selective: bool,
        control: &str,
    ) -> io::Result<PathBuf> {
        copy_tree(&self.root.join(FIXTURES).join(variant), project)?;
        fs::create_dir(project.join("adapters"))?;
        fs::create_dir(project.join("src"))?;
        let adapter = if selective {
            "watch-selective-adapter"
        } else {
            "watch-adapter"
        };
        let entry = project.join("adapters").join(executable("fixture"));
        fs::copy(self.adapters.join(executable(adapter)), &entry)?;
        fs::write(project.join(CONTROL), control)?;
        process::capture(
            self.command(project)
                .args(["--no-cache", "--json", "lock", "--"])
                .arg(&entry),
            Instant::now() + COMMAND_TIMEOUT,
        )?
        .assert_success();
        Ok(entry)
    }

    fn targeted_watch(&self, project: &Path, successor: bool, clean: bool) -> Command {
        let mut command = self.command(project);
        if clean {
            command.arg("--no-cache");
        }
        command.arg("watch");
        if successor {
            command.arg("--locked");
        }
        let timeout = if cfg!(target_os = "macos") {
            "15000"
        } else {
            "5000"
        };
        command.args([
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
            "--adapter-timeout-ms",
            timeout,
            "--target",
            "watch-fixture",
            "--validate",
            "--json-lines",
            "--stop-after-runs",
            if clean { "1" } else { "4" },
        ]);
        command
    }
}

fn executable(stem: &str) -> String {
    format!("{stem}{}", env::consts::EXE_SUFFIX)
}

fn copy_tree(source: &Path, dest: &Path) -> io::Result<()> {
    fs::create_dir(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = dest.join(entry.file_name());
        let kind = entry.file_type()?;
        assert!(
            kind.is_dir() || kind.is_file(),
            "fixture contains a link or special file"
        );
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn inventory(root: &Path) -> io::Result<Inventory> {
    inventory_tree(root, false)
}

fn inventory_tree(root: &Path, exclude_git: bool) -> io::Result<Inventory> {
    fn walk(root: &Path, dir: &Path, exclude_git: bool, files: &mut Inventory) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if exclude_git && entry.file_name() == ".git" {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            assert!(
                kind.is_dir() || kind.is_file(),
                "project contains a link or special file"
            );
            if kind.is_dir() {
                walk(root, &path, exclude_git, files)?;
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(&path)?,
                );
            }
        }
        Ok(())
    }
    let mut files = Inventory::new();
    walk(root, root, exclude_git, &mut files)?;
    Ok(files)
}

fn assert_inventory(project: &Path, expected: &Inventory) -> io::Result<()> {
    // Display paths only so even a changed binary cannot swamp the log.
    let current = inventory(project)?;
    let changed = expected
        .keys()
        .chain(current.keys())
        .find(|path| expected.get(*path) != current.get(*path));
    assert!(
        changed.is_none(),
        "watch changed the project at {changed:?}"
    );
    Ok(())
}

fn edit(project: &Path, control: &str, expected: &mut Inventory) -> io::Result<()> {
    fs::write(project.join(CONTROL), control)?;
    *expected = inventory(project)?;
    Ok(())
}

fn assert_statuses(completed: &[Value], statuses: &[&str]) {
    let actual: Vec<_> = completed
        .iter()
        .map(|event| event["status"].as_str().unwrap())
        .collect();
    assert_eq!(actual, statuses, "completed events: {completed:#?}");
}

fn has_diagnostic(event: &Value, id: &str) -> bool {
    event["result"]["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == id)
}

fn platform() -> &'static str {
    match env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

fn fault_recovery(suite: &Suite) -> io::Result<Value> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("project");
    suite.with_target(&project, "project", false, "ok")?;
    let mut expected = inventory(&project)?;
    let mut completed = Vec::new();
    let mut edit_on_start = false;
    let mut stale_started = false;
    let cancelled = process::stream(
        &mut suite.targeted_watch(&project, false, false),
        Instant::now() + Duration::from_secs(60),
        1024 * 1024,
        |event| {
            if event["event"] == "run-started" && edit_on_start {
                edit_on_start = false;
                stale_started = true;
                // Supersede an active hang snapshot after the run-started barrier.
                edit(&project, "ok", &mut expected)?;
            }
            if event["event"] != "run-completed" {
                return Ok(());
            }
            assert_inventory(&project, &expected)?;
            assert_eq!(event["diagnosticsMode"], "replace");
            completed.push(event.clone());
            match completed.len() {
                1 => edit(&project, "crash", &mut expected)?,
                2 => edit(&project, "invalid", &mut expected)?,
                3 => {
                    edit_on_start = true;
                    edit(&project, "hang", &mut expected)?;
                }
                _ => {}
            }
            Ok(())
        },
    )?;
    assert_statuses(&completed, &["valid", "unavailable", "invalid", "valid"]);
    assert!(has_diagnostic(&completed[1], "watch.adapter-recovery"));
    assert!(has_diagnostic(&completed[2], "target.operation-failed"));
    assert_eq!(completed[3]["result"]["diagnostics"], json!([]));
    assert_eq!(
        completed[3]["result"]["pins"]["adapters"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(stale_started && cancelled > 0);
    assert_inventory(&project, &expected)?;
    let lane = if cfg!(target_os = "macos") {
        "resident-supervised-degraded"
    } else {
        "qualified"
    };
    Ok(json!({
        "ok": true, "platform": platform(), "settled": completed.len(),
        "cancelled": cancelled, "targetLane": lane,
    }))
}

fn compare_with_clean_cycle(
    suite: &Suite,
    oracle: &Path,
    entry: &Path,
    original: &Value,
    successor: bool,
    deadline: Instant,
) -> io::Result<()> {
    let oracle_deadline = || deadline.min(Instant::now() + COMMAND_TIMEOUT);
    if successor {
        let clean = process::capture(
            &mut suite.targeted_watch(oracle, true, true),
            oracle_deadline(),
        )?;
        let result = clean
            .completed()?
            .expect("completed uncached successor cycle");
        assert_eq!(result["status"], original["status"]);
        assert_eq!(
            result["result"]["diagnostics"],
            original["result"]["diagnostics"]
        );
        assert_eq!(result["result"]["pins"]["modelVersion"], "0.8.0");
        assert_eq!(result["result"]["pins"]["versions"]["ir"], "0.8.0");
    } else {
        let loaded = process::capture(
            suite
                .command(oracle)
                .args(["--no-cache", "--json", "load", "--ir"]),
            oracle_deadline(),
        )?;
        loaded.assert_success();
        let loaded: Value = serde_json::from_slice(&loaded.stdout)?;
        let ir = &loaded["ir"];
        let project_id = ir["project"]["id"].as_str().expect("IR project ID");
        assert_eq!(Path::new(project_id).file_name(), Some(project_id.as_ref()));
        let ir_dir = oracle.join(".lekalo/cache/ir");
        fs::create_dir_all(&ir_dir)?;
        fs::write(
            ir_dir.join(format!("{project_id}.json")),
            serde_json::to_vec(ir)?,
        )?;
        let report = oracle.join("verification.json");
        let clean = process::capture(
            suite
                .command(oracle)
                .args([
                    "--no-cache",
                    "--json",
                    "verify",
                    "--target",
                    "watch-fixture",
                    "--report-file",
                ])
                .arg(&report)
                .arg("--")
                .arg(oracle.join("adapters").join(entry.file_name().unwrap())),
            oracle_deadline(),
        )?;
        let bytes = if clean.stdout.is_empty() {
            &clean.stderr
        } else {
            &clean.stdout
        };
        let result: Value = serde_json::from_slice(bytes)?;
        assert_eq!(result["status"], "invalid");
        assert_eq!(result["status"], original["status"]);
        let report: Value = serde_json::from_slice(&fs::read(report)?)?;
        let adapter = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["id"] == "adapter.watch-fixture");
        assert_eq!(
            adapter.expect("independent adapter diagnostic")["sourceOutcome"],
            "fail"
        );
    }
    Ok(())
}

fn selective_target(suite: &Suite, successor: bool) -> io::Result<Value> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("project");
    let oracle = temp.path().join("oracle");
    let staged = temp.path().join("entities-next");
    let variant = if successor {
        "project-successor"
    } else {
        "project"
    };
    let entry = suite.with_target(&project, variant, true, "unrelated-invalid")?;
    let source = project.join(PLANNER);
    let original = fs::read_to_string(&source)?;
    let mut expected = inventory(&project)?;
    let mut completed = Vec::new();
    let mut cancel_on_start = false;
    let mut retries = 0;
    let deadline = Instant::now() + Duration::from_secs(120);
    let cancelled = process::stream(
        &mut suite.targeted_watch(&project, successor, false),
        deadline,
        process::OUTPUT_LIMIT,
        |event| {
            if event["event"] == "run-started" && cancel_on_start {
                cancel_on_start = false;
                edit(&project, "unrelated-invalid", &mut expected)?;
            }
            if event["event"] != "run-completed" {
                return Ok(());
            }
            assert_inventory(&project, &expected)?;
            assert_eq!(event["diagnosticsMode"], "replace");
            let adapters = event["result"]["pins"]["adapters"].as_array().unwrap();
            assert_eq!(adapters.len(), 1, "{event:#?}");
            completed.push(event.clone());
            match completed.len() {
                1 => {
                    // Store each valid version outside the watched tree, then
                    // replace the file atomically on the same filesystem.
                    for version in 2..=9 {
                        use std::io::Write;
                        let new =
                            original.replacen("version: 1", &format!("version: {version}"), 1);
                        fs::File::create_new(&staged)?.write_all(new.as_bytes())?;
                        retries += replace::replace(&staged, &source, deadline)?;
                    }
                    expected = inventory(&project)?;
                }
                2 => {
                    let work = adapters[0]["work"].as_array().unwrap();
                    assert!(work
                        .iter()
                        .any(|row| row["module"] == "planner" && row["state"] == "executed"));
                    assert!(work
                        .iter()
                        .any(|row| row["module"] == "unrelated" && row["state"] == "reused"));
                    assert_eq!(
                        event["result"]["diagnostics"],
                        completed[0]["result"]["diagnostics"]
                    );
                    // Copy the settled inputs now. Run the independent oracle
                    // after the primary child closes to avoid overlapping deadlines.
                    copy_tree(&project, &oracle)?;
                    assert_inventory(&oracle, &expected)?;
                    cancel_on_start = true;
                    edit(&project, "hang", &mut expected)?;
                }
                3 => {
                    assert!(has_diagnostic(event, "target.operation-failed"));
                    edit(&project, "ok", &mut expected)?;
                }
                _ => {}
            }
            Ok(())
        },
    )?;
    assert_statuses(&completed, &["invalid", "invalid", "invalid", "valid"]);
    assert_eq!(completed[3]["result"]["diagnostics"], json!([]));
    assert!(cancelled > 0);
    assert_inventory(&project, &expected)?;
    compare_with_clean_cycle(suite, &oracle, &entry, &completed[1], successor, deadline)?;
    assert_inventory(&project, &expected)?;
    Ok(json!({
        "settled": completed.len(), "cancelled": cancelled,
        "cleanAdapterComparisons": 1, "atomicReplaceRetries": retries,
    }))
}

fn successor_golden(suite: &Suite) -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("project");
    let fixtures = suite.root.join(FIXTURES);
    copy_tree(&fixtures.join("project-successor"), &project)?;
    let before = inventory(&project)?;
    let run = process::capture(
        suite.command(&project).args([
            "watch",
            "--backend",
            "poll",
            "--validate",
            "--impact",
            "--json-lines",
            "--stop-after-runs",
            "1",
        ]),
        Instant::now() + COMMAND_TIMEOUT,
    )?;
    run.assert_success();
    let completed = run.completed()?.expect("completed successor cycle");
    let golden: Value = serde_json::from_slice(&fs::read(
        fixtures.join("golden/successor-result.product-1.3.9.json"),
    )?)?;
    assert_eq!(
        completed["result"], golden,
        "successor payload or version pins changed"
    );
    assert_inventory(&project, &before)?;
    let boundary: Value = serde_json::from_slice(&fs::read(
        fixtures.join("golden/platform-qualification.json"),
    )?)?;
    assert_eq!(
        boundary["deliveryEvidence"]["macos"],
        "native-runtime-unavailable-no-macos-host"
    );
    assert_eq!(boundary["crossCompilationIsRuntimeEvidence"], false);
    assert_eq!(boundary["windowsTestsAreMacosEvidence"], false);
    assert_eq!(
        boundary["requiredCiPlatforms"],
        json!(["ubuntu-latest", "windows-latest", "macos-latest"])
    );
    assert!(
        fs::read_to_string(suite.root.join("docs/target-protocol.md"))?
            .contains("platform-qualification.json")
    );
    Ok(())
}

fn main() -> io::Result<()> {
    let suite = Suite::discover()?;
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        #[cfg(feature = "watch-contract-probes")]
        [scenario] if scenario == "boundaries" => println!("{}", boundaries::verify(&suite)?),
        [scenario] if scenario == "consumers" => println!("{}", consumers::verify(&suite)?),
        #[cfg(feature = "watch-contract-probes")]
        [scenario] if scenario == "equivalence" => println!("{}", equivalence::verify(&suite)?),
        #[cfg(feature = "watch-contract-probes")]
        [scenario] if scenario == "platform" => println!("{}", platform_probe::verify(&suite)?),
        [scenario] if scenario == "faults" => {
            println!("{}", fault_recovery(&suite)?);
            let selected = selective_target(&suite, false)?;
            println!(
                "{}",
                json!({"ok": true, "platform": platform(), "selectiveTarget": selected})
            );
        }
        [scenario] if scenario == "successor" => {
            successor_golden(&suite)?;
            let selected = selective_target(&suite, true)?;
            println!(
                "{}",
                json!({
                    "ok": true, "platform": platform(), "successorGolden": true,
                    "selectiveTarget": selected, "macosRuntime": "not-claimed",
                })
            );
        }
        _ => {
            let scenarios = if cfg!(feature = "watch-contract-probes") {
                "boundaries|consumers|equivalence|faults|platform|successor"
            } else {
                "consumers|faults|successor"
            };
            return Err(io::Error::other(format!(
                "usage: watch-cli-probe {scenarios}"
            )));
        }
    }
    Ok(())
}
