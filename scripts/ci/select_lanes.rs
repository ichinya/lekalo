//! Path filters and the final required CI gate.
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::{env, error::Error};

#[cfg(test)]
#[path = "select_lanes_test.rs"]
mod tests;

#[derive(Deserialize)]
struct Contract {
    lanes: Vec<String>,
    jobs: Vec<String>,
}

fn contract() -> Contract {
    serde_json::from_str(include_str!("../../.github/ci/lane-contract.json"))
        .expect("valid CI lane contract")
}

fn area(raw: &str) -> &'static str {
    if raw.contains(['\0', '\\']) || raw.starts_with('/') {
        return "unclassified";
    }
    let path = raw.strip_prefix("./").unwrap_or(raw);
    if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return "unclassified";
    }

    match path {
        "README.md"
        | "adapters/php-laravel/README.md"
        | "adapters/php-laravel/THIRD_PARTY_NOTICES.md"
        | "scripts/README.md"
        | "examples/README.md"
        | "examples/brownfield-hono-drizzle-mysql/README.md" => "docs",
        path if path.starts_with("docs/") || path.starts_with("tests/fixtures/docs/") => "docs",
        "examples/compose.yaml"
        | "examples/extraction.compose.yaml"
        | "examples/reference-projects.lock.json" => "examples-reference",
        path if path.starts_with("examples/planner-shared/") => "examples-reference",
        path if path.starts_with("examples/mcp/") => "examples-mcp",
        "lekalo.yaml" => "self-runtime",
        path if path.starts_with("lekalo/") => "self-runtime",
        "package.json" | "package-lock.json" => "npm-deps",
        "Cargo.toml" | "Cargo.lock" => "crates",
        path if path.starts_with("crates/") => "crates",
        path if path.starts_with("contracts/") => "contracts",
        "external-tools.lock.json" => "external-tools",
        path if path.starts_with("scripts/") => "scripts",
        path if path.starts_with("tests/") => "tests",
        path if path.starts_with(".github/") => "ci",
        ".gitattributes" | ".gitignore" | ".gitguardian.yaml" => "repo-config",
        _ => "unclassified",
    }
}

fn select_lanes(contract: &Contract, event: &str, reference: &str, files: &[String]) -> Value {
    let mut matched = BTreeSet::new();
    let mut enabled = BTreeSet::new();
    let mut full_reason = None;
    if event != "pull_request" {
        let event = if event.is_empty() { "unknown" } else { event };
        matched.insert("full");
        full_reason = Some(format!("non-pull-request:{event}"));
    } else if files.is_empty() {
        matched.insert("unclassified");
        full_reason = Some("fail-closed-empty-or-unavailable-diff".into());
    }
    for path in files.iter().filter(|_| event == "pull_request") {
        let area = area(path);
        matched.insert(area);
        match area {
            "docs" | "examples-reference" => {
                enabled.insert("run_docs");
            }
            "examples-mcp" => enabled.extend(["run_mcp", "contracts"]),
            "self-runtime" => {
                enabled.insert("runtime_packages");
            }
            "npm-deps" => {
                enabled.insert("contracts");
            }
            "unclassified" => full_reason = Some(format!("unclassified-path:{path}")),
            _ => {
                full_reason.get_or_insert_with(|| format!("full-area:{area}"));
            }
        }
    }
    if enabled.contains("contracts") || enabled.contains("runtime_packages") {
        enabled.insert("contracts_rust");
    }
    if [
        "run_cli_core",
        "run_docs",
        "run_mcp",
        "run_rust",
        "run_native_execution",
    ]
    .iter()
    .any(|lane| enabled.contains(lane))
    {
        enabled.insert("platform");
    }
    if full_reason.is_none() && enabled.is_empty() {
        full_reason = Some("fail-closed-zero-lanes".into());
    }
    let full = full_reason.is_some();
    let mut plan = json!({
        "mode": if full { "full" } else { "filtered" },
        "reason": full_reason.as_deref().unwrap_or("path-filter"),
        "ref": reference,
        "areas": matched
    });
    for lane in &contract.lanes {
        plan[lane] = json!(full || enabled.contains(lane.as_str()));
    }
    plan
}

fn git_paths(cwd: &Path, args: &[&str], max_bytes: u64) -> Option<Vec<String>> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped Git output")
        .take(max_bytes + 1)
        .read_to_end(&mut bytes);
    let status = child.wait().ok()?;
    if !status.success() || read.ok()? as u64 > max_bytes {
        return None;
    }
    Some(
        String::from_utf8_lossy(&bytes)
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

fn read_pr_files(cwd: &Path) -> Vec<String> {
    // The synthetic merge commit's first parent is the base branch. Require
    // the second parent so a shallow or non-merge checkout triggers all lanes.
    let merge = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "HEAD^2"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !merge.is_ok_and(|status| status.success()) {
        return Vec::new();
    }
    git_paths(
        cwd,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "HEAD^1",
            "HEAD",
        ],
        64 * 1024 * 1024,
    )
    .unwrap_or_default()
}

