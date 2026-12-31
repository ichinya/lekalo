use crate::golden_catalog::{rows, word, Case, Suite};
use lekalo_contract_gates::{capture_for, sha256, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use std::{env, fs};

pub(super) const USAGE: &str =
    "usage: golden-fixture-gates run [--case <id>]... [--verify] [--out <dir>]";

pub(super) fn producer(role: &str) -> Option<&'static [&'static str]> {
    Some(match role {
        "load-envelope" => &["load", "--json", "--project"],
        "ir-envelope" => &["load", "--ir", "--spans", "--json", "--project"],
        "validate-strict-envelope" => &["validate", "--strict", "--json", "--project"],
        "validate-envelope" => &["validate", "--json", "--project"],
        "graph-envelope" => &["--json", "graph", "export", "--project"],
        _ => return None,
    })
}

#[derive(Default)]
pub(super) struct Options {
    selected: Vec<String>,
    pub verify: bool,
    destination: Option<PathBuf>,
}

impl Options {
    pub(super) fn parse(args: &[String]) -> Result<Self> {
        let mut options = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--case" => options
                    .selected
                    .push(args.next().ok_or("--case requires a case id")?.clone()),
                "--verify" => options.verify = true,
                "--out" => {
                    options.destination = Some(args.next().ok_or("--out requires a path")?.into())
                }
                unknown => return Err(format!("unknown golden runner argument: {unknown}").into()),
            }
        }
        Ok(options)
    }
}

struct Project {
    name: String,
    role: String,
}

struct Runner<'a> {
    root: &'a Path,
    binary: PathBuf,
    timeout_ms: u64,
    verify: bool,
    outcomes: Vec<Value>,
}

pub(super) fn binary(root: &Path) -> Result<PathBuf> {
    Ok(
        match env::var_os("LEKALO_GOLDEN_BINARY").or_else(|| env::var_os("LEKALO_BIN")) {
            Some(path) => std::path::absolute(path)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        },
    )
}

fn failure(errors: impl serde::Serialize) -> (bool, Value) {
    (
        false,
        json!({"ok": false, "gate": "golden-run", "errors": errors}),
    )
}

pub(super) fn output_directory(root: &Path, path: &Path) -> Result<(PathBuf, PathBuf)> {
    let path = std::path::absolute(path)?;
    let fixtures = fs::canonicalize(root.join("tests/fixtures"))?;
    let parent = path
        .ancestors()
        .find_map(|prefix| fs::canonicalize(prefix).ok())
        .ok_or("golden runner output has no existing ancestor")?;
    if parent.starts_with(&fixtures) {
        return Err("golden runner output must be outside tests/fixtures".into());
    }
    fs::create_dir_all(&path)?;
    let sandbox = fs::canonicalize(&path)?;
    if sandbox.starts_with(&fixtures) {
        return Err("golden runner output must be outside tests/fixtures".into());
    }
    Ok((sandbox, path))
}

pub(super) fn run(root: &Path, options: Options) -> Result<(bool, Value)> {
    let suite = Suite::load(root)?;
    if !suite.errors.is_empty() {
        return Ok(failure(suite.errors));
    }
    let cases: Vec<_> = suite
        .cases
        .iter()
        .filter(|case| options.selected.is_empty() || options.selected.contains(&case.id))
        .collect();
    if !options.selected.is_empty() && cases.len() != options.selected.len() {
        return Ok(failure([
            json!({"reason": "unknown-case", "asked": options.selected}),
        ]));
    }
    let binary = binary(root)?;
    if !binary.is_file() {
        return Ok(failure([
            json!({"reason": "binary-missing", "hint": "cargo build -p lekalo-cli --locked"}),
        ]));
    }

    let temporary;
    let (sandbox, report_path) = match options.destination {
        Some(path) => {
            let (sandbox, path) = output_directory(root, &path)?;
            (sandbox, json!(path))
        }
        None => {
            temporary = tempfile::Builder::new()
                .prefix("lekalo-golden-run-")
                .tempdir()?;
            (fs::canonicalize(temporary.path())?, json!("(temp)"))
        }
    };
    let mut runner = Runner {
        root,
        binary,
        timeout_ms: suite.timeout_ms,
        verify: options.verify,
        outcomes: Vec::new(),
    };
    for case in cases {
        runner.case(case, &sandbox)?;
    }
    let failures: Vec<_> = runner
        .outcomes
        .iter()
        .filter(|o| {
            matches!(o["status"].as_str(), Some("gate-error" | "byte-drift"))
                || o.get("wanted").is_some()
        })
        .collect();
    if !failures.is_empty() {
        return Ok(failure(failures));
    }
    let cases = runner
        .outcomes
        .iter()
        .filter_map(|row| row["caseId"].as_str())
        .collect::<BTreeSet<_>>();
    let byte_compared = runner
        .outcomes
        .iter()
        .filter(|row| row["status"] == "byte-identical")
        .count();
    Ok((
        true,
        json!({
            "ok": true, "gate": "golden-run", "verify": runner.verify, "cases": cases.len(),
            "byteCompared": byte_compared, "sandbox": report_path, "outcomes": runner.outcomes,
        }),
    ))
}

