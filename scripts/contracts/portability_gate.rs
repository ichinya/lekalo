use crate::module_api_fixtures::copy_tree;
use crate::portability_fixtures;
use lekalo_contract_gates::diagnostic_registry::{union, verify_live_union};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, physical_project_path, read_json_at,
    separate_pattern_assertions, sha256, Contracts, Result, SchemaResource,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

#[path = "portability_gate/bounds.rs"]
mod bounds;
#[path = "portability_gate/oracle.rs"]
mod oracle;
#[path = "portability_gate/probes.rs"]
mod probes;

const ROOT: &str = "tests/fixtures/portability";
const RECIPE: &str = "contracts/portability-recipe.v0.8.0.json";
const TARGETS: &str = "config/portability-targets.json";
const EVIDENCE: &str = "reports/portability-evidence.json";
const REPORT_ARGS: &[&str] = &["--json", "portability", "--evidence", EVIDENCE];
const SCHEDULE: &str = "command:planner.schedule_calculate";
const READING: &str = "query:planner.count_focused";
const GO: &str = "go-service";
const PHP: &str = "php-laravel";

const SCHEMAS: &[(&str, &str)] = &[
    ("targets", "portability-targets.schema.v0.8.0.json"),
    ("evidence", "portability-evidence.schema.v0.8.0.json"),
    ("recipe", "portability-recipe.schema.v0.8.0.json"),
    ("report", "portability-report.schema.v0.8.0.json"),
    ("family", "portability-family.schema.v0.8.0.json"),
    ("receipt", "portability-receipt.schema.v0.8.0.json"),
    (
        "adapter-snapshot",
        "portability-adapter-snapshot.schema.v0.8.0.json",
    ),
    ("registry", "diagnostic-registry.schema.v0.8.0.json"),
    ("diagnostic", "diagnostic.schema.v0.2.16.json"),
];

const ARTIFACT_PATH: (&str, &str, &str) = (
    r"^(?!(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.[a-z0-9._-]*)?(?:/|$))[a-z0-9](?:[a-z0-9._-]{0,62}[a-z0-9])?(?:/(?!(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.[a-z0-9._-]*)?(?:/|$))[a-z0-9](?:[a-z0-9._-]{0,62}[a-z0-9])?)*$",
    r"^[a-z0-9](?:[a-z0-9._-]{0,62}[a-z0-9])?(?:/[a-z0-9](?:[a-z0-9._-]{0,62}[a-z0-9])?)*$",
    r"(?:^|/)(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$)",
);

struct Gate {
    fixtures: PathBuf,
    project: PathBuf,
    binary: PathBuf,
    schemas: Contracts,
}

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Project {
    fn read(&self, path: &str) -> Result<Value> {
        read_json_at(&self.root, path)
    }

    fn json(&self, path: &str, doc: &Value) -> Result<()> {
        self.write(path, serde_json::to_string_pretty(doc)? + "\n")
    }

    fn write(&self, path: &str, bytes: impl AsRef<[u8]>) -> Result<()> {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().ok_or("invalid probe output path")?)?;
        Ok(fs::write(path, bytes)?)
    }

    fn evidence(&self, mutate: impl FnOnce(&mut Value)) -> Result<()> {
        let mut evidence = self.read(EVIDENCE)?;
        mutate(&mut evidence);
        self.json(EVIDENCE, &evidence)
    }
}

impl Gate {
    fn new(root: &Path) -> Result<Self> {
        let fixtures = root.join(ROOT);
        let project = fixtures.join("planner");
        let binary = checkout_binary()?;
        if !binary.is_file() {
            return Err(format!("binary-missing: {}", binary.display()).into());
        }
        let resources = SCHEMAS
            .iter()
            .map(|(name, file)| {
                let mut resource = SchemaResource::read(root, name, file, None)?;
                separate_pattern_assertions(&mut resource.document, &[ARTIFACT_PATH]);
                Ok(resource)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            fixtures,
            project,
            binary,
            schemas: Contracts::compile(resources)?,
        })
    }

    fn scratch(&self) -> Result<Project> {
        let temp = tempfile::Builder::new()
            .prefix("lekalo-portability-")
            .tempdir()?;
        let root = physical_project_path(temp.path())?;
        copy_tree(&self.project, &root)?;
        Ok(Project { _temp: temp, root })
    }

