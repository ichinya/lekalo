use crate::framework_lift_executor::{execute_arm, Inputs};
use crate::framework_lift_fixtures::digest;
use crate::framework_lift_gate::{
    refresh_approval, rows, slot, unknown, Gate, INVALID, METRIC, PRIVATE,
};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

fn private_admission(gate: &Gate) -> Result<()> {
    let mut baseline = gate.fixture("baseline", "approved")?;
    let mut task = gate.fixture("task", "priority")?;
    let mut campaign = gate.fixture("campaign", "scheduled")?;
    baseline["pilot"] = json!("brownfield-observed");
    refresh_approval(&mut baseline);
    task["pilot"] = baseline["pilot"].clone();
    let inputs = gate.for_baseline(&baseline, &task, &campaign, "private")?;
    // The scenario uses a supplied callback that only counts invocations.
    gate.preflight(&inputs, Some(PRIVATE))?;
    let slot = campaign["slots"][0].clone();
    let mut called = 0;
    let refused = execute_arm(&gate.binary, &inputs, &gate.workspace, &slot, |_| {
        called += 1;
        Ok(())
    });
    assert!(refused.is_err());
    assert_eq!(called, 0, "private policy refuses before callback");
    campaign = serde_json::from_slice(&fs::read(&inputs.campaign)?)?;
    campaign["profile"]["network"] = json!("local-only");
    refresh_approval(&mut campaign);
    gate.file("private-campaign.json", &campaign)?;
    execute_arm(&gate.binary, &inputs, &gate.workspace, &slot, |_| {
        called += 1;
        Ok(())
    })?;
    assert_eq!(called, 1, "qualified local-only declaration is admitted");
    Ok(())
}

fn summaries(gate: &Gate) -> Result<Value> {
    let arms = gate.arm_paths();
    let first = gate.compare(&arms, None)?;
    assert_eq!(first.bytes, gate.compare(&arms, None)?.bytes);
    let result = first.value;
    assert_eq!(result, gate.fixture("result", "negative")?);
    gate.schemas.validate("result", &result)?;
    assert_eq!(result["evidenceStatus"], "recorded-simulation");
    assert_eq!(result["exportDisposition"], "local-private");
    assert_eq!(rows(&result, "rows").len(), 5);
    assert_eq!(slot(&result, "pair-two", "A")["status"], "not-started");
    let a = &result["summaries"][0];
    let b = &result["summaries"][1];
    assert_eq!(a["successes"], 1);
    assert_eq!(b["successes"], 1);
    assert_eq!(
        a["costPerSuccess"]["value"]["value"],
        json!({"numerator": 300, "denominator": 1})
    );
    assert_eq!(
        b["costPerSuccess"]["value"]["value"],
        json!({"numerator": 400, "denominator": 1})
    );
    assert_eq!(
        result["liftPercentagePoints"],
        json!({"numerator": 0, "denominator": 2})
    );
    assert_eq!(
        slot(&result, "pair-one", "B")["verifiedSuccess"],
        false,
        "judge score cannot hide regression"
    );
    assert_eq!(
        a["successInterval"],
        json!({
            "method": "wilson-95", "unit": "parts-per-million", "lower": 94531, "upper": 905469,
        })
    );
    assert_eq!(
        result["uncertainty"],
        json!({
            "method": "attrition-bounds", "minimumLift": {"numerator": -100, "denominator": 2},
            "maximumLift": {"numerator": 0, "denominator": 2},
        })
    );

    for pointer in [
        "/summaries/0/successes",
        "/summaries/1/totalCostMicros/value",
        "/paired/aOnly",
        "/uncertainty/minimumLift/numerator",
        "/summaries/0/successInterval/lower",
    ] {
        let mut forged = result.clone();
        let value = forged.pointer_mut(pointer).unwrap();
        *value = json!(value.as_i64().unwrap() + 1);
        gate.denied("result", &forged, METRIC)?;
    }
    gate.compare(&[], None)?;
    assert!(gate.compare(&[arms[0], arms[0]], None).is_err());
    Ok(result)
}

fn unavailable(arm: &mut Value, metric: &str) {
    arm["metrics"][metric] = unknown();
    arm["measurementSources"]
        .as_array_mut()
        .unwrap()
        .retain(|source| source["metric"] != metric);
}