pub(super) fn copy(source: &Path, target: &Path) -> Result<()> {
    let kind = fs::symlink_metadata(source)?.file_type();
    if fs::symlink_metadata(target).is_ok_and(|entry| entry.file_type().is_symlink()) {
        return Err(format!(
            "golden runner output contains a symbolic link: {}",
            target.display()
        )
        .into());
    }
    if kind.is_dir() {
        fs::create_dir_all(target)?;
        for child in fs::read_dir(source)? {
            let child = child?;
            copy(&child.path(), &target.join(child.file_name()))?;
        }
    } else if kind.is_file() {
        let staging =
            tempfile::NamedTempFile::new_in(target.parent().ok_or("missing output parent")?)?;
        fs::copy(source, staging.path())?;
        staging.persist(target)?;
    } else {
        return Err(format!(
            "golden runner input is not a regular file or directory: {}",
            source.display()
        )
        .into());
    }
    Ok(())
}

pub(super) fn stage_projects(
    root: &Path,
    case: &Case,
    sandbox: &Path,
    limit: Option<usize>,
) -> Result<Vec<(String, String)>> {
    if fs::symlink_metadata(sandbox).is_ok_and(|data| data.file_type().is_symlink()) {
        return Err(format!(
            "golden case sandbox contains a symbolic link: {}",
            sandbox.display()
        )
        .into());
    }
    fs::create_dir_all(sandbox)?;
    let case_directory = case.path.rsplit_once('/').map_or("", |(parent, _)| parent);
    let prefix = format!("{case_directory}/");
    let mut projects = Vec::new();
    for input in rows(&case.descriptor, "inputs")
        .iter()
        .filter(|input| input["role"] == "project")
        .take(limit.unwrap_or(usize::MAX))
    {
        let path = word(&input["path"]);
        let suffix = path.strip_prefix(&prefix);
        let role = match suffix {
            Some("trigger") => "trigger",
            Some("non-trigger") => "non-trigger",
            _ => "project",
        };
        let name = suffix.map_or_else(|| "project".to_owned(), |path| path.replace('/', "-"));
        copy(&root.join(path), &sandbox.join(&name))?;
        projects.push((role.to_owned(), name));
    }
    Ok(projects)
}

pub(super) struct Validation {
    pub status: Value,
    pub exit: Option<i32>,
    pub reason_codes: Vec<Value>,
    pub wanted: Value,
    pub passed: bool,
    pub stdout_digest: String,
    pub stderr_digest: String,
}

pub(super) fn validation(
    binary: &Path,
    case: &Case,
    role: &str,
    name: &str,
    sandbox: &Path,
    timeout: Duration,
) -> Result<std::result::Result<Validation, String>> {
    let output = capture_for(
        Command::new(binary)
            .args(["--no-cache", "validate", "--json", "--project", name])
            .current_dir(sandbox),
        16 * 1024 * 1024,
        timeout,
    )?;
    let stdout_digest = sha256(&output.stdout);
    let stderr_digest = sha256(&output.stderr);
    let mut envelope = output.stdout;
    envelope.extend(output.stderr);
    let text = String::from_utf8_lossy(&envelope);
    let envelope: Value = match serde_json::from_str(text.trim()) {
        Ok(value) => value,
        Err(_) => return Ok(Err(text.trim().chars().take(120).collect())),
    };
    let expected = &case.descriptor["expectation"];
    let reason_codes = rows(expected, "reasonCodes");
    let (status, exit, expected_codes) = match role {
        "non-trigger" => ("valid", 0, [].as_slice()),
        "trigger" => (
            expected["status"].as_str().unwrap_or("invalid"),
            expected["exit"].as_i64().unwrap_or(1),
            reason_codes,
        ),
        _ => (
            expected["status"].as_str().unwrap_or("valid"),
            expected["exit"].as_i64().unwrap_or(0),
            reason_codes,
        ),
    };
    let codes = rows(&envelope, "reasonCodes");
    let witness = expected
        .get("witnessRule")
        .filter(|value| !value.is_null())
        .or_else(|| reason_codes.first());
    let passed = envelope["status"] == status
        && output.status.code().map(i64::from) == Some(exit)
        && expected_codes
            .first()
            .map_or_else(|| codes.is_empty(), |first| codes.contains(first))
        && (role != "non-trigger" || witness.is_none_or(|rule| !codes.contains(rule)));
    Ok(Ok(Validation {
        status: envelope["status"].clone(),
        exit: output.status.code(),
        reason_codes: codes.to_vec(),
        wanted: json!({"status": status, "exit": exit, "reasonCodes": expected_codes}),
        passed,
        stdout_digest,
        stderr_digest,
    }))
}

