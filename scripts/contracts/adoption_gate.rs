use crate::adoption_schemas;
use lekalo_contract_gates::diagnostic_registry::{entries, verify_live_union, Registry};
use lekalo_contract_gates::{
    capture_for, check_status, physical_project_path, read_json_at, sha256, Contracts, Result,
    SchemaResource,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const FIXTURES: &str = "tests/fixtures/adoption";
const SCHEMAS: &[&str] = &[
    "adoption-analysis",
    "adoption-confirmation-plan",
    "adoption-patch",
    "adoption-refactor-plan",
    "adoption-verification",
    "adoption-receipt",
    "adoption-coverage",
    "adoption-status-report",
    "adoption-impact-report",
    "adoption-trace-report",
    "diagnostic-registry",
];
const CODES: &[(&str, &str)] = &[
    ("adoption.confirmation-required", "LEK-ADOPT-005"),
    ("adoption.evidence-incomplete", "LEK-ADOPT-006"),
    ("adoption.input-invalid", "LEK-ADOPT-001"),
    ("adoption.plan-stale", "LEK-ADOPT-004"),
    ("adoption.recovery-required", "LEK-ADOPT-008"),
    ("adoption.rollback-conflict", "LEK-ADOPT-009"),
    ("adoption.scope-refused", "LEK-ADOPT-003"),
    ("adoption.verification-failed", "LEK-ADOPT-007"),
    ("adoption.version-unsupported", "LEK-ADOPT-002"),
    ("adoption.writer-locked", "LEK-ADOPT-010"),
];
const COMMITTED: &[(&str, &str)] = &[
    ("adoption-patch", "refactor/candidate-patch.json"),
    ("adoption-patch", "refactor/faulty-candidate.json"),
    (
        "adoption-verification",
        "verification/verification-spec.json",
    ),
];
const SOURCE: &str = "src/tasks.mjs";
const COMMANDS: &str = "lekalo/modules/taskboard/commands.yaml";
const TARGET: &[&str] = &["--target", "node-typescript", "--profile", "default"];
const USE_CASE: &[&str] = &["--use-case", "complete_case"];
const MODULE: &[&str] = &["--module", "taskboard"];
const COMPLETE: &str = "taskboard.complete_task";
const REGISTER: &str = "taskboard.register_task";

fn schemas(root: &Path) -> Result<Contracts> {
    let resources = SCHEMAS
        .iter()
        .map(|name| {
            let file = format!("{name}.schema.v0.8.0.json");
            SchemaResource::read(
                root,
                name,
                &file,
                Some(format!("https://dev.lekalo/{file}")),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let schemas = Contracts::compile(resources)?;
    for (family, relative) in COMMITTED {
        let value = read_json_at(root, &format!("{FIXTURES}/{relative}"))?;
        schemas.validate(family, &value)?;
    }
    Ok(schemas)
}

fn registry(root: &Path, schemas: &Contracts) -> Result<usize> {
    let registry = Registry::load_at(root)?;
    schemas.validate("diagnostic-registry", &registry.successor)?;
    registry.assert_admitted_family("adoption.", CODES.len())?;
    registry.assert_family_codes("adoption.", CODES);
    let name = "contracts/diagnostic-registry.v0.6.4.json";
    let spec = format!("HEAD:{name}");
    let output = capture_for(
        Command::new("git").current_dir(root).args(["show", &spec]),
        64 * 1024 * 1024,
        Duration::from_secs(30),
    )?;
    check_status(&output, &["git", "show", &spec], 0)?;
    assert_eq!(
        output.stdout,
        fs::read(root.join(name))?,
        "frozen predecessor drift"
    );
    Ok(entries(&registry.successor).len())
}

fn fixture_binary(root: &Path, local_env: &str, home: &str, name: &str) -> Result<PathBuf> {
    let default = root
        .join(home)
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let path = if std::env::var("LEKALO_CI_RUNTIME").as_deref() == Ok("required") {
        default
    } else {
        std::env::var_os(local_env)
            .map(PathBuf::from)
            .unwrap_or(default)
    };
    let path = std::path::absolute(path)?;
    if !path.is_file() {
        return Err(format!(
            "Missing required adoption fixture executable: {}",
            path.display()
        )
        .into());
    }
    Ok(path)
}

// Keep the fixture copy read-only from the checked-out source and compare
// complete file bytes on the read-only analyze path.
fn files(root: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    fn walk(base: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = entry.path();
            if kind.is_dir() {
                walk(base, &path, files)?;
            } else if kind.is_file() {
                files.insert(path.strip_prefix(base)?.to_owned(), fs::read(path)?);
            } else {
                return Err(format!("Unexpected adoption fixture entry {}", path.display()).into());
            }
        }
        Ok(())
    }
    let mut snapshot = BTreeMap::new();
    walk(root, root, &mut snapshot)?;
    Ok(snapshot)
}

struct Suite {
    binary: PathBuf,
    scanner: PathBuf,
    project: PathBuf,
    stage: PathBuf,
    _temp: tempfile::TempDir,
}

impl Suite {
    fn new(root: &Path) -> Result<Self> {
        let binary = fixture_binary(root, "LEKALO_BIN", "target/debug", "lekalo")?;
        let scanner = fixture_binary(
            root,
            "LEKALO_TYPESCRIPT_SCAN_FIXTURE",
            "target/test-fixtures/debug",
            "typescript-scan-adapter",
        )?;
        let temp = tempfile::Builder::new()
            .prefix("lekalo-adoption-contracts-")
            .tempdir()?;
        let stage = physical_project_path(temp.path())?;
        let project = stage.join("proj");
        let source = root.join(FIXTURES).join("app");
        for relative in files(&source)?.keys() {
            let target = project.join(relative);
            fs::create_dir_all(target.parent().unwrap())?;
            fs::copy(source.join(relative), target)?;
        }
        Ok(Self {
            binary,
            scanner,
            project,
            stage,
            _temp: temp,
        })
    }

    fn run(&self, args: &[&str], expected: i32) -> Result<Output> {
        let output = capture_for(
            Command::new(&self.binary)
                .args(args)
                .current_dir(&self.project),
            64 * 1024 * 1024,
            Duration::from_secs(60),
        )?;
        check_status(&output, args, expected)?;
        Ok(output)
    }

    fn analyze(&self, scope: &[&str]) -> Result<Output> {
        let mut args = vec!["--no-cache", "--json", "adoption", "analyze"];
        args.extend_from_slice(scope);
        args.extend_from_slice(TARGET);
        args.extend_from_slice(&["--project", "."]);
        self.run(&args, 0)
    }

    fn confirm(
        &self,
        input: &str,
        definition: &str,
        preview: bool,
        expected: i32,
    ) -> Result<Output> {
        let mut args = vec![
            "--no-cache",
            "--json",
            "adoption",
            "confirm",
            "--analysis",
            input,
            "--definition",
            definition,
        ];
        if preview {
            args.push("--dry-run");
        }
        args.extend_from_slice(&["--project", "."]);
        self.run(&args, expected)
    }

    fn apply(&self, plan: &str, digest: &str, outcome: i32) -> Result<Output> {
        self.run(
            &[
                "--json",
                "adoption",
                "confirm",
                "--plan",
                plan,
                "--confirm",
                digest,
                "--project",
                ".",
            ],
            outcome,
        )
    }

    fn write(&self, name: &str, body: impl AsRef<[u8]>) -> Result<String> {
        let path = self.stage.join(name);
        fs::write(&path, body)?;
        Ok(path
            .into_os_string()
            .into_string()
            .map_err(|_| "adoption fixture path must be UTF-8")?)
    }
}

fn document(output: &Output) -> Result<Value> {
    let bytes = if matches!(output.status.code(), Some(1 | 5)) {
        &output.stderr
    } else {
        &output.stdout
    };
    Ok(serde_json::from_slice(bytes)?)
}

fn diagnostic(document: &Value, rule: Option<&str>, code: &str) {
    assert!(
        document["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["code"] == code && rule.is_none_or(|rule| entry["id"] == rule) }),
        "missing {code} in {document}"
    );
}

fn row<'a>(document: &'a Value, collection: &str, field: &str, expected: &str) -> &'a Value {
    document[collection]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[field] == expected)
        .unwrap_or_else(|| panic!("missing {expected} in {collection}"))
}

fn refusals(suite: &Suite, root: &Path, schemas: &Contracts) -> Result<()> {
    let unknown = document(&suite.run(
        &[
            "--no-cache",
            "--json",
            "adoption",
            "analyze",
            "--use-case",
            "missing_case",
            "--project",
            ".",
        ],
        3,
    )?)?;
    assert_eq!(unknown["status"], "denied");
    diagnostic(&unknown, Some("adoption.scope-refused"), "LEK-ADOPT-003");
    assert!(unknown["payload"]["candidates"]
        .as_array()
        .unwrap()
        .contains(&json!("complete_case")));
    let duplicate = suite.write(
        "duplicate.json",
        br#"{"id":"x","id":"y","symbol":"taskboard.complete_task"}"#,
    )?;
    suite.run(
        &[
            "--no-cache",
            "--json",
            "adoption",
            "analyze",
            "--use-case",
            "complete_case",
            "--project",
            ".",
        ],
        0,
    )?;
    diagnostic(
        &document(&suite.confirm(&duplicate, COMPLETE, false, 1)?)?,
        Some("adoption.input-invalid"),
        "LEK-ADOPT-001",
    );
    let use_case = read_json_at(
        root,
        &format!("{FIXTURES}/app/.lekalo/import/adoption/use-cases/complete_case.json"),
    )?;
    let foreign = json!({
        "schema_version": "lekalo/adoption-analysis/v0.2.16",
        "identity": "dev.lekalo.adoption-analysis@0.2.16", "id": use_case["id"], "symbol": use_case["symbol"]
    });
    let foreign = suite.write(
        "foreign-analysis.json",
        serde_json::to_vec_pretty(&foreign)?,
    )?;
    diagnostic(
        &document(&suite.confirm(&foreign, COMPLETE, false, 5)?)?,
        Some("adoption.version-unsupported"),
        "LEK-ADOPT-002",
    );

    let spec = read_json_at(
        root,
        &format!("{FIXTURES}/verification/verification-spec.json"),
    )?;
    for (name, field, replacement) in [
        ("nested-tool-digest", "digest", None),
        ("top-level-custody", "custody", None),
        (
            "baseline-not-a-digest",
            "baseline_source",
            Some("not-a-digest"),
        ),
        ("spec-not-a-digest", "spec", Some("not-a-digest")),
        ("empty-verification-token", "verification", Some("")),
    ] {
        let mut mutated = spec.clone();
        let object = if field == "digest" {
            &mut mutated["tool"]
        } else {
            &mut mutated
        };
        if let Some(value) = replacement {
            object[field] = json!(value);
        } else {
            assert!(object
                .as_object_mut()
                .unwrap()
                .shift_remove(field)
                .is_some());
        }
        assert!(
            schemas.validate("adoption-verification", &mutated).is_err(),
            "schema admitted {name}"
        );
        let path = suite.write(
            &format!("parity-{name}.json"),
            serde_json::to_vec_pretty(&mutated)?,
        )?;
        let args = [
            "--no-cache",
            "--json",
            "adoption",
            "refactor",
            "--use-case",
            "complete_case",
            "--target",
            "node-typescript",
            "--profile",
            "default",
            "--verification",
            &path,
            "--project",
            ".",
        ];
        diagnostic(&document(&suite.run(&args, 1)?)?, None, "LEK-ADOPT-001");
    }
    schemas.validate("adoption-verification", &spec)?;
    Ok(())
}

fn check_writes(plan: &Value) -> &Value {
    let writes = plan["writes"].as_array().unwrap();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0]["path"], COMMANDS);
    &writes[0]
}

