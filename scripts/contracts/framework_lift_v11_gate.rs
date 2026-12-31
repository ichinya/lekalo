use crate::framework_lift_fixtures::{canonical, content, digest, golden};
use crate::framework_lift_schemas::{BASE, FAMILIES, SUCCESSOR};
use lekalo_contract_gates::{capture, check_status, Contracts, Result, SchemaResource};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;
use std::{env, fs};
use tempfile::TempDir;

struct Gate {
    binary: PathBuf,
    work: TempDir,
    schemas: Contracts,
    checks: usize,
}

impl Gate {
    fn new() -> Result<Self> {
        let root = env::current_dir()?;
        let binary = match env::var_os("LEKALO_BIN") {
            Some(path) => std::path::absolute(path)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        let schemas = FAMILIES
            .iter()
            .map(|name| {
                SchemaResource::read(
                    &root,
                    name,
                    &format!("framework-lift-{name}.schema.v{SUCCESSOR}.json"),
                    None,
                )
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            binary,
            work: tempfile::Builder::new()
                .prefix("lekalo-evaluation-v11-")
                .tempdir()?,
            schemas: Contracts::compile(schemas)?,
            checks: 0,
        })
    }

    fn file(&self, name: &str, value: &Value) -> Result<String> {
        let path = self.work.path().join(format!("{name}.json"));
        fs::write(&path, canonical(value))?;
        path.into_os_string()
            .into_string()
            .map_err(|_| "fixture path is not UTF-8".into())
    }

    fn run(&mut self, args: &[&str], code: i32) -> Result<Value> {
        let output = capture(
            Command::new(&self.binary)
                .args(["--json", "evaluation"])
                .args(args),
            8 * 1024 * 1024,
        )?;
        check_status(&output, args, code)?;
        self.checks += 1;
        Ok(serde_json::from_slice(if code == 0 {
            &output.stdout
        } else {
            &output.stderr
        })?)
    }

    fn validate(&mut self, family: &str, value: &Value, valid: bool) -> Result<()> {
        if valid {
            self.schemas.validate(family, value)?;
        } else {
            self.schemas.rejects(family, value);
        }
        let input = self.file("validate", value)?;
        self.run(
            &["validate", "--family", family, "--input", &input],
            i32::from(!valid),
        )?;
        Ok(())
    }

    fn campaign(
        &mut self,
        command: &str,
        docs: &Campaign,
        extra: &[&str],
        code: i32,
    ) -> Result<Value> {
        let baseline = self.file("baseline", &docs.baseline)?;
        let task = self.file("task", &docs.task)?;
        let campaign = self.file("campaign", &docs.campaign)?;
        self.run(
            &[
                [
                    command,
                    "--baseline",
                    &baseline,
                    "--task",
                    &task,
                    "--campaign",
                    &campaign,
                ]
                .as_slice(),
                extra,
            ]
            .concat(),
            code,
        )
    }

    fn arm(&mut self, docs: &Campaign, name: &str, arm: &Value, code: i32) -> Result<Value> {
        let file = self.file(name, arm)?;
        self.campaign("record-arm", docs, &["--input", &file], code)
    }

    fn compare(&mut self, docs: &Campaign) -> Result<Value> {
        let arm = self.file("arm", &docs.arm)?;
        self.campaign(
            "compare",
            docs,
            &["--arm", &arm, "--consumer-alias", "public-synthetic-test"],
            0,
        )
    }
}

fn base(family: &str, name: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(golden(family, name))?)?)
}

fn successor(value: &Value) -> Result<Value> {
    Ok(serde_json::from_str(
        &value.to_string().replace(BASE, SUCCESSOR),
    )?)
}

fn approve(value: &mut Value) {
    value["approval"]["contentDigest"] = json!(content(value));
}

fn unknown() -> Value {
    json!({"state": "unknown"})
}

fn row<'a>(document: &'a Value, key: &str) -> &'a [Value] {
    document[key].as_array().unwrap()
}

fn attempted(result: &Value) -> &Value {
    row(result, "rows")
        .iter()
        .find(|r| r["status"] != "not-started")
        .unwrap()
}

