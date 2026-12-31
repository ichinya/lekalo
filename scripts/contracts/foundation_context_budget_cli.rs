use crate::foundation_context_budget::{
    amount, refuse, require, rows, verify_accounting, verify_consumer, COMPARISON, POLICY, REPORT,
};
use lekalo_contract_gates::{capture, check_status, checkout_binary, sha256, Contracts, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PROJECT: &str = "tests/fixtures/context-budget/planner";
const SYMBOL: &[&str] = &[
    "--json",
    "context-budget",
    "--symbol",
    "planner.focus_task",
    "--budget",
    "200",
];
const MODULE: &[&str] = &[
    "--json",
    "context-budget",
    "--module",
    "planner",
    "--budget",
    "12000",
    "--simulate-capsule",
    "--suggest",
];
const PROJECT_SCOPE: &[&str] = &["--json", "context-budget", "--all", "--budget", "12000"];

struct Gate<'a> {
    schemas: &'a Contracts,
    binary: PathBuf,
    project: PathBuf,
}

impl Gate<'_> {
    fn run(&self, args: &[&str], expected: i32) -> Result<Vec<u8>> {
        let output = capture(
            Command::new(&self.binary)
                .current_dir(&self.project)
                .args(args),
            32 * 1024 * 1024,
        )?;
        check_status(&output, args, expected)?;
        Ok(output.stdout)
    }

    fn report<'a>(&self, envelope: &'a Value) -> Result<&'a Value> {
        require(
            envelope["status"] == "valid",
            "context budget returned a nonvalid status",
        )?;
        let report = &envelope["contextBudget"];
        self.schemas.validate(REPORT, report)?;
        Ok(report)
    }

    fn scopes(&self) -> Result<()> {
        let module: Value = serde_json::from_slice(&self.run(MODULE, 0)?)?;
        let report = self.report(&module)?;
        let per_subject: u128 = rows(&report["subjects"])
            .iter()
            .map(|subject| {
                u128::from(
                    subject["metrics"]["minimumRequiredSemanticTokens"]["value"]
                        .as_u64()
                        .unwrap_or_default(),
                )
            })
            .sum();
        let union = amount(&report["summary"]["unionRequiredTokens"]["value"])?;
        require(
            u128::from(union) <= per_subject,
            "module union exceeds per-subject sum",
        )?;

        let project: Value = serde_json::from_slice(&self.run(PROJECT_SCOPE, 0)?)?;
        let report = self.report(&project)?;
        require(
            report["scope"]["kind"] == "project" && report["scope"]["id"] == "*",
            "project scope wildcard",
        )?;
        for kind in ["symbol", "module"] {
            let mut invalid = report.clone();
            invalid["scope"]["kind"] = json!(kind);
            refuse(
                self.schemas,
                REPORT,
                &invalid,
                "wildcard accepted outside project scope",
            )?;
        }
        let mut invalid = report.clone();
        invalid["scope"]["id"] = json!("**");
        refuse(
            self.schemas,
            REPORT,
            &invalid,
            "double project wildcard accepted",
        )
    }

    fn baseline(&self, report: &Value) -> Result<()> {
        let temp = tempfile::Builder::new().prefix("cb-gate-").tempdir()?;
        let baseline = temp.path().join("baseline.json");
        let bytes = serde_json::to_vec(report)?;
        fs::write(&baseline, &bytes)?;
        let path = baseline.to_str().ok_or("non-UTF-8 baseline path")?;
        let args = [SYMBOL, &["--baseline", path]].concat();
        let envelope: Value = serde_json::from_slice(&self.run(&args, 0)?)?;
        let selected = self.report(&envelope)?;
        let pin = &selected["provenance"]["baseline"];
        require(
            pin["state"] == "known" && pin["digest"] == sha256(&bytes),
            "baseline digest pin",
        )?;

        let comparison = &envelope["contextBudgetComparison"];
        self.schemas.validate(COMPARISON, comparison)?;
        let deltas = rows(&comparison["subjects"])
            .iter()
            .flat_map(|subject| rows(&subject["deltas"]));
        require(
            deltas.into_iter().any(|row| {
                row.get("delta")
                    .is_some_and(|delta| !delta.is_null() && *delta != 0)
            }),
            "comparison delta rows missing",
        )
    }

    fn selected_policy(&self, report: &Value) -> Result<()> {
        let temp = tempfile::Builder::new()
            .prefix("cb-gate-policy-")
            .tempdir()?;
        let mut policy = json!({
            "schemaVersion": "lekalo/context-budget-policy/v0.6.3",
            "identity": "dev.lekalo.context-budget-policy@0.6.3",
            "mode": "mandatory",
            "profileRef": {"id": report["profile"]["id"], "version": report["profile"]["version"], "digest": report["profile"]["digest"]},
            "failOn": ["required-incomplete"],
            "regressionLimits": [],
        });
        self.schemas.validate(POLICY, &policy)?;
        let path = temp.path().join("policy.json");
        let policy_bytes = serde_json::to_vec(&policy)?;
        fs::write(&path, &policy_bytes)?;
        let policy_path = path.to_str().ok_or("non-UTF-8 policy path")?;
        let policy_args = [SYMBOL, &["--policy", policy_path]].concat();
        let envelope: Value = serde_json::from_slice(&self.run(&policy_args, 0)?)?;
        let selected = &self.report(&envelope)?["provenance"];
        let digest = sha256(&policy_bytes);
        require(
            selected["policy"]["state"] == "known" && selected["policy"]["digest"] == digest,
            "policy digest pin",
        )?;
        require(
            selected["baseline"]["state"] == "unknown",
            "unexpected baseline pin",
        )?;

        let baseline = temp.path().join("baseline.json");
        let baseline_bytes = serde_json::to_vec(report)?;
        fs::write(&baseline, &baseline_bytes)?;
        let baseline_digest = sha256(&baseline_bytes);
        let baseline_path = baseline.to_str().ok_or("non-UTF-8 baseline path")?;
        let args = [policy_args.as_slice(), &["--baseline", baseline_path]].concat();
        let both: Value = serde_json::from_slice(&self.run(&args, 0)?)?;
        verify_pins(self.report(&both)?, &digest, &baseline_digest)?;

        policy["failOn"] = json!(["over-budget"]);
        let denied_bytes = serde_json::to_vec(&policy)?;
        fs::write(&path, &denied_bytes)?;
        let denied: Value = serde_json::from_slice(&self.run(&args, 3)?)?;
        require(
            denied["status"] == "denied",
            "mandatory over-budget policy did not deny",
        )?;
        let denied_report = &denied["payload"]["contextBudget"];
        self.schemas.validate(REPORT, denied_report)?;
        verify_pins(denied_report, &sha256(&denied_bytes), &baseline_digest)
    }
}