    fn control(&self, input: &str) -> Result<Project> {
        let project = self.scratch()?;
        let target = if input.ends_with(".targets.json") {
            TARGETS
        } else {
            EVIDENCE
        };
        fs::copy(self.fixtures.join(input), project.root.join(target))?;
        Ok(project)
    }

    fn run(&self, cwd: &Path, args: &[&str], expected: i32) -> Result<Output> {
        self.run_limit(cwd, args, expected, 64 * 1024 * 1024)
    }

    fn run_limit(&self, cwd: &Path, args: &[&str], expected: i32, limit: u64) -> Result<Output> {
        let output = capture_for(
            Command::new(&self.binary).args(args).current_dir(cwd),
            limit,
            Duration::from_secs(120),
        )?;
        check_status(&output, args, expected)?;
        Ok(output)
    }

    fn report(&self, cwd: &Path, args: &[&str]) -> Result<Value> {
        let value: Value = serde_json::from_slice(&self.run(cwd, args, 0)?.stdout)?;
        value
            .get("portability")
            .cloned()
            .ok_or_else(|| "missing portability report".into())
    }

    fn refuses(&self, cwd: &Path, args: &[&str], exit: i32, reason: &str) -> Result<Output> {
        let output = self.run(cwd, args, exit)?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            text.contains("portability.input-invalid"),
            "missing diagnostic for {reason}: {text}"
        );
        assert!(
            text.contains(&format!("\"{reason}\"")),
            "expected refusal {reason}: {text}"
        );
        Ok(output)
    }
}

fn rows<'a>(doc: &'a Value, key: &str) -> &'a [Value] {
    doc[key].as_array().expect("probe response array")
}

fn edit_rows<'a>(doc: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    doc[key].as_array_mut().expect("probe input array")
}

fn find<'a>(doc: &'a Value, array: &str, key: &str, value: &str) -> &'a Value {
    rows(doc, array)
        .iter()
        .find(|row| row[key] == value)
        .expect("probe response row")
}

fn edit<'a>(doc: &'a mut Value, array: &str, key: &str, value: &str) -> &'a mut Value {
    edit_rows(doc, array)
        .iter_mut()
        .find(|row| row[key] == value)
        .expect("probe input row")
}

fn subject_row<'a>(
    report: &'a Value,
    subject: &str,
    destination: &str,
    dimension: &str,
) -> &'a Value {
    let subject = find(report, "subjects", "subject", subject);
    rows(subject, "rows")
        .iter()
        .find(|row| row["destination"] == destination && row["dimension"] == dimension)
        .expect("probe obligation row")
}

fn scoped<'a>(destination: &'a str, symbol: &'a str) -> [&'a str; 8] {
    [
        "--json",
        "portability",
        "--to",
        destination,
        "--symbol",
        symbol,
        "--evidence",
        EVIDENCE,
    ]
}

fn strict<'a>(args: &[&'a str]) -> Vec<&'a str> {
    args.iter().copied().chain(["--check"]).collect()
}

fn registry(root: &Path, gate: &Gate) -> Result<(usize, usize)> {
    let predecessor = read_json_at(root, "contracts/diagnostic-registry.v0.6.5.json")?;
    let successor = read_json_at(root, "contracts/diagnostic-registry.v0.8.0.json")?;
    gate.schemas.validate("registry", &successor)?;
    assert_eq!(
        successor["identity"],
        "dev.lekalo.diagnostic-registry@0.8.0"
    );
    assert_eq!(successor["registry_version"], "0.8.0");
    union(&predecessor, &successor)?;
    let entries = rows(&successor, "entries");
    let family = entries
        .iter()
        .filter(|row| {
            row["id"]
                .as_str()
                .unwrap_or_default()
                .starts_with("portability.")
        })
        .count();
    let codes = [
        "input-invalid",
        "version-unsupported",
        "evidence-incomplete",
        "mapping-partial",
        "capability-unsupported",
        "implementation-required",
        "behavior-loss",
        "analysis-incomplete",
        "check-denied",
    ];
    assert_eq!(family, codes.len());
    for (index, suffix) in codes.iter().enumerate() {
        let entry = find(
            &successor,
            "entries",
            "id",
            &format!("portability.{suffix}"),
        );
        assert_eq!(entry["code"], format!("LEK-PORT-{:03}", index + 1));
        assert_eq!(entry["lifecycle"], "active");
    }
    Ok((entries.len(), family))
}

