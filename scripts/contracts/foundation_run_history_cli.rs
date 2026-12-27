use crate::{foundation_run_history::RECORD, schema_names};
use lekalo_contract_gates::{capture, capture_with_input, check_status, checkout_binary, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use std::{env, fs};

const MAX_OUTPUT: u64 = 1024 * 1024;

fn observation() -> Value {
    json!({
        "schema_version": "lekalo/run-observation/v0.4.0",
        "identity": "dev.lekalo.run-observation@0.4.0",
        "pilot": {"mode": "brownfield", "scopeState": "observed"},
        "operation": {"kind": "verify", "affectedSemanticIds": ["planner.focus_task"]},
        "timestamp": "2026-09-30T12:00:00Z",
        "provenance": {
            "git": {},
            "model": {
                "revision": {"state": "known", "value": "planner-model"},
                "digest": {"state": "known", "value": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
                "irDigest": {"state": "known", "value": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},
            },
            "lock": {},
            "core": {"version": {"state": "known", "value": "0.4.0"}},
            "adapters": [],
            "profile": {},
            "harness": {"id": {"state": "known", "value": "pilot-harness"}},
        },
        "metrics": {
            "durationMs": {"state": "known", "value": 900},
            "tokens": {
                "input": {"state": "known", "value": 10},
                "output": {"state": "known", "value": 5},
                "reasoning": {"state": "unknown"},
                "total": {"state": "known", "value": 15},
            },
            "cost": {},
            "context": {},
        },
        "measurementSources": [{
            "field": "metrics.durationMs",
            "sourceKind": "core",
            "sourceId": "lekalo-core",
            "sourceVersion": {"state": "known", "value": "0.4.0"},
        }],
        "testGateSummaries": [],
        "diagnostics": [],
        "assertions": {"rows": [{
            "assertionId": "focus-task-returns-planned-order",
            "subjectSemanticId": "planner.focus_task",
            "kind": "behavior",
            "outcome": "pass",
            "evidenceRef": null,
        }]},
        "repeatParentRunId": null,
        "status": {"outcome": "pass", "coverageState": "complete"},
        "dataSensitivity": "internal",
    })
}

fn physical_project(path: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        // Resolve an 8.3 temporary-directory alias and use the ordinary drive spelling.
        if let Some(drive_path) = path
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
            .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        {
            return Ok(PathBuf::from(drive_path));
        }
    }
    Ok(path)
}

struct Offline<'a> {
    binary: &'a Path,
    project: &'a Path,
}

impl Offline<'_> {
    fn run(&self, args: &[&str], input: Option<&Value>) -> Result<Output> {
        let mut command = Command::new(self.binary);
        command
            .current_dir(self.project)
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default())
            .args(args);
        #[cfg(windows)]
        command.env("SystemRoot", env::var_os("SystemRoot").unwrap_or_default());

        match input {
            Some(document) => capture_with_input(
                &mut command,
                &serde_json::to_vec(document)?,
                MAX_OUTPUT,
                Duration::from_secs(30),
            ),
            None => capture(&mut command, MAX_OUTPUT),
        }
    }

    fn success(&self, args: &[&str], input: Option<&Value>) -> Result<Value> {
        let output = self.run(args, input)?;
        check_status(&output, args, 0)?;
        let envelope: Value = serde_json::from_slice(&output.stdout)?;
        Ok(envelope["result"].clone())
    }

    fn scope(&self) -> Result<String> {
        let scope = self.success(
            &["--json", "history", "scope", "create", "--project", "."],
            None,
        )?;
        Ok(token(&scope, "tenantScopeId")?.to_owned())
    }
}

fn token<'a>(document: &'a Value, key: &str) -> Result<&'a str> {
    document[key]
        .as_str()
        .filter(|token| {
            token.len() == 32
                && token
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or_else(|| format!("history CLI returned an invalid {key}").into())
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(json!({"ok": false, "reason": reason}).to_string().into());
    }
    Ok(())
}

fn record_args(scope: &str) -> [&str; 9] {
    [
        "--json",
        "history",
        "record",
        "--input",
        "-",
        "--scope",
        scope,
        "--project",
        ".",
    ]
}

