use super::*;

const TIMESTAMP: &str = "2026-10-26T10:00:00Z";

fn fixture() -> (Value, Value, Value) {
    let campaign = json!({
        "campaignId": "public-fixture", "profile": {
            "executor": {"id": "fixture-cli"}, "model": {"id": "fixture-model"}
        },
    });
    let mut metrics = FIELDS
        .iter()
        .map(|name| (name.to_string(), unknown()))
        .collect::<Map<_, _>>();
    for (name, value) in [
        ("durationMs", 10),
        ("toolCalls", 0),
        ("inputTokens", 100),
        ("outputTokens", 20),
        ("totalTokens", 120),
        ("reasoningTokens", 5),
        ("cachedInputTokens", 80),
        ("fixCycles", 0),
    ] {
        metrics.insert(name.into(), known(&json!(value)));
    }
    let arm = json!({
        "schemaVersion": "lekalo/framework-lift-arm/v1.1.0", "profileDigest": digest(&campaign["profile"]),
        "campaignRef": {"id": campaign["campaignId"], "digest": digest(&campaign)},
        "slot": {"arm": "A", "pairId": "pair-one", "repetition": 1}, "metrics": metrics,
        "assertions": [{"id": "native-acceptance", "outcome": "pass"}],
    });
    let row = json!({
        "armDigest": known(&json!(digest(&arm))), "slot": arm["slot"], "metrics": metrics,
        "status": "success", "verifiedSuccess": true,
    });
    (arm, row, campaign)
}

#[test]
fn compatibility_projection_preserves_totals_and_additive_contracts() {
    let (arm, row, campaign) = fixture();
    let before = arm.clone();
    let projected = project(&arm, &row, &campaign, TIMESTAMP).unwrap();
    assert_eq!(arm, before);
    assert_eq!(
        projected["metrics"]["tokens"],
        json!({
            "input": known(&json!(100)), "output": known(&json!(20)), "total": known(&json!(120)),
            "reasoning": {"state": "unsupported"},
        })
    );
    assert_eq!(projected["metrics"]["filesRead"], unknown());
    assert_eq!(projected["metrics"]["toolCalls"], known(&json!(0)));
    assert_eq!(projected["dataSensitivity"], "internal");
    assert!(projected["metrics"].get("cachedInputTokens").is_none());
    assert!(projected["metrics"].get("fixCycles").is_none());
    let source = format!("admitted-arm-{}", &digest(&arm)[7..]);
    assert!(array(&projected, "measurementSources")
        .unwrap()
        .iter()
        .all(|row| row["sourceId"] == source && row["sourceKind"] == "derived"));
    assert_eq!(projected["assertions"]["rows"][1]["outcome"], "pass");
}

#[test]
fn incomplete_executor_preserves_the_native_pass_with_infrastructure_completion() {
    let (arm, mut row, campaign) = fixture();
    row["status"] = json!("infrastructure");
    row["verifiedSuccess"] = json!(false);
    let projected = project(&arm, &row, &campaign, TIMESTAMP).unwrap();
    assert_eq!(projected["status"]["outcome"], "infrastructure");
    assert_eq!(projected["status"]["coverageState"], "incomplete");
    assert_eq!(projected["assertions"]["rows"][0]["outcome"], "pass");
    assert_eq!(
        projected["assertions"]["rows"][1]["outcome"],
        "infrastructure"
    );
}

#[test]
fn unknown_withheld_and_unsupported_metrics_remain_distinct() {
    let (mut arm, mut row, campaign) = fixture();
    arm["metrics"]["filesRead"] = json!({"state": "withheld"});
    arm["metrics"]["filesChanged"] = json!({"state": "unsupported"});
    row["armDigest"] = known(&json!(digest(&arm)));
    row["metrics"] = arm["metrics"].clone();
    let projected = project(&arm, &row, &campaign, TIMESTAMP).unwrap();
    assert_eq!(
        projected["metrics"]["filesRead"],
        json!({"state": "withheld"})
    );
    assert_eq!(
        projected["metrics"]["filesChanged"],
        json!({"state": "unsupported"})
    );
    assert_eq!(projected["metrics"]["retryCount"], unknown());
}

#[test]
fn stale_and_contradictory_evidence_refuses() {
    let (arm, row, campaign) = fixture();
    for (path, value) in [
        (
            "/armDigest",
            known(&json!(format!("sha256:{}", "0".repeat(64)))),
        ),
        ("/metrics/totalTokens", known(&json!(125))),
        ("/slot/arm", json!("B")),
        ("/verifiedSuccess", json!(false)),
    ] {
        let mut bad = row.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(project(&arm, &bad, &campaign, TIMESTAMP).is_err());
    }
    let mut bad = campaign;
    bad["campaignId"] = json!("other");
    assert!(project(&arm, &row, &bad, TIMESTAMP).is_err());
}