fn assert_diagnostic(result: &Value, id: &str) {
    assert!(
        row(result, "diagnostics").iter().any(|d| d["id"] == id),
        "missing {id}: {result}"
    );
}

fn append_measurement(arm: &mut Value, metric: &str) {
    let mut measurement = arm["measurementSources"][0].clone();
    measurement["metric"] = json!(metric);
    arm["measurementSources"]
        .as_array_mut()
        .unwrap()
        .push(measurement);
}

struct Campaign {
    baseline: Value,
    task: Value,
    campaign: Value,
    arm: Value,
}

impl Campaign {
    fn new() -> Result<Self> {
        let mut baseline = successor(&base("baseline", "approved")?)?;
        baseline["pilot"] = json!("public-synthetic-observed");
        baseline["revision"] = unknown();
        baseline["files"][0]["path"] = json!(".application.txt");
        approve(&mut baseline);

        let mut task = successor(&base("task", "priority")?)?;
        task["pilot"] = baseline["pilot"].clone();
        task["baselineRef"]["digest"] = json!(digest(&baseline));
        task["limits"] = json!({
            "maxTokens": {"state": "unbounded"}, "maxToolCalls": {"state": "unbounded"},
            "deadlineMs": 120000, "maxFixCycles": {"state": "unbounded"}, "maxProviderRetries": 0,
        });

        let prior = base("campaign", "scheduled")?;
        let mut campaign = successor(&prior)?;
        campaign["baselineRef"]["digest"] = json!(digest(&baseline));
        campaign["taskRef"]["digest"] = json!(digest(&task));
        let profile = &mut campaign["profile"];
        profile["limits"] = task["limits"].clone();
        profile["pricing"] = unknown();
        profile["serverModelRevision"] = unknown();
        profile["measurementRecipe"] = json!("framework-lift-agent-window-1");
        for key in ["temperatureMicros", "topPMicros", "maxOutputTokens"] {
            profile["sampling"][key] = unknown();
        }
        campaign["provenance"] = json!({
            "kind": "post-run-import", "sourceCampaignDigest": digest(&prior),
            "archiveManifestDigest": digest(&baseline), "translator": campaign["profile"]["harness"],
        });
        approve(&mut campaign);

        let mut arm = successor(&base("arm", "b-neutral")?)?;
        arm["campaignRef"]["digest"] = json!(digest(&campaign));
        arm["taskRef"]["digest"] = json!(digest(&task));
        arm["baselineRef"]["digest"] = json!(digest(&baseline));
        arm["profileDigest"] = json!(digest(&campaign["profile"]));
        arm["applicationDigest"] = baseline["approval"]["contentDigest"].clone();
        arm["metrics"]["costMicros"] = unknown();
        arm["metrics"]["filesRead"] = unknown();
        arm["metrics"]["sourceFilesReadLowerBound"] = json!({"state": "known", "value": 9});
        arm["metrics"]["sourceMarkerBytes"] = json!({"state": "known", "value": 4005});
        arm["measurementSources"]
            .as_array_mut()
            .unwrap()
            .retain(|source| {
                !matches!(source["metric"].as_str(), Some("costMicros" | "filesRead"))
            });
        for metric in ["sourceFilesReadLowerBound", "sourceMarkerBytes"] {
            append_measurement(&mut arm, metric);
        }
        Ok(Self {
            baseline,
            task,
            campaign,
            arm,
        })
    }

    fn limit(&mut self, limit: Value) {
        self.task["limits"]["maxTokens"] = limit;
        self.campaign["profile"]["limits"] = self.task["limits"].clone();
        self.campaign["taskRef"]["digest"] = json!(digest(&self.task));
        approve(&mut self.campaign);
        self.arm["taskRef"]["digest"] = json!(digest(&self.task));
        self.arm["campaignRef"]["digest"] = json!(digest(&self.campaign));
        self.arm["profileDigest"] = json!(digest(&self.campaign["profile"]));
    }
}

