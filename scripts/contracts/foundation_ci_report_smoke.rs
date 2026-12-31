use crate::{foundation_format::copy_fixture, schema_names_at};
use lekalo_contract_gates::{capture, check_status, checkout_binary, sha256, Contracts, Result};
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

const FIXTURE: &str = "tests/fixtures/loader/valid-direct-visibility";
const REPORT: &str = "ci-report";

fn run(
    binary: &Path,
    project: &Path,
    args: &[&str],
    path: Option<&Path>,
    format: Option<&str>,
) -> Result<Output> {
    let mut command = Command::new(binary);
    command.current_dir(project).args(args);
    if let Some(path) = path {
        command.arg("--report-file").arg(path);
        if let Some(format) = format {
            command.args(["--report-format", format]);
        }
        command.args(["--project", "."]);
    }
    capture(&mut command, 4 * 1024 * 1024)
}

fn inspect(schemas: &Contracts, file: &Path, verdict: &str, success: bool) -> Result<Value> {
    let report: Value = serde_json::from_slice(&fs::read(file)?)?;
    schemas.validate(REPORT, &report)?;
    let evaluation = &report["evaluation"];
    if evaluation["verdict"] != verdict
        || evaluation["exitCode"]
            .as_i64()
            .is_none_or(|code| (code == 0) != success)
    {
        return Err(format!(
            "{} did not report {verdict} with the expected exit",
            file.display()
        )
        .into());
    }
    Ok(report)
}

pub(super) fn verify(root: &Path, reports: &Path) -> Result<Value> {
    let binary = checkout_binary()?;
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let project = tempfile::Builder::new()
        .prefix("ci-report-smoke-")
        .tempdir_in(target)?;
    copy_fixture(&root.join(FIXTURE), project.path())?;
    fs::create_dir_all(reports)?;
    let schemas = schema_names_at(root, &[(REPORT, "ci-report.schema.v0.6.3.json")])?;

    let args = ["--version"];
    check_status(&run(&binary, project.path(), &args, None, None)?, &args, 0)?;
    let args = ["--json", "validate"];
    let formats = [
        ("validate.json", None),
        ("validate.sarif", Some("sarif")),
        ("validate.junit.xml", Some("junit")),
        ("validate.md", Some("md")),
    ];
    for (name, format) in formats {
        let output = run(
            &binary,
            project.path(),
            &args,
            Some(&reports.join(name)),
            format,
        )?;
        check_status(&output, &args, 0)?;
    }
    let ready = inspect(&schemas, &reports.join("validate.json"), "ready", true)?;

    let blocked_path = reports.join("readiness.json");
    let blocked = run(
        &binary,
        project.path(),
        &["--json", "readiness", "--phase", "release", "--check"],
        Some(&blocked_path),
        None,
    )?;
    if blocked.status.code().is_none_or(|code| code == 0) {
        return Err("blocked readiness --check must return a nonzero exit".into());
    }
    let mut envelope = tempfile::NamedTempFile::new_in(reports)?;
    envelope.write_all(&blocked.stdout)?;
    envelope.write_all(&blocked.stderr)?;
    envelope.persist(reports.join("readiness-envelope.txt"))?;
    inspect(&schemas, &blocked_path, "blocked", false)?;

    let digest = sha256(serde_json::to_string(&ready)? + "\n");
    Ok(json!({"ok":true, "gate":"ci-report-smoke", "reportFiles":6, "validateDigest":digest}))
}