fn select_and_confirm(suite: &Suite) -> Result<()> {
    let scanner = suite
        .scanner
        .to_str()
        .ok_or("adoption scanner path must be UTF-8")?;
    suite.run(
        &[
            "--json",
            "scan",
            "--target",
            "node-typescript",
            "--profile",
            "default",
            "--project",
            ".",
            scanner,
            "--scan-mjs",
        ],
        0,
    )?;
    let before = files(&suite.project)?;
    let output = suite.analyze(USE_CASE)?;
    let analysis = document(&output)?;
    assert_eq!(
        analysis["scope"],
        json!({"kind":"use-case","id":"complete_case"})
    );
    assert_eq!(analysis["module"]["id"], "taskboard");
    assert_eq!(analysis["module"]["proposed"], false);
    let completion = row(&analysis, "definitions", "id", COMPLETE);
    assert_eq!(completion["status"], "proposed");
    assert_eq!(completion["confidence"], "low");
    assert_eq!(completion["provenance"]["source"], "observed-index");
    assert_eq!(completion["provenance"]["path"], SOURCE);
    assert!(analysis["unknowns"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| { entry["subject"] == COMPLETE && entry["detail"] == "binding-inferred" }));
    let pins = analysis["pins"]["sources"].as_array().unwrap();
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0]["path"], SOURCE);
    assert_eq!(pins[0]["sha256"], sha256(&before[Path::new(SOURCE)]));
    assert!(
        analysis["pins"]["observed_index"].is_string() && analysis["pins"]["model"].is_string()
    );
    assert_eq!(
        files(&suite.project)?,
        before,
        "analysis wrote to its input tree"
    );
    let analysis = suite.write("analysis.json", output.stdout)?;
    let preview = suite.confirm(&analysis, COMPLETE, true, 0)?;
    let plan = document(&preview)?;
    check_writes(&plan);
    let plan_path = suite.write("confirmation-plan.json", preview.stdout)?;
    let digest = plan["plan"]
        .as_str()
        .ok_or("missing adoption plan digest")?;
    let receipt = document(&suite.apply(&plan_path, digest, 0)?)?;
    assert_eq!(receipt["outcome"], "completed");
    assert_eq!(receipt["phase"], "confirmation");
    assert!(suite
        .project
        .join(".lekalo/import/adoption/receipts")
        .join(&digest[7..39])
        .join(format!("{}.json", &digest[39..]))
        .is_file());
    diagnostic(
        &document(&suite.apply(&plan_path, &format!("sha256:{}", "0".repeat(64)), 3)?)?,
        None,
        "LEK-ADOPT-005",
    );

    let analyzed = document(&suite.analyze(USE_CASE)?)?;
    assert_eq!(
        row(&analyzed, "definitions", "id", COMPLETE)["status"],
        "confirmed"
    );
    diagnostic(
        &document(&suite.confirm(&analysis, COMPLETE, true, 1)?)?,
        None,
        "LEK-ADOPT-001",
    );
    let module = suite.write("module-analysis.json", suite.analyze(MODULE)?.stdout)?;
    let second = suite.confirm(&module, REGISTER, true, 0)?;
    let second_plan = document(&second)?;
    let write = check_writes(&second_plan);
    assert_eq!(write["action"], "replace");
    assert!(write["before"].is_string());
    let plan_path = suite.write("second-confirmation-plan.json", second.stdout)?;
    suite.apply(&plan_path, second_plan["plan"].as_str().unwrap(), 0)?;
    let commands = fs::read_to_string(suite.project.join(COMMANDS))?;
    let mut confirmed = commands
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("- id: taskboard."))
        .collect::<Vec<_>>();
    confirmed.sort_unstable();
    assert_eq!(confirmed, ["complete_task", "register_task"]);
    suite.analyze(USE_CASE)?;
    Ok(())
}

