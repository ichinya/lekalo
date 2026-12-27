use crate::golden_catalog::{rows, word, Case, Suite, SCHEMA};
use crate::golden_catalog_gate::suite_resource;
use crate::golden_run::{binary, producer, stage_projects};
use crate::write_json;
use lekalo_contract_gates::{capture_for, sha256, Contracts, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;
use std::{env, fs};

const SOURCE: &str = "scripts/contracts/golden_update.rs";
const PLAN: &str = "golden-update-plan";
pub(super) const APPLY: &str = "golden-update-apply";

pub(super) struct Refusal(Value);

impl Refusal {
    pub(super) fn one(name: &str, data: Value) -> Self {
        Self::new(name, [data])
    }

    fn new(name: &str, errors: impl Serialize) -> Self {
        Self(json!({"ok": false, "gate": name, "errors": errors}))
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "{}",
            serde_json::to_string_pretty(&self.0).map_err(|_| std::fmt::Error)?
        )
    }
}

impl std::fmt::Debug for Refusal {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, out)
    }
}

impl std::error::Error for Refusal {}

pub(super) fn suite(root: &Path, gate: &str) -> Result<Suite> {
    let suite = Suite::load(root)?;
    if !suite.errors.is_empty() {
        return Err(Refusal::new(gate, suite.errors).into());
    }
    Ok(suite)
}

pub(super) fn case<'a>(suite: &'a Suite, gate: &str, id: &str) -> Result<&'a Case> {
    suite
        .cases
        .iter()
        .find(|row| row.id == id)
        .ok_or_else(|| Refusal::one(gate, json!({"reason": "unknown-case", "caseId": id})).into())
}

pub(super) fn validate_plan(root: &Path, gate: &str, plan: &Value) -> Result<()> {
    let contracts = Contracts::compile(vec![suite_resource(
        root,
        "plan",
        "golden-update.schema.v1.0.0.json",
    )?])?;
    if contracts.validate("plan", plan).is_err() {
        let errors = contracts.rejection_details("plan", plan)?;
        return Err(Refusal::one(gate, json!({"reason":"plan-schema", "errors":errors})).into());
    }
    Ok(())
}

#[derive(PartialEq)]
struct Sample {
    role: String,
    exit: Option<i32>,
    bytes: String,
}

fn sample(root: &Path, binary: &Path, case: &Case, work: &Path) -> Result<Vec<Sample>> {
    let declared = rows(&case.descriptor, "expected");
    let limit = (!declared.is_empty()).then_some(1);
    let projects = stage_projects(root, case, work, limit)?;
    let timeout = Duration::from_millis(case.descriptor["timeoutMs"].as_u64().unwrap_or(60_000));
    let run = |role: &str, command: &[&str], project: &str| {
        let output = capture_for(
            Command::new(binary)
                .arg("--no-cache")
                .args(command)
                .arg(project)
                .current_dir(work),
            16 * 1024 * 1024,
            timeout,
        )?;
        Ok(Sample {
            role: role.to_owned(),
            exit: output.status.code(),
            bytes: String::from_utf8_lossy(&output.stdout).into_owned(),
        })
    };
    if declared.is_empty() {
        projects
            .iter()
            .map(|(_, project)| run(project, &["validate", "--json", "--project"], project))
            .collect()
    } else {
        let project = &projects.first().ok_or("case has no project input")?.1;
        declared
            .iter()
            .map(|output| {
                let role = word(&output["role"]);
                let command = producer(role).ok_or_else(|| {
                    Refusal::one(
                        PLAN,
                        json!({
                            "reason": "unknown-role-runner", "role": role, "caseId": case.id,
                        }),
                    )
                })?;
                run(role, command, project)
            })
            .collect()
    }
}

struct Candidate {
    path: String,
    destination: Option<String>,
    digest: String,
    bytes: String,
}

fn change(kind: &str, detail: impl Into<String>) -> Value {
    json!({"kind": kind, "detail": detail.into()})
}