pub(super) fn verify() -> Result<Value> {
    let mut gate = Gate::new()?;
    let mut docs = Campaign::new()?;
    for (family, value) in [
        ("baseline", &docs.baseline),
        ("task", &docs.task),
        ("campaign", &docs.campaign),
        ("arm", &docs.arm),
    ] {
        gate.validate(family, value, true)?;
    }
    let workspace = gate.work.path().join("workspace");
    fs::create_dir(&workspace)?;
    fs::copy(
        "tests/fixtures/framework-lift-baseline/workspace/application.txt",
        workspace.join(".application.txt"),
    )?;
    let workspace_path = workspace
        .to_str()
        .ok_or("evaluation workspace path is not UTF-8")?;
    gate.campaign("preflight", &docs, &["--workspace", workspace_path], 0)?;
    assert_eq!(gate.arm(&docs, "arm", &docs.arm, 0)?, docs.arm);

    let result = gate.compare(&docs)?;
    gate.schemas.validate("result", &result)?;
    assert_eq!(result["profileCompleteness"], "partial");
    assert_eq!(result["campaignProvenance"], docs.campaign["provenance"]);
    assert_eq!(result["evidenceStatus"], "recorded-simulation");
    assert_eq!(result["exportDisposition"], "local-private");
    assert_eq!(row(&result, "rows").len(), 4);
    assert_eq!(
        row(&result, "rows")
            .iter()
            .filter(|r| r["status"] == "not-started")
            .count(),
        3
    );
    assert_eq!(attempted(&result)["status"], "success");
    assert!(row(&result, "summaries")
        .iter()
        .all(|summary| summary["totalCostMicros"]["state"] == "unknown"));
    assert_eq!(gate.compare(&docs)?, result);
    gate.validate("result", &result, true)?;

    for (name, metric, value) in [("charged", "costMicros", 0), ("count", "filesRead", 8)] {
        let mut arm = docs.arm.clone();
        arm["metrics"][metric] = json!({"state": "known", "value": value});
        append_measurement(&mut arm, metric);
        assert_diagnostic(
            &gate.arm(&docs, name, &arm, 1)?,
            "evaluation.metric-inconsistent",
        );
    }

    docs.limit(json!(1));
    assert_eq!(attempted(&gate.compare(&docs)?)["status"], "task");
    docs.limit(unknown());
    assert_eq!(attempted(&gate.compare(&docs)?)["status"], "unsupported");

    docs.baseline["pilot"] = json!("brownfield-observed");
    approve(&mut docs.baseline);
    docs.task["pilot"] = docs.baseline["pilot"].clone();
    docs.task["baselineRef"]["digest"] = json!(digest(&docs.baseline));
    docs.campaign["baselineRef"]["digest"] = json!(digest(&docs.baseline));
    docs.campaign["taskRef"]["digest"] = json!(digest(&docs.task));
    approve(&mut docs.campaign);
    assert_diagnostic(
        &gate.campaign("preflight", &docs, &["--workspace", workspace_path], 1)?,
        "evaluation.private-egress-denied",
    );
    docs.campaign["profile"]["network"] = json!("local-only");
    docs.campaign["profile"]["telemetry"] = json!("unknown");
    approve(&mut docs.campaign);
    assert_diagnostic(
        &gate.campaign("preflight", &docs, &["--workspace", workspace_path], 1)?,
        "evaluation.private-egress-denied",
    );

    docs.campaign["profile"]["sampling"]["topPMicros"] = json!({"state": "unknown", "value": 0});
    approve(&mut docs.campaign);
    gate.validate("campaign", &docs.campaign, false)?;
    let mut altered = result;
    altered["pricing"] = json!({"state": "withheld"});
    gate.schemas.validate("result", &altered)?;
    let input = gate.file("altered", &altered)?;
    assert_diagnostic(
        &gate.run(&["validate", "--family", "result", "--input", &input], 1)?,
        "evaluation.metric-inconsistent",
    );

    Ok(
        json!({"ok": true, "gate": "framework-lift-v11", "checks": gate.checks, "origin": "recorded-simulation"}),
    )
}