fn coverage_and_drift(suite: &Suite, schemas: &Contracts) -> Result<()> {
    let coverage = document(&suite.run(
        &[
            "--no-cache",
            "--json",
            "adoption",
            "coverage",
            "--module",
            "taskboard",
            "--project",
            ".",
        ],
        0,
    )?)?;
    schemas.validate("adoption-coverage", &coverage)?;
    let total: u64 = [
        "observed",
        "contracted-legacy",
        "contracted-new",
        "unbound",
        "conflicting",
    ]
    .iter()
    .map(|mode| coverage["counts"][*mode].as_u64().unwrap())
    .sum();
    let rows = coverage["rows"].as_array().unwrap();
    assert_eq!(rows.len() as u64, total);
    assert!(rows
        .iter()
        .filter(|row| row["symbol"] == COMPLETE)
        .all(|row| row["effective"] == "observed"));

    let source = suite.project.join(SOURCE);
    let mut bytes = fs::read(&source)?;
    bytes.extend_from_slice(b"\n// drifted\n");
    fs::write(source, bytes)?;
    suite.run(&["--json", "bindings", "audit", "--project", "."], 1)?;
    let drifted = document(&suite.analyze(USE_CASE)?)?;
    assert!(drifted["discrepancies"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| { entry["symbol"] == COMPLETE && entry["detail"] == "fingerprint-drift" }));
    assert_eq!(
        row(&drifted, "definitions", "id", COMPLETE)["status"],
        "confirmed"
    );
    Ok(())
}

pub fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    let suite = Suite::new(root)?;
    let schemas = schemas(root)?;
    let registry = registry(root, &schemas)?;
    adoption_schemas::generate(root, true)?;
    refusals(&suite, root, &schemas)?;
    select_and_confirm(&suite)?;
    coverage_and_drift(&suite, &schemas)?;
    Ok(json!({"ok":true,"gate":"adoption-contracts","registry":registry}))
}