fn outcomes(gate: &Gate, result: &Value, arm: &Value) -> Result<()> {
    let arms = gate.arm_paths();
    let mut cost = arm.clone();
    unavailable(&mut cost, "costMicros");
    let file = gate.file("unknown-cost.json", &cost)?;
    let unknown = gate
        .compare(&[arms[0], arms[1], &file, arms[3]], None)?
        .value;
    assert_eq!(
        unknown["summaries"][1]["costPerSuccess"]["reason"],
        "cost-incomplete"
    );
    let none = gate.compare(&[arms[2]], None)?.value;
    assert_eq!(
        none["summaries"][1]["costPerSuccess"]["reason"],
        "no-success"
    );
    let mut missed = arm.clone();
    missed["assertions"] = json!([]);
    let missed = gate
        .compare(&[&gate.file("missed.json", &missed)?], None)?
        .value;
    assert_eq!(slot(&missed, "pair-one", "B")["verifiedSuccess"], false);
    let mut cap = gate.fixture("arm", "b-neutral")?;
    unavailable(&mut cap, "totalTokens");
    let cap = gate
        .compare(&[&gate.file("unknown-cap.json", &cap)?], None)?
        .value;
    assert_eq!(slot(&cap, "pair-two", "B")["status"], "unsupported");
    let mut provider = arm.clone();
    provider["failures"] = gate.fixture("arm", "a-provider")?["failures"].clone();
    let provider = gate
        .compare(&[&gate.file("provider-and-task.json", &provider)?], None)?
        .value;
    assert_eq!(slot(&provider, "pair-one", "B")["status"], "task");

    let mut infrastructure = gate.fixture("arm", "b-neutral")?;
    infrastructure["assertions"][0]["outcome"] = json!("infrastructure");
    assert_eq!(infrastructure["failures"], json!([]));
    gate.record(&infrastructure, None)?;
    let summary = gate
        .compare(
            &[&gate.file("infrastructure-assertion.json", &infrastructure)?],
            None,
        )?
        .value;
    let row = slot(&summary, "pair-two", "B");
    assert_eq!(row["status"], "infrastructure");
    assert_eq!(row["verifiedSuccess"], false);
    assert_eq!(row["firstPassSuccess"], false);
    assert_eq!(summary["paired"]["incomplete"], 2);

    let mut hard = arm.clone();
    hard["assertions"][1]["outcome"] = json!("infrastructure");
    gate.record(&hard, None)?;
    let hard = gate
        .compare(&[&gate.file("hard-and-infrastructure.json", &hard)?], None)?
        .value;
    assert_eq!(slot(&hard, "pair-one", "B")["status"], "task");
    for (class, expected) in [
        ("provider", "provider"),
        ("custody-security", "custody-security"),
        ("unsupported", "infrastructure"),
        ("interrupted", "infrastructure"),
    ] {
        let mut combined = infrastructure.clone();
        combined["failures"] = json!([{
            "stage": "verifier", "class": class, "reason": "synthetic-failure",
            "evidenceDigest": digest(&json!({"failureClass": class})),
        }]);
        let result = gate
            .compare(
                &[&gate.file("infrastructure-precedence.json", &combined)?],
                None,
            )?
            .value;
        assert_eq!(slot(&result, "pair-two", "B")["status"], expected);
    }
    let mut after = arm.clone();
    after["attempt"] = json!(1);
    after["runId"] = json!("after-terminal");
    gate.compare(
        &[arms[2], &gate.file("after-terminal.json", &after)?],
        Some(INVALID),
    )?;
    let mut external = gate.fixture("arm", "b-neutral")?;
    external["origin"] = json!("recorded-external");
    let external = gate
        .compare(&[&gate.file("external.json", &external)?], None)?
        .value;
    assert_eq!(external["evidenceStatus"], "recorded-unverified");

    let mut trust = result.clone();
    trust["rows"][0]["origin"]["value"] = json!("recorded-external");
    gate.denied("result", &trust, METRIC)?;
    let mut pending = result.clone();
    pending["rows"].as_array_mut().unwrap().last_mut().unwrap()["metrics"]["filesRead"] =
        json!({"state": "known", "value": 0});
    gate.denied("result", &pending, METRIC)?;
    Ok(())
}

fn callback_checks(gate: &Gate, campaign: &Value) -> Result<()> {
    let slots = rows(campaign, "slots");
    let mut requests = Vec::new();
    let mut callback = |request: &Value| {
        let assisted = request["slot"]["arm"] == "B";
        assert_eq!(request["policy"]["lekalo"], assisted);
        assert_eq!(request["policy"]["semanticExposure"], assisted);
        requests.push(request.clone());
        Ok(())
    };
    for slot in slots.iter().take(2) {
        execute_arm(
            &gate.binary,
            &gate.inputs,
            &gate.workspace,
            slot,
            &mut callback,
        )?;
    }
    let mutable = Inputs {
        baseline: gate.inputs.baseline.clone(),
        task: gate.inputs.task.clone(),
        campaign: gate.file("mutable-campaign.json", campaign)?,
    };
    let mutation = execute_arm(&gate.binary, &mutable, &gate.workspace, &slots[0], |_| {
        let mut changed = campaign.clone();
        changed["randomizationSeed"] = json!(changed["randomizationSeed"].as_u64().unwrap() + 1);
        refresh_approval(&mut changed);
        gate.file("mutable-campaign.json", &changed)?;
        Ok(())
    });
    assert_eq!(
        mutation.unwrap_err().to_string(),
        "protocol-changed-during-execution"
    );
    fs::write(Path::new(&gate.workspace).join("application.txt"), "drift")?;
    let drift = execute_arm(
        &gate.binary,
        &gate.inputs,
        &gate.workspace,
        &slots[0],
        &mut callback,
    );
    assert!(drift.is_err());
    assert_eq!(
        requests.len(),
        2,
        "zero executor calls after baseline drift"
    );
    for field in [
        "profile",
        "profileDigest",
        "requestDigest",
        "applicationDigest",
        "campaignRef",
        "taskRef",
        "baselineRef",
    ] {
        assert_eq!(requests[0][field], requests[1][field], "neutral {field}");
    }
    Ok(())
}

pub(super) fn verify(gate: &Gate) -> Result<()> {
    let arm = gate.fixture("arm", "b-hard-fail")?;
    let campaign = gate.fixture("campaign", "scheduled")?;
    let mut invalid = arm.clone();
    invalid["failures"] = json!([{
        "stage": "provider", "class": "provider", "reason": "https://private.example",
        "evidenceDigest": format!("sha256:{}", "0".repeat(64)),
    }]);
    gate.denied("arm", &invalid, INVALID)?;
    let mut unpaired = campaign.clone();
    unpaired["slots"][0]["arm"] = json!("B");
    refresh_approval(&mut unpaired);
    gate.denied("campaign", &unpaired, INVALID)?;
    private_admission(gate)?;
    let result = summaries(gate)?;
    outcomes(gate, &result, &arm)?;
    callback_checks(gate, &campaign)
}