fn github_outputs(contract: &Contract, plan: &Value) -> String {
    // Git paths can contain line breaks. Keep the diagnostic on one output row.
    let reason = plan["reason"]
        .as_str()
        .unwrap()
        .replace('\r', "\\r")
        .replace('\n', "\\n");
    let areas = plan["areas"]
        .as_array()
        .unwrap()
        .iter()
        .map(|area| area.as_str().unwrap())
        .collect::<Vec<_>>()
        .join(",");
    let mut output = format!(
        "mode={}\nreason={reason}\nareas={areas}\n",
        plan["mode"].as_str().unwrap()
    );
    for lane in &contract.lanes {
        output.push_str(&format!("{lane}={}\n", plan[lane]));
    }
    output
}

fn display(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
        None => "undefined".into(),
    }
}

fn evaluate_gate(contract: &Contract, needs: &Value, reference: &str) -> Result<Value, String> {
    let needs = needs.as_object().ok_or("Missing needs context")?;
    if needs.len() != contract.jobs.len()
        || contract.jobs.iter().any(|job| !needs.contains_key(job))
    {
        return Err(format!(
            "CI gate needs mismatch: expected {}",
            contract.jobs.join(", ")
        ));
    }
    let changes = &needs["changes"];
    if changes["result"] != "success" {
        let result = changes.get("result").filter(|result| !result.is_null());
        return Err(format!(
            "Lane selector job \"changes\" did not succeed: {}",
            result.map_or_else(|| "missing".into(), |result| display(Some(result)))
        ));
    }

    let outputs = &changes["outputs"];
    for lane in &contract.lanes {
        if !matches!(outputs[lane].as_str(), Some("true" | "false")) {
            return Err(format!(
                "Invalid or missing changes output \"{lane}\": {}",
                display(outputs.get(lane))
            ));
        }
    }

    let mut succeeded = Vec::new();
    let mut skipped = Vec::new();
    let mut problems = Vec::new();
    for job in &contract.jobs {
        let required = match job.as_str() {
            "changes" => true,
            "release-version" => reference.starts_with("refs/tags/v"),
            "contracts-rust" => outputs["contracts_rust"] == "true",
            "contracts" => outputs["contracts"] == "true",
            "fmt" | "clippy" | "msrv" => outputs["rust_checks"] == "true",
            "platform" => outputs["platform"] == "true",
            "runtime-packages" => outputs["runtime_packages"] == "true",
            _ => return Err(format!("Unclassified CI gate job: {job}")),
        };
        let result = needs[job].get("result");
        match result.and_then(Value::as_str) {
            Some("success") => succeeded.push(job),
            Some("skipped") if required => {
                problems.push(format!(
                    "{job}: selected lane ended as skipped instead of success"
                ));
            }
            Some("skipped") => skipped.push(job),
            Some(result @ ("failure" | "cancelled")) => problems.push(format!("{job}: {result}")),
            _ => problems.push(format!("{job}: unknown result {}", display(result))),
        }
    }
    if !problems.is_empty() {
        return Err(format!("CI gate failed:\n- {}", problems.join("\n- ")));
    }
    Ok(json!({
        "ok": true,
        "mode": outputs.get("mode").filter(|mode| !mode.is_null()).cloned().unwrap_or_else(|| json!("unknown")),
        "areas": outputs.get("areas").filter(|areas| !areas.is_null()).cloned().unwrap_or_else(|| json!("")),
        "succeeded": succeeded,
        "skipped": skipped
    }))
}

fn run() -> Result<(), Box<dyn Error>> {
    let contract = contract();
    let args: Vec<_> = env::args().skip(1).collect();
    let reference = env::var("GITHUB_REF").unwrap_or_default();
    if args.iter().any(|arg| arg == "--verify-gate") {
        let needs = env::var("NEEDS_JSON")
            .ok()
            .filter(|value| !value.is_empty())
            .ok_or("NEEDS_JSON environment variable is required for --verify-gate")?;
        println!(
            "{}",
            evaluate_gate(&contract, &serde_json::from_str(&needs)?, &reference)?
        );
        return Ok(());
    }

    let mut explicit_files = None;
    let mut output = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--github-output" => {
                output = Some(
                    args.next()
                        .filter(|arg| !arg.is_empty())
                        .ok_or("--github-output requires a file path")?,
                );
            }
            "--files" => {
                let files = explicit_files.get_or_insert_with(Vec::new);
                while let Some(file) = args.next_if(|arg| !arg.starts_with("--")) {
                    files.push(file.clone());
                }
            }
            arg => return Err(format!("Unknown argument: {arg}").into()),
        }
    }
    let event = env::var("GITHUB_EVENT_NAME").unwrap_or_else(|_| "pull_request".into());
    let files = match explicit_files {
        Some(files) => files,
        None if event == "pull_request" => read_pr_files(&env::current_dir()?),
        None => Vec::new(),
    };
    let plan = select_lanes(&contract, &event, &reference, &files);
    if let Some(output) = output {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(output)?
            .write_all(github_outputs(&contract, &plan).as_bytes())?;
    }
    writeln!(io::stdout().lock(), "{plan}")?;
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
