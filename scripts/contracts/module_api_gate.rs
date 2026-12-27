use crate::module_api_fixtures::copy_tree;
use lekalo_contract_gates::diagnostic_registry::{union, verify_live_union};
use lekalo_contract_gates::{
    capture_for, check_status, physical_project_path, sha256, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[path = "module_api_gate/admission.rs"]
mod admission;
#[path = "module_api_gate/boundaries.rs"]
mod boundaries;

const FIXTURE: &str = "tests/fixtures/module-api";
const REFERENCE: &str = "tests/fixtures/module-api/reference/tasks";
const BUNDLE: &str = "tests/fixtures/module-api/standalone/golden-bundle.json";
const AFTER: &str = "tests/fixtures/module-api/diff/golden-bundle-after.json";
const FAMILIES: &[&str] = &[
    "module-api",
    "module-public-contract",
    "module-api-report",
    "module-api-consumers",
    "module-api-diff",
    "module-api-lock",
    "module-consumer-context",
    "module-mapping-evidence",
];
const MODULE_RULES: &[&str] = &[
    "input-invalid",
    "version-unsupported",
    "symbol-not-exported",
    "import-undeclared",
    "public-private-exposure",
    "public-target-exposure",
    "cross-module-write-forbidden",
    "dependency-cycle",
    "consumer-incompatible",
    "version-policy-violation",
    "deprecation-window-violation",
    "evidence-incomplete",
    "lock-stale",
    "policy-denied",
];
const REGISTRY: &str = "contracts/diagnostic-registry.v0.8.0.json";

struct Gate<'a> {
    root: &'a Path,
    binary: PathBuf,
    _temp: tempfile::TempDir,
    scratch: PathBuf,
    projects: PathBuf,
    schemas: Contracts,
}

struct Run {
    doc: Value,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Run {
    fn payload(&self, name: &str) -> &Value {
        self.doc.get(name).unwrap_or(&self.doc["payload"][name])
    }
    fn code(&self, code: &str) -> bool {
        self.doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["code"] == code)
    }
}

impl<'a> Gate<'a> {
    fn open(root: &'a Path) -> Result<Self> {
        let binary = match env::var_os("LEKALO_MODULE_API_BIN") {
            Some(path) => std::path::absolute(path)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        if !binary.is_file() {
            return Err("binary-missing: cargo build --workspace --locked".into());
        }
        let schemas = Contracts::compile(
            FAMILIES
                .iter()
                .map(|family| {
                    SchemaResource::read(
                        root,
                        family,
                        &format!("{family}.schema.v0.8.0.json"),
                        None,
                    )
                })
                .collect::<Result<Vec<_>>>()?,
        )?;
        let temp = tempfile::Builder::new()
            .prefix("lekalo-module-api-gate-")
            .tempdir()?;
        let scratch = physical_project_path(temp.path())?;
        let projects = scratch.join("projects");
        Ok(Self {
            root,
            binary,
            _temp: temp,
            scratch,
            projects,
            schemas,
        })
    }

    fn read(&self, path: impl AsRef<Path>) -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(self.root.join(path))?)?)
    }

    fn fixture(&self, path: impl AsRef<Path>) -> Result<Value> {
        self.read(Path::new(FIXTURE).join(path))
    }

    fn project(&self, relative: &str, name: &str) -> Result<()> {
        copy_tree(&self.root.join(relative), &self.projects.join(name))
    }

    fn attachment(&self, project: &str, name: &str, value: &Value) -> Result<()> {
        fs::write(
            self.projects.join(project).join(name),
            serde_json::to_string_pretty(value)?,
        )?;
        Ok(())
    }

    fn temp(&self, name: &str, value: &Value) -> Result<PathBuf> {
        let path = self.scratch.join(name);
        fs::write(&path, serde_json::to_string_pretty(value)?)?;
        Ok(path)
    }

    fn run(&self, args: &[&str], exit: i32) -> Result<Run> {
        self.at(self.root, args, exit)
    }

    fn in_project(&self, args: &[&str], exit: i32) -> Result<Run> {
        self.at(&self.projects, args, exit)
    }

    fn at(&self, cwd: &Path, args: &[&str], exit: i32) -> Result<Run> {
        let output = capture_for(
            Command::new(&self.binary)
                .args(["--json", "--no-cache"])
                .args(args)
                .current_dir(cwd),
            64 * 1024 * 1024,
            Duration::from_secs(120),
        )?;
        check_status(&output, args, exit)?;
        let bytes = if matches!(exit, 1 | 5) {
            &output.stderr
        } else {
            &output.stdout
        };
        let doc = if bytes.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            serde_json::from_slice(bytes)?
        };
        Ok(Run {
            doc,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    fn validate(&self, family: &str, doc: &Value) -> Result<()> {
        self.schemas.validate(family, doc)
    }
}

fn path(path: &Path) -> &str {
    path.to_str().expect("UTF-8 probe path")
}

fn array<'a>(document: &'a Value, key: &str) -> Result<&'a [Value]> {
    document[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("Missing {key} array").into())
}

