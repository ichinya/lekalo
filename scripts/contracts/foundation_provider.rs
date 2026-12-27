use crate::{canonical, foundation_format::copy_fixture, schema_names_at};
use lekalo_contract_gates::{
    capture, check_status, checkout_binary, read_json_at, sha256, Contracts, Result,
};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const GOLDEN: &str = "tests/fixtures/provider/describe.v0.8.0.golden.json";
const PREDECESSOR: &str = "tests/fixtures/provider/describe.golden.json";
const REPORTED: &str = "tests/fixtures/provider/drift-reported.golden.json";
const PROVIDER: &str = "provider-capabilities";
const LEGACY: &str = "provider-predecessor";
const VALIDATION: &str = "validation-report";
const DRIFT: &str = "generate-check";
const SCHEMAS: &[(&str, &str)] = &[
    (PROVIDER, "provider-capabilities.schema.v0.8.0.json"),
    (LEGACY, "provider-capabilities.schema.v0.6.4.json"),
    (VALIDATION, "validation-report.schema.v0.6.4.json"),
    (DRIFT, "generate-check-receipt.schema.v0.6.3.json"),
];
const OPERATIONS: &[(&str, &str)] = &[
    ("context", "lekalo/context-result/v0.8.0"),
    ("doctor", "lekalo/doctor/v0.3.2"),
    ("drift", "lekalo/generate-check/v0.6.3"),
    ("generate", "lekalo/orchestration/v0.2.16"),
    ("impact", "lekalo/impact/v0.2.16"),
    ("readiness", "lekalo/doctor/v0.3.2"),
    ("status", "lekalo/doctor/v0.3.2"),
    ("trace.assess", "lekalo/trace-assessment/v0.6.4"),
    ("trace.export", "lekalo/trace-manifest/v0.2.16"),
    ("validate", "lekalo/validation-report/v0.6.4"),
    ("verify", "lekalo/orchestration/v0.2.16"),
];
const PINS: &[&str] = &[
    "lekalo/context-result/v0.8.0",
    "lekalo/context/v0.2.16",
    "lekalo/context/v0.8.0",
    "lekalo/diagnostic/v0.2.16",
    "lekalo/doctor/v0.3.2",
    "lekalo/generate-check/v0.6.3",
    "lekalo/impact/v0.2.16",
    "lekalo/orchestration/v0.2.16",
    "lekalo/trace-assessment/v0.6.4",
    "lekalo/trace-manifest/v0.2.16",
    "lekalo/trace-validation-evidence/v0.6.4",
    "lekalo/validation-profile/v0.6.4",
    "lekalo/validation-report/v0.6.4",
];

fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(json!({"ok": false, "gate": PROVIDER, "reason": reason})
            .to_string()
            .into());
    }
    Ok(())
}

fn check_golden(root: &Path, schemas: &Contracts) -> Result<Value> {
    schemas.validate(LEGACY, &read_json_at(root, PREDECESSOR)?)?;
    let bytes = fs::read_to_string(root.join(GOLDEN))?;
    let golden: Value = serde_json::from_str(&bytes)?;
    schemas.validate(PROVIDER, &golden)?;
    let manifest = &golden["manifest"];
    require(
        manifest["schemaVersion"] == "lekalo/workflow-provider/v0.8.0"
            && manifest["identity"] == "dev.lekalo.workflow-provider@0.8.0"
            && manifest["productVersion"] == "0.8.0",
        "golden manifest identity",
    )?;
    let operations = manifest["operations"]
        .as_array()
        .ok_or("missing provider operations")?;
    require(operations.len() == OPERATIONS.len(), "operation vocabulary")?;
    for (operation, &(id, schema)) in operations.iter().zip(OPERATIONS) {
        require(operation["id"] == id, "operation vocabulary and order")?;
        let generate = id == "generate";
        let effect = if generate {
            "generated-artifacts"
        } else {
            "read-only"
        };
        require(
            operation["effect"] == effect && operation["requiresAdapter"] == generate,
            &format!("{id} operation effect"),
        )?;
        require(
            operation["outputSchema"] == schema,
            &format!("{id} operation schema pin"),
        )?;
    }
    let schema_pins = manifest["schemaPins"]
        .as_array()
        .ok_or("missing provider schema pins")?;
    let mut pins: Vec<_> = schema_pins
        .iter()
        .filter_map(|pin| pin["schemaVersion"].as_str())
        .collect();
    pins.sort_unstable();
    require(pins == PINS, "schema pin inventory")?;

    let mut body = manifest.clone();
    body.as_object_mut()
        .ok_or("missing provider manifest")?
        .shift_remove("manifestDigest");
    require(
        manifest["manifestDigest"] == sha256(canonical(&body)),
        "manifest digest",
    )?;
    require(
        !bytes.contains('\\') && !bytes.to_ascii_lowercase().contains("timestamp"),
        "host identity in golden",
    )?;
    Ok(golden)
}

