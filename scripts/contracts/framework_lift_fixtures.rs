use crate::framework_lift_schemas::{BASE, FAMILIES, METRICS};
use lekalo_contract_gates::{capture, sha256, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

const ARMS: [&str; 4] = ["a-provider", "a-retry", "b-hard-fail", "b-neutral"];

pub(super) fn canonical(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string() + "\n"
}

pub(super) fn digest(value: &Value) -> String {
    sha256(canonical(value))
}

pub(super) fn content(value: &Value) -> String {
    let mut body = value.clone();
    body.as_object_mut().unwrap().shift_remove("approval");
    digest(&body)
}

fn approve(value: &mut Value) {
    value["approval"] =
        json!({"contentDigest": content(value), "role": "fixture-maintainer", "revision": 1});
}

fn known(value: u64) -> Value {
    json!({"state": "known", "value": value})
}

fn pin(id: &str) -> Value {
    json!({"id": id, "revision": "synthetic-v-one", "digest": sha256(id)})
}

fn family_dir(family: &str) -> String {
    format!("tests/fixtures/framework-lift-{family}")
}

pub(super) fn golden(family: &str, name: &str) -> String {
    format!("{}/golden/{name}.json", family_dir(family))
}

fn write(family: &str, name: &str, value: &Value) -> Result<()> {
    let path = golden(family, name);
    fs::create_dir_all(Path::new(&path).parent().unwrap())?;
    fs::write(path, canonical(value))?;
    Ok(())
}

fn record(family: &str, mut value: Value) -> Value {
    value["schemaVersion"] = json!(format!("lekalo/framework-lift-{family}/v{BASE}"));
    value["identity"] = json!(format!("dev.lekalo.framework-lift-{family}@{BASE}"));
    value
}

struct Campaign {
    baseline: Value,
    task: Value,
    schedule: Value,
}

impl Campaign {
    fn build() -> Result<Self> {
        let path = format!("{}/workspace", family_dir("baseline"));
        let application = "Synthetic evaluation workspace; no real consumer or agent output.\n";
        fs::create_dir_all(&path)?;
        fs::write(format!("{path}/application.txt"), application)?;
        let mut baseline = record(
            "baseline",
            json!({
                "baselineId": "planner-base", "pilot": "greenfield-contracted", "revision": "a".repeat(40),
                "files": [{"path": "application.txt", "digest": sha256(application)}],
                "dataSeedDigest": sha256("synthetic-seed"), "semanticBundleDigest": sha256("synthetic-model"),
                "oracleDigest": sha256("independent-synthetic-oracle"),
            }),
        );
        approve(&mut baseline);
        let limits = json!({"maxTokens": 10000, "maxToolCalls": 100, "deadlineMs": 120000,
            "maxFixCycles": 4, "maxProviderRetries": 2});
        let task = record(
            "task",
            json!({
                "taskId": "planner-priority", "taskVersion": 1, "taskClass": "priority", "pilot": baseline["pilot"],
                "baselineRef": {"id": baseline["baselineId"], "digest": digest(&baseline)},
                "requestDigest": sha256("synthetic-request"), "oracleDigest": baseline["oracleDigest"],
                "requiredAssertions": ["priority-roundtrip"], "regressionAssertions": ["old-flow"],
                "holdoutAssertions": ["no-extra-effect"], "limits": limits,
            }),
        );
        let profile = json!({
            "executor": pin("neutral-executor"), "provider": pin("recorded-provider"),
            "model": pin("recorded-model-revision"), "harness": pin("recorded-harness"),
            "runtime": pin("synthetic-runtime"), "sampling": {"temperatureMicros": 0, "topPMicros": 1000000,
                "reasoning": "disabled", "seed": known(1), "maxOutputTokens": 2048},
            "network": "public-synthetic", "telemetry": "disabled", "architectureProfile": {"state": "unsupported"},
            "pricing": {"digest": sha256("synthetic-tariff"), "currency": "USD", "basis": "estimated"},
            "limits": limits, "measurementRecipe": "framework-lift-metrics-1",
        });
        let mut schedule = record(
            "campaign",
            json!({
                "campaignId": "pilot-recorded", "taskRef": {"id": task["taskId"], "digest": digest(&task)},
                "baselineRef": task["baselineRef"], "profile": profile, "slots": [
                    {"pairId": "pair-one", "arm": "A", "repetition": 1},
                    {"pairId": "pair-one", "arm": "B", "repetition": 1},
                    {"pairId": "pair-two", "arm": "B", "repetition": 2},
                    {"pairId": "pair-two", "arm": "A", "repetition": 2},
                ],
                "randomizationSeed": 1, "analysis": "intent-to-run-wilson-95-paired-counts-1",
            }),
        );
        approve(&mut schedule);
        Ok(Self {
            baseline,
            task,
            schedule,
        })
    }

    fn arm(&self, slot: usize, name: &str, outcome: Outcome, cost: u64, attempt: u64) -> Value {
        let known_metrics = [
            ("toolCalls", 0),
            ("replanCount", 0),
            ("fixCycles", 0),
            ("humanInterventions", 0),
            ("escapedRegressions", 0),
            ("costMicros", cost),
            ("filesRead", 2),
            ("inputTokens", 40),
            ("outputTokens", 10),
            ("cachedInputTokens", 20),
            ("totalTokens", 50),
            ("durationMs", 1000),
        ];
        let mut metrics: Map<_, _> = METRICS
            .into_iter()
            .map(|name| (name.to_owned(), json!({"state": "unknown"})))
            .collect();
        for (name, value) in known_metrics {
            metrics.insert(name.to_owned(), known(value));
        }
        let measurement_sources: Vec<_> = metrics
            .iter()
            .filter(|(_, value)| value["state"] == "known")
            .map(|(metric, _)| {
                json!({"metric": metric, "component": pin("synthetic-recorder"),
                "evidenceDigest": sha256(format!("synthetic-event-{metric}"))})
            })
            .collect();
        let candidate = sha256(format!("synthetic-candidate-{name}"));
        let assertions: Vec<_> = ["requiredAssertions", "regressionAssertions", "holdoutAssertions"].into_iter()
            .flat_map(|group| self.task[group].as_array().unwrap())
            .map(|id| id.as_str().unwrap())
            .enumerate()
            .map(|(index, id)| json!({
                "id": id, "outcome": if outcome == Outcome::Regression && index == 0 { "fail" } else { "pass" },
                "candidateDigest": candidate, "oracleDigest": self.task["oracleDigest"],
                "receiptDigest": sha256(format!("synthetic-receipt-{id}")),
            }))
            .collect();
        let failures = if outcome == Outcome::Provider {
            json!([{"stage": "provider", "class": "provider", "reason": "service-unavailable",
                "evidenceDigest": sha256("synthetic-outage")}])
        } else {
            json!([])
        };
        let slot = &self.schedule["slots"][slot];
        let assisted = slot["arm"] == "B";
        let profile = &self.schedule["profile"];
        record(
            "arm",
            json!({
                "runId": name, "campaignRef": {"id": self.schedule["campaignId"], "digest": digest(&self.schedule)},
                "taskRef": self.schedule["taskRef"], "baselineRef": self.task["baselineRef"], "slot": slot,
                "attempt": attempt, "origin": "recorded-simulation", "profileDigest": digest(profile),
                "applicationDigest": content(&self.baseline), "policy": {"lekalo": assisted,
                    "semanticExposure": assisted, "network": profile["network"]},
                "candidateDigest": candidate, "coverage": "complete", "assertions": assertions, "failures": failures,
                "events": [{"sequence": 0, "kind": "submit", "tool": "none", "evidenceDigest": sha256("synthetic-submission")}],
                "metrics": metrics, "measurementSources": measurement_sources, "optionalJudge": known(100),
            }),
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Pass,
    Regression,
    Provider,
}

fn compare() -> Result<()> {
    let binary = Path::new("target/debug").join(format!("lekalo{}", std::env::consts::EXE_SUFFIX));
    let binary = std::path::absolute(binary)?;
    let mut command = Command::new(binary);
    command
        .args(["--json", "evaluation", "compare", "--baseline"])
        .arg(golden("baseline", "approved"))
        .arg("--task")
        .arg(golden("task", "priority"))
        .arg("--campaign")
        .arg(golden("campaign", "scheduled"));
    for name in ARMS {
        command.arg("--arm").arg(golden("arm", name));
    }
    command.args(["--consumer-alias", "consumer-greenfield-one"]);
    let output = capture(&mut command, 16 * 1024 * 1024)?;
    if !output.status.success() {
        return Err(format!(
            "evaluation compare {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let result: Value = serde_json::from_slice(&output.stdout)?;
    if result["evidenceStatus"] != "recorded-simulation" {
        return Err("fixture result must remain a recorded simulation".into());
    }
    write("result", "negative", &result)
}

pub fn generate(with_result: bool) -> Result<()> {
    let campaign = Campaign::build()?;
    write("baseline", "approved", &campaign.baseline)?;
    write("task", "priority", &campaign.task)?;
    write("campaign", "scheduled", &campaign.schedule)?;
    // Pair two's baseline arm is intentionally absent from the recordings.
    for (file, (slot, name, outcome, cost, attempt)) in ARMS.into_iter().zip([
        (0, "a-outage", Outcome::Provider, 100, 0),
        (0, "a-retry", Outcome::Pass, 200, 1),
        (1, "b-regression", Outcome::Regression, 300, 0),
        (2, "b-neutral", Outcome::Pass, 100, 0),
    ]) {
        write(
            "arm",
            file,
            &campaign.arm(slot, name, outcome, cost, attempt),
        )?;
    }
    for family in FAMILIES {
        let dir = family_dir(family);
        fs::create_dir_all(&dir)?;
        fs::write(format!("{dir}/README.md"), format!(
            "# Framework Lift {family} fixtures\n\nSynthetic recorded simulations for issue #100. No external agent, private consumer, prompt or billed run produced these files. The live CLI gate validates the closed family and its custody/arithmetic refusals.\n"
        ))?;
    }
    if with_result {
        compare()?;
    }
    Ok(())
}