fn row<'a>(document: &'a Value, collection: &str, key: &str, value: &str) -> &'a Value {
    document[collection]
        .as_array()
        .expect("probe response collection")
        .iter()
        .find(|row| row[key] == value)
        .expect("probe response row")
}

fn row_mut<'a>(document: &'a mut Value, collection: &str, key: &str, value: &str) -> &'a mut Value {
    document[collection]
        .as_array_mut()
        .expect("probe input collection")
        .iter_mut()
        .find(|row| row[key] == value)
        .expect("probe input row")
}

fn sorted_unique<'a>(document: &'a Value, key: &str) -> Result<Vec<&'a str>> {
    let ids = array(document, key)?
        .iter()
        .map(|row| row["id"].as_str().ok_or("missing diagnostic ID"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert!(
        ids.windows(2).all(|pair| pair[0] < pair[1]),
        "sorted unique diagnostic IDs"
    );
    Ok(ids)
}

fn registry(gate: &Gate) -> Result<()> {
    let registry = gate.read(REGISTRY)?;
    assert_eq!(
        registry["schema_version"],
        "lekalo/diagnostic-registry/v0.8.0"
    );
    assert_eq!(registry["identity"], "dev.lekalo.diagnostic-registry@0.8.0");
    assert_eq!(registry["registry_version"], "0.8.0");
    assert_eq!(registry["closed"], true);
    let ids = sorted_unique(&registry, "entries")?;
    assert_eq!(
        ids.iter()
            .filter(|id| id.starts_with("module-api."))
            .count(),
        MODULE_RULES.len()
    );
    for (index, suffix) in MODULE_RULES.iter().enumerate() {
        let entry = row(&registry, "entries", "id", &format!("module-api.{suffix}"));
        assert_eq!(entry["code"], format!("LEK-MODULE-{:03}", index + 1));
    }
    for (id, field) in [
        ("version-unsupported", "subject"),
        ("import-undeclared", "producer"),
        ("dependency-cycle", "cycle"),
    ] {
        let entry = row(&registry, "entries", "id", &format!("module-api.{id}"));
        assert!(array(entry, "data_fields")?
            .iter()
            .any(|row| row["name"] == field));
    }
    let previous = gate.read("contracts/diagnostic-registry.v0.6.5.json")?;
    union(&previous, &registry)?;
    Ok(())
}

fn profiles(gate: &Gate) -> Result<()> {
    let profile = |name| gate.read(format!("contracts/validation-profile.{name}.v0.8.0.json"));
    let default = profile("default")?;
    let strict = profile("strict")?;
    for doc in [&default, &strict] {
        assert_eq!(doc["schema_version"], "lekalo/validation-profile/v0.8.0");
        assert_eq!(doc["identity"], "dev.lekalo.validation-profile@0.8.0");
        assert_eq!(doc["version"], "0.8.0");
        assert_eq!(doc["diagnostic_registry_version"], "0.8.0");
        let ids = sorted_unique(doc, "rules")?;
        for rule in MODULE_RULES {
            assert!(ids.contains(&format!("module-api.{rule}").as_str()));
        }
    }
    let default = array(&default, "rules")?;
    let strict = array(&strict, "rules")?;
    assert_eq!(default.len(), strict.len());
    let differences = default
        .iter()
        .zip(strict)
        .filter(|(left, right)| left != right)
        .map(|(left, _)| left)
        .collect::<Vec<_>>();
    assert_eq!(
        differences,
        [
            &json!({"id": "semantic.portable-target-reference", "enabled": true, "severity_override": "info"})
        ]
    );
    Ok(())
}

fn goldens(gate: &Gate) -> Result<()> {
    for (family, paths) in [
        (
            "module-api",
            &[
                "reference/tasks/module-api.json",
                "diff/before/module-api.json",
                "diff/after/module-api.json",
                "public-dependencies/module-api.json",
            ][..],
        ),
        ("module-api-report", &["valid/golden-report.json"]),
        (
            "module-public-contract",
            &[
                "standalone/golden-bundle.json",
                "diff/golden-bundle-before.json",
                "diff/golden-bundle-after.json",
                "public-dependencies/golden-bundle.json",
                "public-dependencies/golden-bundle-shared.json",
            ],
        ),
        (
            "module-api-consumers",
            &["standalone/golden-consumers.json"],
        ),
        (
            "module-api-lock",
            &[
                "lock/golden-lock.json",
                "public-dependencies/golden-lock.json",
            ],
        ),
        (
            "module-consumer-context",
            &[
                "standalone/golden-context.json",
                "standalone/golden-context-tiny.json",
                "public-dependencies/golden-context.json",
            ],
        ),
        (
            "module-mapping-evidence",
            &[
                "mapping/in-process/mapping-evidence.json",
                "mapping/service/mapping-evidence.json",
            ],
        ),
    ] {
        for file in paths {
            gate.validate(family, &gate.fixture(file)?)?;
        }
    }
    gate.validate(
        "module-api-diff",
        &gate.fixture("diff/golden-diff.json")?["moduleApiDiff"],
    )
}

fn canonical(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string()
}

fn seal(value: &mut Value, domain: &str) {
    value["digest"] = json!("");
    value["digest"] = json!(sha256(format!("{domain}\n{}", canonical(value))));
}

fn seal_bundle(bundle: &mut Value) {
    let mut projection = bundle.clone();
    projection["pins"] =
        json!({"modelVersion": "", "irDigest": "", "sourceRevision": {"state": "unknown"}});
    for export in array_mut(&mut projection, "exports") {
        export["version"] = json!(0);
        let operation = matches!(export["kind"].as_str(), Some("command" | "query"));
        export.as_object_mut().unwrap().retain(|key, value| {
            !value.is_null()
                && (value.as_array().is_none_or(|array| !array.is_empty())
                    || (operation && key == "errors"))
        });
    }
    for (key, field) in [
        ("exports", "export"),
        ("publicDependencies", "moduleId"),
        ("ports", "port"),
        ("capabilities", "capability"),
        ("deprecations", "export"),
    ] {
        if let Some(rows) = projection[key].as_array_mut() {
            rows.sort_by(|left, right| left[field].as_str().cmp(&right[field].as_str()));
        }
    }
    for (key, field) in [("publicDependencies", "exports"), ("ports", "operations")] {
        if let Some(rows) = projection[key].as_array_mut() {
            for row in rows {
                array_mut(row, field).sort_by(|left, right| left.as_str().cmp(&right.as_str()));
            }
        }
    }
    seal(&mut projection, "lekalo/module-public-contract/1");
    bundle["digest"] = projection["digest"].clone();
}

fn array_mut<'a>(document: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    document[key].as_array_mut().expect("probe input array")
}