fn run(binary: &Path, cwd: &Path, args: &[&str]) -> Result<Output> {
    let output = capture(
        Command::new(binary).current_dir(cwd).args(args),
        1024 * 1024,
    )?;
    check_status(&output, args, 0)?;
    Ok(output)
}

fn check_discovery(binary: &Path, work: &Path, golden: &Value) -> Result<()> {
    let empty = work.join("empty");
    fs::create_dir(&empty)?;
    let output = run(binary, &empty, &["provider", "describe", "--json"])?;
    require(output.stderr.is_empty(), "live describe stderr")?;
    let live: Value = serde_json::from_slice(&output.stdout)?;
    require(
        serde_json::to_string(&live)? == serde_json::to_string(golden)?,
        "live describe differs from golden",
    )?;
    require(
        fs::read_dir(empty)?.next().is_none(),
        "live describe wrote files",
    )
}

fn check_validation(binary: &Path, root: &Path, work: &Path, schemas: &Contracts) -> Result<()> {
    let work = work.join("validation");
    let fixtures = [
        ("base", "tests/fixtures/validation/valid/base"),
        (
            "warn",
            "tests/fixtures/validation/warning/portable-target-reference",
        ),
        (
            "classification-0",
            "tests/fixtures/classification/invalid/unclosed-policy",
        ),
        (
            "classification-1",
            "tests/fixtures/classification/invalid/expired-public-grant",
        ),
    ];
    for (name, fixture) in fixtures {
        copy_fixture(&root.join(fixture), &work.join(name))?;
    }
    for (name, _) in fixtures {
        let output = run(
            binary,
            &work,
            &["validate", "--no-cache", "--json", "--project", name],
        )?;
        let receipt: Value = serde_json::from_slice(&output.stdout)?;
        schemas
            .validate(VALIDATION, &receipt)
            .map_err(|error| format!("{name} validation receipt: {error}"))?;
        let diagnostics = &receipt["diagnostics"];
        match name {
            "base" => require(
                !work.join(name).join(".lekalo").exists(),
                "validate materialized .lekalo",
            )?,
            "warn" => require(
                diagnostics.as_array().is_some_and(|rows| !rows.is_empty()),
                "missing warning diagnostics",
            )?,
            _ => require(
                diagnostics[0]["severity"] == "error",
                "missing classification error finding",
            )?,
        }
    }
    Ok(())
}

fn check_drift(binary: &Path, root: &Path, work: &Path, schemas: &Contracts) -> Result<()> {
    let work = work.join("drift");
    copy_fixture(
        &root.join("tests/fixtures/orchestration/project"),
        &work.join("project"),
    )?;
    run(binary, &work, &["lock", "--json", "--project", "project"])?;
    let output = run(
        binary,
        &work,
        &["generate", "--check", "--json", "--project", "project"],
    )?;
    let clean: Value = serde_json::from_slice(&output.stdout)?;
    schemas.validate(DRIFT, &clean)?;
    require(clean["verdict"] == "clean", "live drift verdict")?;

    let reported = read_json_at(root, REPORTED)?;
    require(
        reported["verdict"] == "reported"
            && reported["findings"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
        "reported drift verdict or findings",
    )?;
    require(
        !serde_json::to_string(&reported)?.contains('\\'),
        "host identity in reported drift",
    )?;
    schemas.validate(DRIFT, &reported)
}

pub(super) fn verify(root: &Path, require_binary: bool) -> Result<Value> {
    let schemas = schema_names_at(root, SCHEMAS)?;
    let golden = check_golden(root, &schemas)?;
    let binary = checkout_binary()?;
    if !binary.is_file() {
        let detail = format!(
            "run: cargo build -p lekalo-cli --locked ({})",
            binary.display()
        );
        if require_binary {
            return Err(detail.into());
        }
        return Ok(
            json!({"ok": true, "gate": PROVIDER, "checks": 7, "skipped": "live-binary", "detail": detail}),
        );
    }
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let work = tempfile::Builder::new()
        .prefix("provider-describe-probe-")
        .tempdir_in(target)?;
    check_discovery(&binary, work.path(), &golden)?;
    check_validation(&binary, root, work.path(), &schemas)?;
    check_drift(&binary, root, work.path(), &schemas)?;
    Ok(json!({"ok": true, "gate": PROVIDER, "checks": 15, "validator": "boon"}))
}