fn fixture_pins(root: &Path, gate: &Gate) -> Result<String> {
    let recipe_bytes = fs::read(root.join(RECIPE))?;
    let recipe: Value = serde_json::from_slice(&recipe_bytes)?;
    gate.schemas.validate("recipe", &recipe)?;
    let recipe_digest = sha256(recipe_bytes);
    assert_eq!(recipe["schemaVersion"], "lekalo/portability-recipe/v0.8.0");
    assert_eq!(recipe["classification"]["precedence"][0], "unsupported");
    let targets = read_json_at(&gate.project, TARGETS)?;
    let evidence = read_json_at(&gate.project, EVIDENCE)?;
    gate.schemas.validate("targets", &targets)?;
    gate.schemas.validate("evidence", &evidence)?;
    assert_eq!(evidence["recipeRef"]["digest"], recipe_digest);
    let family = find(&evidence, "families", "family", "implementation");
    assert_eq!(
        family["digest"],
        sha256(fs::read(gate.project.join("reports/implementation.json"))?)
    );
    Ok(recipe_digest)
}

#[derive(Deserialize)]
struct Control<'a>(&'a str, &'a str, i32, Option<bool>);

fn static_controls(gate: &Gate) -> Result<usize> {
    let cases: Vec<Control> =
        serde_json::from_str(include_str!("portability_gate/refusal-controls.json"))?;
    for Control(input, reason, exit, valid) in &cases {
        let project = gate.control(input)?;
        gate.refuses(&project.root, REPORT_ARGS, *exit, reason)
            .map_err(|error| format!("{input}: {error}"))?;
        if let Some(valid) = valid {
            let (path, schema) = if input.ends_with(".targets.json") {
                (TARGETS, "targets")
            } else {
                (EVIDENCE, "evidence")
            };
            let document = project.read(path)?;
            assert_eq!(
                gate.schemas.validate(schema, &document).is_ok(),
                *valid,
                "{input}: schema admission"
            );
        }
    }
    Ok(cases.len())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    let gate = Gate::new(root)?;
    let recipe = fixture_pins(root, &gate)?;
    let (registry_entries, portability_codes) = registry(root, &gate)?;
    portability_fixtures::generate(root, true)?;

    let fresh = gate.run(&gate.project, REPORT_ARGS, 0)?.stdout;
    assert_eq!(fresh, gate.run(&gate.project, REPORT_ARGS, 0)?.stdout);
    assert_eq!(
        fresh,
        fs::read(gate.fixtures.join("golden/report.envelope.json"))?
    );
    let denied = gate.run(&gate.project, &strict(REPORT_ARGS), 3)?.stdout;
    assert_eq!(
        denied,
        fs::read(gate.fixtures.join("golden/check-denied.envelope.json"))?
    );
    let valid: Value = serde_json::from_slice(&fresh)?;
    let report = &valid["portability"];
    gate.schemas.validate("report", report)?;
    assert_eq!(report["recipeRef"]["digest"], recipe);
    oracle::verify(&gate, report)?;
    let controls = static_controls(&gate)?;
    probes::verify(&gate)?;
    bounds::verify(&gate)?;

    let denied: Value = serde_json::from_slice(&denied)?;
    assert_eq!(denied["status"], "denied");
    assert!(rows(&denied, "reasonCodes").contains(&json!("portability.check-denied")));
    let preserved = &denied["payload"]["portability"];
    assert_eq!(
        preserved["schemaVersion"],
        "lekalo/portability-report/v0.8.0"
    );
    gate.schemas.validate("report", preserved)?;
    Ok(json!({
        "ok": true, "gate": "portability-contracts", "schemas": SCHEMAS.len(),
        "registryEntries": registry_entries, "portabilityCodes": portability_codes,
        "subjects": rows(report, "subjects").len(),
        "planningRows": rows(&report["migrationSurface"], "rows").len(), "controls": controls,
    }))
}