type Check = (&'static str, fn(&Gate) -> Result<()>);

pub(super) fn verify(root: &Path) -> Result<Value> {
    verify_live_union(root)?;
    let gate = Gate::open(root)?;
    const CHECKS: &[Check] = &[
        ("union-registry-successor", registry),
        ("boundary-profiles", profiles),
        ("closed-schemas", goldens),
        ("reference-check-deterministic", boundaries::reference),
        ("visibility-strict-and-advisory", boundaries::visibility),
        ("writes-grants", boundaries::writes),
        ("portability-leak-refused", boundaries::portability),
        ("fatal-cycle-existing-rule", boundaries::cycles),
        ("certified-export", boundaries::export),
        ("consumer-snapshot", boundaries::consumers),
        ("lock-denial", boundaries::lock),
        ("diff-exact-partition", boundaries::diff),
        ("public-only-context", boundaries::context),
        ("mapping-conformance", boundaries::mapping),
        (
            "duplicate-keys-and-versions",
            boundaries::attachment_boundary,
        ),
        ("validate-seam", boundaries::validate_seam),
        ("read-only-producer", boundaries::read_only),
        (
            "r4-admission-and-policy-probes",
            admission::admission_policy,
        ),
        ("r5-closed-provenance-states", admission::provenance),
        (
            "r5-populated-public-dependencies",
            admission::public_dependencies,
        ),
        ("r6-lock-admission-grammar", admission::lock_grammar),
        (
            "r7-nonnullable-admission-and-optional-invariant",
            admission::nullable_admission,
        ),
    ];
    let mut checked = Vec::new();
    for (name, check) in CHECKS {
        check(&gate).map_err(|error| format!("{name}: {error}"))?;
        checked.push(name);
    }
    Ok(json!({
        "ok": true, "gate": "module-api-contracts", "schemas": FAMILIES.len(),
        "checks": checked.len(), "checked": checked,
    }))
}
