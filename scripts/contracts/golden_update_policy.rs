use crate::golden_catalog::{rows, word};
use crate::golden_determinism::snapshot;
use crate::golden_run::{binary, copy};
use crate::{Gate, SUITE};
use lekalo_contract_gates::{capture_for, read_json_at, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const NAME: &str = "golden-update-policy";
const PLAN_KINDS: &[&str] = &[
    "diagnostics-added",
    "diagnostics-removed",
    "severity-changed",
    "reason-codes-changed",
    "graph-edges-changed",
    "diff-classification-changed",
    "scenario-outcome-changed",
    "protocol-capability-changed",
    "generated-files-changed",
    "bytes-changed-explained",
    "digests-refreshed",
];
const MINIMAL: &str = "minimal.project";
const PAIR: &str = "diagnostic.type-recursion.pair";

fn workflow_checks(root: &Path, gate: &mut Gate) -> Result<()> {
    let dir = root.join(".github/workflows");
    let mut workflows = fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
    workflows.sort_by_key(fs::DirEntry::file_name);
    let native_writer = Regex::new(
        r"golden-fixture-gates\s+--\s+(?:update(?:\s|$)|(?:run-manifest|checksums|coverage-index|diagnostic-pairs)\s+--write(?:\s|$))",
    )?;
    for entry in workflows {
        let file = entry.file_name();
        let text = fs::read_to_string(entry.path())?;
        for writer in [
            "update-golden",
            "gen-suite-coverage",
            "gen-suite-diagnostic-pairs",
        ] {
            if text.contains(writer) {
                gate.errors.push(format!(
                    "ci-invokes-suite-writer: {writer} in .github/workflows/{}",
                    file.to_string_lossy()
                ));
            }
        }
        if native_writer.is_match(&text) {
            gate.errors.push(format!(
                "ci-invokes-suite-writer: golden-fixture-gates in .github/workflows/{}",
                file.to_string_lossy()
            ));
        }
    }
    Ok(())
}

struct Rehearsal {
    binary: PathBuf,
    work: PathBuf,
    runner: PathBuf,
}

struct Plan {
    path: PathBuf,
    digest: String,
    document: Value,
    summary: bool,
}

impl Rehearsal {
    fn run(&self, args: &[&str]) -> Result<Output> {
        capture_for(
            Command::new(&self.runner)
                .arg("update")
                .args(args)
                .current_dir(&self.work)
                .env("LEKALO_GOLDEN_BINARY", &self.binary),
            16 * 1024 * 1024,
            Duration::from_secs(300),
        )
    }

    fn plan(&self, id: &str, name: &str, reason: &str) -> Result<Plan> {
        let path = self.work.join(name);
        let path = path.to_str().ok_or("rehearsal output path is not UTF-8")?;
        let reply = self.run(&["plan", "--case", id, "--reason", reason, "--out", path])?;
        if !reply.status.success() {
            return Err(format!(
                "{}: {}",
                reply.status,
                String::from_utf8_lossy(&reply.stderr)
            )
            .into());
        }
        let receipt: Value = serde_json::from_slice(&reply.stdout)?;
        let path = PathBuf::from(word(&receipt["planPath"]));
        let document = serde_json::from_slice(&fs::read(&path)?)?;
        Ok(Plan {
            path,
            digest: word(&receipt["planSha256"]).to_owned(),
            document,
            summary: String::from_utf8_lossy(&reply.stderr).contains("semantic-summary"),
        })
    }

    fn apply(&self, plan: &Plan, digest: &str) -> Result<Output> {
        let path = plan
            .path
            .to_str()
            .ok_or("rehearsal plan path is not UTF-8")?;
        self.run(&["apply", "--plan", path, "--accept-plan-sha256", digest])
    }

    fn minimal(&self, gate: &mut Gate) -> Result<()> {
        let plan = match self.plan(
            MINIMAL,
            "minimal-review",
            "#90 policy gate: end-to-end plan/apply rehearsal over the minimal case",
        ) {
            Ok(plan) => plan,
            Err(error) => {
                gate.errors.push(format!("plan-phase-failed: {error}"));
                return Ok(());
            }
        };
        let summary = &plan.document["summary"];
        let changes = rows(summary, "semanticChanges");
        if changes.is_empty() {
            gate.errors
                .push("plan-phase: empty semantic summary".into());
        }
        if summary["humanExplanation"]
            .as_str()
            .is_none_or(|value| value.encode_utf16().count() < 16)
        {
            gate.errors
                .push("plan-phase: missing human explanation".into());
        }
        if plan.document["before"]["digest"] == plan.document["after"]["digest"]
            && changes
                .iter()
                .any(|change| change["kind"] != "digests-refreshed")
        {
            gate.errors
                .push("plan-phase: identical digests must not claim semantic change".into());
        }
        let mut hash_only = plan.document.clone();
        hash_only["summary"]
            .as_object_mut()
            .unwrap()
            .shift_remove("semanticChanges");
        if crate::golden_update::validate_plan(&self.work, NAME, &hash_only).is_ok() {
            gate.errors
                .push("plan-schema: accepted a hash-only summary".into());
        }

        let wrong = format!("sha256:{}", "0".repeat(64));
        if self.apply(&plan, &wrong)?.status.success() {
            gate.errors
                .push("apply-phase: wrong digest was accepted".into());
        }
        let applied = self.apply(&plan, &plan.digest)?;
        if !applied.status.success() {
            gate.errors.push(format!(
                "apply-phase: correct digest refused: {}",
                String::from_utf8_lossy(&applied.stderr)
            ));
        }

        let project = self
            .work
            .join(SUITE)
            .join("v1/minimal/project/lekalo/project.yaml");
        let text = fs::read_to_string(&project)?;
        let description = Regex::new(r"description: [^\n]*")?;
        let changed = description.replace(&text, "description: Renamed suite-v1 minimal project");
        if changed == text {
            gate.errors.push("real-change: mutation was a no-op".into());
            return Ok(());
        }
        fs::write(project, changed.as_bytes())?;
        let plan = match self.plan(
            MINIMAL,
            "changed-review",
            "#90 policy gate: real semantic-change rehearsal",
        ) {
            Ok(plan) => plan,
            Err(error) => {
                gate.errors
                    .push(format!("real-change: replan failed: {error}"));
                return Ok(());
            }
        };
        if !plan.summary {
            gate.errors
                .push("real-change: replan printed no semantic summary".into());
        }
        if !rows(&plan.document["after"], "files")
            .iter()
            .any(|row| row["change"] == "modified")
        {
            gate.errors
                .push("real-change: no modified files recorded after a real mutation".into());
        } else if rows(&plan.document["summary"], "semanticChanges")
            .iter()
            .all(|row| row["kind"] == "digests-refreshed")
        {
            gate.errors
                .push("real-change: hash-only summary for a real mutation".into());
        }
        Ok(())
    }

    fn pair(&self, gate: &mut Gate) -> Result<()> {
        let plan = match self.plan(
            PAIR,
            "pair-review",
            "#90 policy gate: no-expected pair class, plan review apply rehearsal",
        ) {
            Ok(plan) => plan,
            Err(error) => {
                gate.errors.push(format!("pair-plan-phase-failed: {error}"));
                return Ok(());
            }
        };
        if rows(&plan.document["summary"], "semanticChanges").is_empty() {
            gate.errors
                .push("pair-plan-phase: empty semantic summary".into());
        }
        let files = rows(&plan.document["after"], "files");
        if files.is_empty() {
            gate.errors
                .push("pair-plan-phase: no candidate rows for the pair case".into());
        }
        if files.iter().any(|row| row.get("declaredPath").is_some()) {
            gate.errors
                .push("pair-plan-phase: no-expected plan emitted a declaredPath member".into());
        }
        let wrong = format!("sha256:{}", "0".repeat(64));
        if self.apply(&plan, &wrong)?.status.success() {
            gate.errors
                .push("pair-apply-phase: wrong digest was accepted".into());
        }
        let reply = self.apply(&plan, &plan.digest)?;
        if reply.status.success() {
            gate.errors
                .push("pair-apply-phase: applied candidates without declared destinations".into());
        } else if !String::from_utf8_lossy(&reply.stderr).contains("unmapped-candidate") {
            gate.errors.push(format!(
                "pair-apply-phase: expected unmapped-candidate refusal: {}",
                String::from_utf8_lossy(&reply.stderr)
            ));
        }
        Ok(())
    }
}

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let mut gate = Gate::new(NAME);
    workflow_checks(root, &mut gate)?;
    let schema = read_json_at(
        root,
        &format!("{SUITE}/schema/golden-update.schema.v1.0.0.json"),
    )?;
    let summary = &schema["properties"]["summary"]["properties"];
    if summary["semanticChanges"].is_null() || summary["humanExplanation"].is_null() {
        gate.errors
            .push("plan-schema: summary must require semanticChanges + humanExplanation".into());
    }
    let kinds = rows(
        &summary["semanticChanges"]["items"]["properties"]["kind"],
        "enum",
    );
    for kind in kinds.iter().map(word) {
        if !PLAN_KINDS.contains(&kind) {
            gate.errors
                .push(format!("plan-schema: unknown semantic kind {kind}"));
        }
    }

    let before = snapshot(root)?;
    let temporary = tempfile::Builder::new()
        .prefix("lekalo-golden-policy-")
        .tempdir()?;
    let work = fs::canonicalize(temporary.path())?;
    copy(&root.join(SUITE), &work.join(SUITE))?;
    let replay = Rehearsal {
        binary: binary(root)?,
        work,
        runner: env::current_exe()?,
    };
    replay.minimal(&mut gate)?;
    replay.pair(&mut gate)?;

    let after = snapshot(root)?;
    for (path, digest) in &before {
        if after.get(path) != Some(digest) {
            gate.errors.push(format!("tracked-suite-polluted: {path}"));
        }
    }
    for path in after.keys() {
        if !before.contains_key(path) {
            gate.errors.push(format!("tracked-suite-new-file: {path}"));
        }
    }
    Ok(gate.report(json!({
        "planSchemaKinds": kinds.len(), "flow": "plan -> review -> apply(digest-bound)",
        "pairClassFlow": "diagnostic.type-recursion.pair: plan -> review -> apply(unmapped-candidate)",
    })))
}