fn verify_retention(offline: &Offline<'_>, run_id: &str, scope: &str) -> Result<()> {
    offline.success(
        &[
            "--json",
            "history",
            "dependents",
            "register",
            "claim.lift",
            "--kind",
            "claim",
            "--run",
            run_id,
            "--scope",
            scope,
            "--project",
            ".",
        ],
        None,
    )?;
    let delete_args = |mode| {
        [
            "--json",
            "history",
            "delete",
            run_id,
            "--scope",
            scope,
            mode,
            "--project",
            ".",
        ]
    };
    let dry = offline.success(&delete_args("--dry-run"), None)?;
    require(
        dry["applied"] == false && dry["invalidatedDependents"] == json!(["claim.lift"]),
        "delete-dry-report",
    )?;
    offline.success(&delete_args("--apply"), None)?;
    let dependent = offline.run(
        &[
            "--json",
            "history",
            "dependents",
            "resolve",
            "claim.lift",
            "--scope",
            scope,
            "--project",
            ".",
        ],
        None,
    )?;
    require(
        dependent.status.code() == Some(1)
            && text(&dependent).contains("history.dependent-invalidated"),
        "dependent-not-invalidated",
    )?;
    let recovered = offline.success(&["--json", "history", "recover", "--project", "."], None)?;
    require(recovered["runCount"] == 0, "recover-count")
}

fn verify_refusals(offline: &Offline<'_>, mut observation: Value) -> Result<()> {
    observation["provenance"]["harness"]["id"] =
        json!({"state": "known", "value": "C:/Users/someone/prompt.txt"});
    let scope = offline.scope()?;
    let refused = offline.run(&record_args(&scope), Some(&observation))?;
    let response = text(&refused);
    require(refused.status.code() == Some(1), "hostile-exit")?;
    require(response.contains("history.unsafe-field"), "hostile-code")?;
    require(
        !response.contains("C:/Users") && !response.contains("prompt.txt"),
        "hostile-echo",
    )?;

    let export = offline.run(&["history", "export", "--project", "."], None)?;
    require(!export.status.success(), "export-exists")?;
    let help = text(&offline.run(&["history", "--help"], None)?);
    let forbidden = regex::Regex::new(r"(?m)^\s+(export|upload|publish|aggregate)\b")?;
    require(!forbidden.is_match(&help), "export-surface-in-help")
}

pub(super) fn verify() -> Result<Value> {
    let binary = checkout_binary()?;
    if !binary.is_file() {
        return Err(format!(
            "run cargo build -p lekalo-cli --locked ({})",
            binary.display()
        )
        .into());
    }
    let temp = tempfile::Builder::new()
        .prefix("lekalo-history-cli-")
        .tempdir()?;
    let project = physical_project(temp.path())?;
    let offline = Offline {
        binary: &binary,
        project: &project,
    };

    offline.success(&["--json", "history", "init", "--project", "."], None)?;
    require(
        fs::read(project.join(".lekalo/history/.gitignore"))? == b"*\n",
        "ignore-protection-wrong",
    )?;

    let scope = offline.scope()?;
    let observation = observation();
    let receipt = offline.success(&record_args(&scope), Some(&observation))?;
    let run_id = token(&receipt, "runId")?;
    require(receipt["status"] == "pass", "record-status")?;
    let show = offline.success(
        &[
            "--json",
            "history",
            "show",
            run_id,
            "--scope",
            &scope,
            "--project",
            ".",
        ],
        None,
    )?;
    let record = &show["record"];
    let assertions = &show["assertions"];
    schema_names(&[RECORD])?.validate(RECORD.0, record)?;
    require(
        record["metrics"]["cost"]["amount"]["state"] == "unknown",
        "missing-cost-not-unknown",
    )?;
    require(assertions["runId"] == run_id, "assertions-not-separate")?;
    require(
        record["assertionsRef"]["setId"] == assertions["setId"],
        "assertion-binding",
    )?;

    verify_retention(&offline, run_id, &scope)?;
    verify_refusals(&offline, observation)?;
    Ok(json!({"ok": true, "binary": binary, "offline": true}))
}
