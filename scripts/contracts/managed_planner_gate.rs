//! Rebuild the managed planner in two clean projects and execute its target tests.
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, physical_project_path, read_json_at, sha256,
    snapshot_files, Result,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

const PLANNER: &str = "tests/fixtures/managed/planner";
const MODEL: &str = "model/planner.model.json";
const OWNERSHIP: &str = "ownership.json";
const COVERAGE: &str = "coverage.json";
const CUSTODY: &str = ".lekalo/generated/manifests/managed/current";
const PLAN: &str = "plan.json";
const RULES: usize = 12;
const OUTPUTS: &[(&str, &str)] = &[
    (
        "apps/planner/gen/src/complete-task.ts",
        "expected/complete-task.ts",
    ),
    (
        "apps/planner/gen/src/focus-task.ts",
        "expected/focus-task.ts",
    ),
    (
        "apps/planner/gen/test/complete-task.test.ts",
        "expected/complete-task.test.ts",
    ),
    (
        "apps/planner/gen/test/focus-task.test.ts",
        "expected/focus-task.test.ts",
    ),
];
const LIMIT: u64 = 8 * 1024 * 1024;

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    for (name, bytes) in snapshot_files(source)? {
        let file = destination.join(name);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, bytes)?;
    }
    Ok(())
}

fn stage_primary(fixture: &Path, project: &Path) -> Result<()> {
    copy_tree(fixture, project)?;
    for generated in ["apps", ".lekalo"] {
        let folder = project.join(generated);
        if folder.is_dir() {
            fs::remove_dir_all(&folder)?;
        }
        assert!(!folder.exists(), "{generated} survives clean rebuild");
    }
    Ok(())
}

fn stage_twin(source: &Path, twin: &Path) -> Result<()> {
    fs::create_dir_all(twin)?;
    for name in [OWNERSHIP, COVERAGE, "lekalo.lock"] {
        fs::copy(source.join(name), twin.join(name))?;
    }
    for name in ["model", "lekalo", "adapters"] {
        let directory = source.join(name);
        if name != "adapters" || directory.exists() {
            copy_tree(&directory, &twin.join(name))?;
        }
    }
    Ok(())
}

struct Inputs {
    closure: BTreeMap<&'static str, String>,
    coverage: String,
}

impl Inputs {
    fn capture(project: &Path) -> Result<Self> {
        let mut closure = BTreeMap::new();
        for path in [MODEL, OWNERSHIP] {
            closure.insert(path, sha256(fs::read(project.join(path))?));
        }
        let mut coverage = read_json_at(project, COVERAGE)?;
        coverage.sort_all_objects();
        Ok(Self {
            closure,
            coverage: sha256(coverage.to_string()),
        })
    }

    fn verify(&self, plan: &Value) -> Result<()> {
        let closure = plan["inputClosure"]
            .as_array()
            .ok_or("Missing managed input closure")?
            .iter()
            .map(|pin| (pin["path"].as_str(), pin["digest"].as_str()))
            .collect::<BTreeMap<_, _>>();
        for (path, digest) in &self.closure {
            assert_eq!(
                closure.get(&Some(*path)),
                Some(&Some(digest.as_str())),
                "managed input pin moved: {path}"
            );
        }
        assert_eq!(plan["coverageDigest"], self.coverage);
        let outputs = plan["outputs"]
            .as_array()
            .ok_or("Missing managed output plan")?;
        assert_eq!(outputs.len(), OUTPUTS.len());
        assert!(outputs.iter().all(|output| output["action"] == "create"));
        Ok(())
    }
}

struct Rebuild<'a> {
    binary: &'a Path,
    project: &'a Path,
}

impl Rebuild<'_> {
    fn invoke(&self, args: &[&str], project: bool) -> Result<Value> {
        let mut command = Command::new(self.binary);
        command
            .args(["--json", "managed"])
            .args(args)
            .current_dir(self.project);
        if project {
            command.arg("--project").arg(self.project);
        }
        let output = capture_for(&mut command, LIMIT, Duration::from_secs(120))?;
        check_status(&output, args, 0)?;
        let receipt: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(receipt["status"], "valid", "{receipt}");
        Ok(receipt)
    }

    fn apply(&self, inputs: Option<&Inputs>) -> Result<Value> {
        let receipt = self.invoke(
            &[
                "plan",
                "--to",
                "managed",
                "--ownership",
                OWNERSHIP,
                "--coverage",
                COVERAGE,
                "--module",
                "planner",
                "--target",
                "node-typescript",
                "--input",
                MODEL,
            ],
            true,
        )?;
        let plan = &receipt["managed"]["plan"];
        if let Some(inputs) = inputs {
            inputs.verify(plan)?;
        }
        fs::write(
            self.project.join(PLAN),
            serde_json::to_string_pretty(plan)? + "\n",
        )?;
        let mut args = vec![
            "apply",
            "--plan",
            PLAN,
            "--coverage",
            COVERAGE,
            "--ownership",
            OWNERSHIP,
            "--confirm",
            plan["planDigest"]
                .as_str()
                .ok_or("Missing managed plan digest")?,
        ];
        if inputs.is_some() {
            args.extend(["--execution", "equivalence.json"]);
        }
        self.invoke(&args, true)
    }
}

fn run_generated(primary: &Path) -> Result<()> {
    // These are TypeScript target tests emitted by the selected runtime.
    for (path, _) in OUTPUTS
        .iter()
        .filter(|(path, _)| path.ends_with(".test.ts"))
    {
        let output = capture_for(
            Command::new("node").arg(primary.join(path)),
            LIMIT,
            Duration::from_secs(60),
        )?;
        check_status(&output, &[path], 0)?;
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-managed-e2e-")
        .tempdir()?;
    let scratch_path = physical_project_path(scratch.path())?;
    let fixture = root.join(PLANNER);
    let project = scratch_path.join("project");
    let twin = scratch_path.join("twin");
    let binary = checkout_binary()?;
    let inputs = Inputs::capture(&fixture)?;
    stage_primary(&fixture, &project)?;
    stage_twin(&project, &twin)?;
    let primary = Rebuild {
        binary: &binary,
        project: &project,
    };
    let companion = Rebuild {
        binary: &binary,
        project: &twin,
    };
    let (applied, twin_applied) = thread::scope(|threads| {
        let started = threads.spawn(|| companion.apply(None).map_err(|error| error.to_string()));
        let applied = primary.apply(Some(&inputs));
        let twin_applied = started.join().expect("managed twin worker panicked");
        (applied, twin_applied)
    });
    let applied = applied?;
    let twin_applied = twin_applied?;
    let current = fs::read_to_string(project.join(CUSTODY))?;
    let generation = current.trim();
    assert_eq!(applied["managed"]["generationDigest"], generation);
    assert_eq!(twin_applied["managed"]["generationDigest"], generation);
    for (generated, expected) in OUTPUTS {
        let expected = fs::read(fixture.join(expected))?;
        assert_eq!(
            fs::read(project.join(generated))?,
            expected,
            "primary output {generated}"
        );
        assert_eq!(
            fs::read(twin.join(generated))?,
            expected,
            "twin output {generated}"
        );
    }
    run_generated(&project)?;
    let verdict = primary.invoke(&["equivalence", "--evidence", "equivalence.json"], false)?;
    assert_eq!(verdict["managed"]["verdict"], "match");
    Ok(
        json!({"ok":true,"gate":"test-managed-planner-e2e","generation":generation,"registry":"0.8.0","rules":RULES}),
    )
}