fn verify_pins(report: &Value, policy: &str, baseline: &str) -> Result<()> {
    let pins = &report["provenance"];
    require(
        pins["policy"]["digest"] == policy && pins["baseline"]["digest"] == baseline,
        "combined input digest pins",
    )
}

fn report_refusals(schemas: &Contracts, report: &Value) -> Result<()> {
    for (pointer, value, label) in [
        (
            "/subjects/0/metrics/directDependencies",
            json!({"state":"unknown","value":3}),
            "unknown dependency count carried a value",
        ),
        ("/summary/subjects", json!(-1), "negative subject count"),
        (
            "/subjects/0/supportingFacts",
            json!([{"id":"x:1","class":"supporting-semantic","reason":"subject-contract","tokens":5}]),
            "supporting fact supplied a required-fact reason",
        ),
    ] {
        let mut invalid = report.clone();
        *invalid
            .pointer_mut(pointer)
            .ok_or("missing control field in report")? = value;
        refuse(schemas, REPORT, &invalid, label)?;
    }
    let mut extra = report.clone();
    extra["surprise"] = json!(true);
    refuse(schemas, REPORT, &extra, "unrecognized report field")?;
    let mut no_reason = report.clone();
    no_reason["subjects"][0]["requiredFacts"][0]
        .as_object_mut()
        .ok_or("missing required fact")?
        .shift_remove("reason");
    refuse(
        schemas,
        REPORT,
        &no_reason,
        "required fact without a reason",
    )?;
    let digest = format!("sha256:{}", "a".repeat(64));
    let invalid_pins = [
        json!("known"),
        json!({"state":"known"}),
        json!({"state":"known","digest":"C:/private/base.json"}),
        json!({"state":"known","digest": digest, "extra":true}),
        json!({"state":"unknown","digest":digest}),
        json!({"state":"unknown","digest":null}),
        json!({"state":"invented"}),
    ];
    for member in ["baseline", "policy"] {
        for pin in &invalid_pins {
            let mut invalid = report.clone();
            invalid["provenance"][member] = pin.clone();
            refuse(
                schemas,
                REPORT,
                &invalid,
                &format!("invalid {member} pin accepted"),
            )?;
        }
    }
    Ok(())
}

pub(super) fn verify(root: &Path, schemas: &Contracts, golden: &Value) -> Result<()> {
    let binary = checkout_binary()?;
    require(
        binary.is_file(),
        "binary-missing: build the debug CLI for the live context-budget gate",
    )?;
    let gate = Gate {
        schemas,
        binary,
        project: root.join(PROJECT),
    };
    let envelope: Value = serde_json::from_slice(&gate.run(SYMBOL, 0)?)?;
    let report = gate.report(&envelope)?;
    verify_accounting(&report["subjects"][0])?;
    require(
        rows(&envelope["diagnostics"])
            .iter()
            .any(|item| item["id"] == "context.budget-exceeded"),
        "missing budget warning",
    )?;
    require(
        report["complete"] == true,
        "incomplete planner budget report",
    )?;
    gate.scopes()?;
    report_refusals(schemas, report)?;
    verify_consumer(root, schemas)?;
    gate.baseline(report)?;
    gate.selected_policy(report)?;

    let again = gate.run(SYMBOL, 0)?;
    let first = gate.run(SYMBOL, 0)?;
    require(again == first, "repeated budget runs differ")?;
    let replay: Value = serde_json::from_slice(&again)?;
    require(
        serde_json::to_vec(&replay["contextBudget"])? == serde_json::to_vec(golden)?,
        "live report differs from golden",
    )?;
    let bytes = std::str::from_utf8(&again)?;
    for forbidden in ["timestamp", "C:/", r"C:\\\\", "target/debug"] {
        require(
            !bytes.contains(forbidden),
            "budget report exposed a timestamp or host path",
        )?;
    }
    Ok(())
}