impl Runner<'_> {
    fn capture(&self, arguments: &[&str], sandbox: &Path, timeout: Duration) -> Result<Output> {
        capture_for(
            Command::new(&self.binary)
                .args(arguments)
                .current_dir(sandbox),
            16 * 1024 * 1024,
            timeout,
        )
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.outcomes
            .push(json!({"caseId": "internal", "status": "gate-error", "message": message.into()}));
    }

    fn case(&mut self, case: &Case, sandbox: &Path) -> Result<()> {
        let sandbox = sandbox.join(case.id.replace('.', "-"));
        let projects: Vec<_> = stage_projects(self.root, case, &sandbox, None)?
            .into_iter()
            .map(|(role, name)| Project { role, name })
            .collect();
        if projects.is_empty() {
            self.fail(format!("{}: at least one project input required", case.id));
            return Ok(());
        }
        let timeout = Duration::from_millis(
            case.descriptor["timeoutMs"]
                .as_u64()
                .unwrap_or(self.timeout_ms),
        );
        for project in &projects {
            self.validate(case, project, &sandbox, timeout);
        }
        if self.verify {
            let primary = projects
                .iter()
                .find(|p| p.role == "project")
                .unwrap_or(&projects[0]);
            for output in rows(&case.descriptor, "expected") {
                self.verify_role(case, output, primary, &sandbox, timeout)?;
            }
            if let Some(first) = rows(&case.descriptor, "expected").first() {
                let gold = fs::read(self.root.join(word(&first["path"])))?;
                let mut mutated = gold.clone();
                if let Some(last) = mutated.last_mut() {
                    *last ^= 0x20;
                }
                if mutated == gold {
                    self.fail(format!(
                        "{}: comparator self-check failed (mutation was a no-op)",
                        case.id
                    ));
                }
            }
        }
        Ok(())
    }

    fn validate(&mut self, case: &Case, project: &Project, sandbox: &Path, timeout: Duration) {
        match validation(
            &self.binary,
            case,
            &project.role,
            &project.name,
            sandbox,
            timeout,
        ) {
            Ok(Ok(validation)) => {
                let mut outcome = json!({
                    "caseId": case.id, "revision": case.revision, "project": project.name,
                    "status": validation.status, "exit": validation.exit,
                    "reasonCodes": validation.reason_codes,
                });
                if !validation.passed {
                    outcome["wanted"] = validation.wanted;
                }
                self.outcomes.push(outcome);
            }
            Ok(Err(text)) => self.fail(format!(
                "{}/{}: envelope unparseable: {text}",
                case.id, project.name
            )),
            Err(error) => self.fail(format!("{}/{}: {error}", case.id, project.name)),
        }
    }

    fn verify_role(
        &mut self,
        case: &Case,
        declared: &Value,
        primary: &Project,
        sandbox: &Path,
        timeout: Duration,
    ) -> Result<()> {
        let role = word(&declared["role"]);
        let Some(producer) = producer(role) else {
            self.fail(format!("{}: expected role {role} has no producer", case.id));
            return Ok(());
        };
        let source = word(&declared["path"]);
        let command = [
            ["--no-cache"].as_slice(),
            producer,
            &[primary.name.as_str()],
        ]
        .concat();
        let response = match self.capture(&command, sandbox, timeout) {
            Ok(output) => output,
            Err(error) => {
                self.fail(format!("{}: producer for {role}: {error}", case.id));
                return Ok(());
            }
        };
        let golden = fs::read(self.root.join(source))?;
        let stderr = String::from_utf8_lossy(&response.stderr);
        if !response.status.success() {
            let status = response
                .status
                .code()
                .map_or_else(|| "null".into(), |code| code.to_string());
            self.fail(format!(
                "{}: producer for {role} exited {status}: {}",
                case.id,
                stderr.chars().take(120).collect::<String>()
            ));
            return Ok(());
        }
        if !stderr.trim().is_empty() {
            self.fail(format!(
                "{}: producer for {role} wrote stderr: {}",
                case.id,
                stderr.chars().take(120).collect::<String>()
            ));
            return Ok(());
        }
        let mode = word(&declared["byteMode"]);
        if mode != "cli-json-lf" {
            self.fail(format!("{}: unsupported byteMode {mode}", case.id));
            return Ok(());
        }
        let digest = sha256(&golden);
        let outcome = if response.stdout == golden {
            json!({"caseId": case.id, "role": role, "status": "byte-identical", "digest": digest, "bytes": golden.len()})
        } else {
            json!({"caseId": case.id, "role": role, "status": "byte-drift",
                "golden": digest, "produced": sha256(response.stdout), "wanted": {"path": source, "byteMode": mode}})
        };
        self.outcomes.push(outcome);
        Ok(())
    }
}