fn describe_envelope(before: &str, after: &str) -> Vec<Value> {
    let (Ok(before), Ok(after)) = (
        serde_json::from_str::<Value>(before),
        serde_json::from_str::<Value>(after),
    ) else {
        return vec![change(
            "bytes-changed-explained",
            "non-JSON golden bytes changed",
        )];
    };
    let mut changes = Vec::new();
    if before["status"] != after["status"] {
        changes.push(change(
            "bytes-changed-explained",
            format!(
                "status: {} -> {}",
                word(&before["status"]),
                word(&after["status"]),
            ),
        ));
    }
    let old_reasons = rows(&before, "reasonCodes");
    let new_reasons = rows(&after, "reasonCodes");
    for (action, left, right) in [
        ("added", new_reasons, old_reasons),
        ("removed", old_reasons, new_reasons),
    ] {
        let changed: Vec<_> = left
            .iter()
            .filter(|code| !right.contains(code))
            .map(word)
            .collect();
        if !changed.is_empty() {
            changes.push(change(
                "reason-codes-changed",
                format!("{action} reason codes: {}", changed.join(", ")),
            ));
        }
    }
    let old = rows(&before, "diagnostics");
    let new = rows(&after, "diagnostics");
    if old.len() != new.len() {
        let kind = if new.len() > old.len() {
            "diagnostics-added"
        } else {
            "diagnostics-removed"
        };
        changes.push(change(
            kind,
            format!("diagnostic count: {} -> {}", old.len(), new.len()),
        ));
    }
    for diagnostic in new {
        let id = &diagnostic["id"];
        let severity = &diagnostic["severity"];
        if old
            .iter()
            .any(|entry| &entry["id"] == id && &entry["severity"] == severity)
        {
            continue;
        }
        if let Some(previous) = old.iter().find(|entry| &entry["id"] == id) {
            if &previous["severity"] != severity {
                changes.push(change(
                    "severity-changed",
                    format!(
                        "{}: {} -> {}",
                        word(id),
                        word(&previous["severity"]),
                        word(severity),
                    ),
                ));
            }
        }
    }
    if changes.is_empty() {
        changes.push(change("bytes-changed-explained",
            "envelope bytes changed with identical status/reason/diagnostic surface (message, data, or framing)"));
    }
    changes
}

fn plan_document(
    root: &Path,
    case: &Case,
    reason: &str,
    candidates: &[Candidate],
) -> Result<Value> {
    let declared = rows(&case.descriptor, "expected");
    let mut before_files = Vec::new();
    let mut before = BTreeMap::new();
    for output in declared {
        let path = word(&output["path"]);
        let content = fs::read(root.join(path))?;
        let digest = sha256(&content);
        before_files.push(json!({"path": path, "digest": digest}));
        before.insert(path, (content, digest));
    }
    let mut changed_files = Vec::new();
    let mut summary = Vec::new();
    for candidate in candidates {
        let path = candidate.destination.as_deref().unwrap_or(&candidate.path);
        let previous = before.get(path);
        if previous.is_some_and(|(_, digest)| *digest == candidate.digest) {
            continue;
        }
        let mut file = json!({"path": candidate.path});
        if let Some(destination) = &candidate.destination {
            file["declaredPath"] = json!(destination);
        }
        file["digest"] = json!(candidate.digest);
        file["change"] = json!(if previous.is_some() {
            "modified"
        } else {
            "added"
        });
        changed_files.push(file);
        if let Some((bytes, _)) = previous {
            for mut row in describe_envelope(&String::from_utf8_lossy(bytes), &candidate.bytes) {
                row["detail"] = json!(format!("{path}: {}", word(&row["detail"])));
                summary.push(row);
            }
        }
    }
    if declared.len() != candidates.len() {
        summary.push(change(
            "digests-refreshed",
            format!(
                "{} candidate envelope(s) for case {}",
                candidates.len(),
                case.id
            ),
        ));
    }
    if summary.is_empty() {
        summary.push(change(
            "digests-refreshed",
            "no byte changes; plan re-confirms current goldens",
        ));
    }
    let old_digest = sha256(
        before_files
            .iter()
            .map(|row| word(&row["digest"]))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let new_digest = sha256(
        candidates
            .iter()
            .map(|row| row.digest.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    Ok(json!({
        "planId": format!("golden-plan-{}", case.id.replace('.', "-")),
        "fixtureSchema": SCHEMA, "createdBy": {"script": SOURCE},
        "reason": reason, "caseId": case.id, "caseRevision": case.revision,
        "producer": {"runner": case.descriptor["runner"]},
        "before": {"digest": old_digest, "files": before_files},
        "after": {"digest": new_digest, "files": changed_files},
        "summary": {"semanticChanges": summary, "humanExplanation": reason},
    }))
}

fn make_plan(root: &Path, id: &str, reason: &str, target: Option<&Path>) -> Result<Value> {
    let suite = suite(root, PLAN)?;
    let case = case(&suite, PLAN, id)?;
    let binary = binary(root)?;
    if !binary.is_file() {
        return Err(Refusal::one(PLAN, json!({"reason": "binary-missing"})).into());
    }
    let temporary = if target.is_none() {
        Some(
            tempfile::Builder::new()
                .prefix("lekalo-golden-plan-")
                .tempdir()?,
        )
    } else {
        None
    };
    let base = match target {
        Some(path) => crate::golden_run::output_directory(root, path)?.0,
        None => fs::canonicalize(temporary.as_ref().unwrap().path())?,
    };
    let cold1 = sample(root, &binary, case, &base.join("cold-1"))?;
    let cold2 = sample(root, &binary, case, &base.join("cold-2"))?;
    if cold1 != cold2 {
        return Err(Refusal::one(PLAN, json!({"reason": "producer-not-deterministic", "caseId": id, "detail": "two plan executions disagree"})).into());
    }

    let declared = rows(&case.descriptor, "expected");
    let candidates: Vec<_> = cold1
        .into_iter()
        .enumerate()
        .map(|(index, sample)| {
            let destination = declared.get(index).map(|row| word(&row["path"]).to_owned());
            let path = if destination.is_some() {
                format!("expected/{}", sample.role)
            } else {
                format!("expected/{}.envelope.json", sample.role)
            };
            Candidate {
                path,
                destination,
                digest: sha256(&sample.bytes),
                bytes: sample.bytes,
            }
        })
        .collect();
    let plan = plan_document(root, case, reason, &candidates)?;
    validate_plan(root, PLAN, &plan)?;
    let changed: Vec<_> = rows(&plan["after"], "files")
        .iter()
        .filter(|row| row["change"] == "modified")
        .map(|row| &row["declaredPath"])
        .collect();
    eprintln!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "phase": "semantic-summary", "caseId": id,
            "semanticSummary": plan["summary"]["semanticChanges"], "changedFiles": changed,
        }))?
    );

    let plan_path = base.join(format!("{}.json", word(&plan["planId"])));
    let expected = base.join("expected");
    if fs::symlink_metadata(&expected).is_ok_and(|entry| entry.file_type().is_symlink()) {
        return Err("golden plan output contains a symbolic link".into());
    }
    fs::create_dir_all(expected)?;
    for row in candidates {
        crate::write_bytes(&base.join(row.path), row.bytes.as_bytes())?;
    }
    write_json(&plan_path, &plan)?;
    if let Some(temporary) = temporary {
        let _ = temporary.keep();
    }
    Ok(json!({
        "ok": true, "phase": "plan-written", "caseId": id, "planPath": plan_path,
        "planSha256": sha256(fs::read(plan_path)?),
        "note": "review the plan and the candidate files, then apply with --accept-plan-sha256",
    }))
}

fn pairs(args: &[String], allowed: &[&str]) -> Option<BTreeMap<String, String>> {
    if !args.len().is_multiple_of(2) {
        return None;
    }
    let mut options = BTreeMap::new();
    for pair in args.chunks_exact(2) {
        if !allowed.contains(&pair[0].as_str())
            || options.insert(pair[0].clone(), pair[1].clone()).is_some()
        {
            return None;
        }
    }
    Some(options)
}

fn parse_and_run(mode: &str, args: &[String], root: &Path) -> Option<Result<Value>> {
    match mode {
        "plan" => {
            let options = pairs(args, &["--case", "--reason", "--out"])?;
            let id = options.get("--case").filter(|value| !value.is_empty())?;
            let reason = options
                .get("--reason")
                .filter(|value| value.encode_utf16().count() >= 16)?;
            let out = options.get("--out").map(Path::new);
            Some(make_plan(root, id, reason, out))
        }
        "apply" => {
            let options = pairs(args, &["--plan", "--accept-plan-sha256"])?;
            let accepted = options.get("--accept-plan-sha256")?;
            let hex = accepted.strip_prefix("sha256:")?;
            if hex.len() != 64
                || !hex
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            {
                return None;
            }
            Some(crate::golden_apply::apply(
                root,
                &PathBuf::from(options.get("--plan")?),
                accepted,
            ))
        }
        _ => None,
    }
}

pub(super) fn main(args: &[String]) -> ExitCode {
    let result = env::current_dir().map_err(Into::into);
    let response = match result {
        Ok(root) => {
            let mode = args.first().map_or("", String::as_str);
            let Some(response) = parse_and_run(mode, args.get(1..).unwrap_or_default(), &root)
            else {
                let usage = match mode {
                    "plan" => "plan --case <id> --reason <issue-and-rationale> [--out <dir>]",
                    "apply" => "apply --plan <file> --accept-plan-sha256 sha256:<hex>",
                    _ => "<plan|apply> ...",
                };
                eprintln!("usage: golden-fixture-gates update {usage}");
                return ExitCode::from(2);
            };
            response
        }
        Err(error) => Err(error),
    };
    match response {
        Ok(report) => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
