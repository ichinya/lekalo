use crate::framework_lift_fixtures::digest;
use crate::framework_lift_gate::{known, rows, slot, unknown, Gate, INVALID, METRIC};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::fs;

pub(super) fn lexemes(gate: &Gate) -> Result<()> {
    for (family, name, key, integer) in [
        ("baseline", "approved", "revision", 1),
        ("task", "priority", "taskVersion", 1),
        ("campaign", "scheduled", "randomizationSeed", 1),
        ("arm", "b-neutral", "attempt", 0),
        ("result", "negative", "attempt", 0),
    ] {
        let file = gate.input_path(family, name)?;
        let raw = fs::read_to_string(&file)?;
        let expected: Value = serde_json::from_str(&raw)?;
        let needle = format!("\"{key}\":{integer}");
        let original = gate.validate(family, &file, None)?;
        let spelling = |lexeme: &str| raw.replacen(&needle, &format!("\"{key}\":{lexeme}"), 1);
        for lexeme in [
            format!("{integer}.0"),
            format!("{integer}e0"),
            format!("{integer}E+0"),
            if integer == 0 {
                "0.00e-2".into()
            } else {
                "100e-2".into()
            },
        ] {
            let encoded = spelling(&lexeme);
            assert_ne!(encoded, raw, "numeric spelling must change the raw input");
            gate.schemas
                .validate(family, &serde_json::from_str(&encoded)?)?;
            let proof = gate.validate(
                family,
                &gate.raw_file("integer-lexeme.json", &encoded)?,
                None,
            )?;
            assert_eq!(proof.value, expected);
            assert_eq!(
                proof.bytes, original.bytes,
                "exact CLI bytes agree with integral spelling"
            );
            assert_eq!(digest(&proof.value), digest(&expected));
        }
        for lexeme in ["1.5", "-1.0", "9007199254740992.0", "1e309"] {
            let encoded = spelling(lexeme);
            if let Ok(value) = serde_json::from_str::<Value>(&encoded) {
                gate.schemas.rejects(family, &value);
            }
            gate.denied_raw(family, &encoded, INVALID)?;
        }
        for lexeme in [
            "NaN",
            "Infinity",
            "01.0",
            "1.",
            "1e",
            "1e+",
            "1.000000000000000000001",
        ] {
            gate.denied_raw(family, &spelling(lexeme), INVALID)?;
        }
    }

    let task = fs::read_to_string(&gate.inputs.task)?;
    for lexeme in [
        "9007199254740991.0",
        "9007199254740991e0",
        "90071992547409910e-1",
    ] {
        let encoded = task.replacen("\"taskVersion\":1", &format!("\"taskVersion\":{lexeme}"), 1);
        let mut integral: Value = serde_json::from_str(&task)?;
        integral["taskVersion"] = json!(9_007_199_254_740_991u64);
        gate.schemas
            .validate("task", &serde_json::from_str(&encoded)?)?;
        let original = gate.validate(
            "task",
            &gate.file("maximum-integral.json", &integral)?,
            None,
        )?;
        let alternative = gate.validate(
            "task",
            &gate.raw_file("maximum-integer.json", &encoded)?,
            None,
        )?;
        assert_eq!(alternative.bytes, original.bytes);
    }

    let raw = fs::read_to_string(gate.input_path("result", "negative")?)?;
    let encoded = raw.replacen("\"numerator\":-100", "\"numerator\":-1.00e2", 1);
    let response = gate.validate(
        "result",
        &gate.raw_file("signed-integer.json", &encoded)?,
        None,
    )?;
    assert_eq!(response.value, gate.fixture("result", "negative")?);
    Ok(())
}

fn reject_tokens(gate: &Gate, value: &Value) -> Result<()> {
    gate.schemas.validate("arm", value)?;
    gate.denied("arm", value, METRIC)?;
    gate.record(value, Some(METRIC))?;
    gate.compare(
        &[&gate.file("inconsistent-tokens.json", value)?],
        Some(METRIC),
    )?;
    Ok(())
}

fn set_metric(value: &mut Value, original: &Value, metric: &str, measurement: Value) {
    let source = if measurement["state"] == "known" {
        let mut source = original["measurementSources"][0].clone();
        source["metric"] = json!(metric);
        Some(source)
    } else {
        None
    };
    value["metrics"][metric] = measurement;
    let sources = value["measurementSources"].as_array_mut().unwrap();
    sources.retain(|entry| entry["metric"] != metric);
    sources.extend(source);
}

fn totals(gate: &Gate, token_arm: &Value) -> Result<()> {
    let task = gate.fixture("task", "priority")?;
    let max = task["limits"]["maxTokens"].as_u64().unwrap();
    for (metric, value) in [
        ("totalTokens", 0),
        ("totalTokens", 39),
        ("totalTokens", 51),
        ("inputTokens", max + 1),
        ("outputTokens", max + 1),
    ] {
        let mut inconsistent = token_arm.clone();
        inconsistent["metrics"][metric]["value"] = json!(value);
        reject_tokens(gate, &inconsistent)?;
    }
    let mut partial = token_arm.clone();
    set_metric(&mut partial, token_arm, "outputTokens", unknown());
    partial["metrics"]["totalTokens"]["value"] = json!(39);
    reject_tokens(gate, &partial)?;

    for state in ["unknown", "unsupported", "withheld"] {
        for (input, output) in [(max + 1, 10), (40, max + 1), (6000, 6000), (40, 10)] {
            let mut arm = token_arm.clone();
            set_metric(&mut arm, token_arm, "totalTokens", json!({"state": state}));
            arm["metrics"]["inputTokens"]["value"] = json!(input);
            arm["metrics"]["outputTokens"]["value"] = json!(output);
            gate.record(&arm, None)?;
            let result = gate
                .compare(&[&gate.file("partial-tokens.json", &arm)?], None)?
                .value;
            let row = slot(&result, "pair-two", "B");
            assert_eq!(
                row["status"],
                if input + output > max {
                    "task"
                } else {
                    "unsupported"
                }
            );
            assert_eq!(row["verifiedSuccess"], false);
            assert_eq!(row["metrics"]["totalTokens"], json!({"state": state}));
        }
    }
    let mut inclusive = token_arm.clone();
    inclusive["metrics"]["inputTokens"]["value"] = json!(max - 10);
    inclusive["metrics"]["totalTokens"]["value"] = json!(max);
    let response = gate.compare(&[&gate.file("inclusive-token-cap.json", &inclusive)?], None)?;
    assert_eq!(
        slot(&response.value, "pair-two", "B")["verifiedSuccess"],
        true
    );
    let mut subsets = token_arm.clone();
    set_metric(&mut subsets, token_arm, "reasoningTokens", known(5));
    let response = gate.compare(&[&gate.file("token-subsets.json", &subsets)?], None)?;
    assert_eq!(
        slot(&response.value, "pair-two", "B")["verifiedSuccess"],
        true,
        "cache and reasoning are charged once"
    );
    let mut forged = gate.fixture("result", "negative")?;
    forged["rows"][0]["metrics"]["totalTokens"]["value"] = json!(0);
    gate.denied("result", &forged, METRIC)?;
    Ok(())
}

fn subset_parity(gate: &Gate, arm: &Value, refuses: bool) -> Result<()> {
    gate.schemas.validate("arm", arm)?;
    let mut imported = gate.fixture("result", "negative")?;
    let row = imported["rows"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["slot"]["arm"] == "B" && row["slot"]["pairId"] == "pair-two")
        .unwrap();
    row["metrics"] = arm["metrics"].clone();
    assert_eq!(row["verifiedSuccess"], true);
    assert_eq!(row["firstPassSuccess"], true);
    gate.schemas.validate("result", &imported)?;

    let arm_path = gate.file("subset-arm.json", arm)?;
    let result_path = gate.file("subset-result.json", &imported)?;
    let expected = refuses.then_some(METRIC);
    let replies = [
        (gate.validate("result", &result_path, expected)?, true),
        (gate.validate("arm", &arm_path, expected)?, false),
        (
            gate.run(
                &[
                    ["record-arm"].as_slice(),
                    &gate.inputs.args(),
                    &["--input", &arm_path],
                ]
                .concat(),
                expected,
            )?,
            false,
        ),
        (gate.compare(&[&arm_path], expected)?, true),
    ];
    for (reply, result) in replies {
        if refuses {
            assert!(rows(&reply.value, "diagnostics")
                .iter()
                .any(|d| d["id"] == METRIC && d["data"]["detail"] == "subset-count"));
        } else {
            let observed = if result {
                slot(&reply.value, "pair-two", "B")
            } else {
                &reply.value
            };
            assert_eq!(observed["metrics"], arm["metrics"]);
            if result {
                assert_eq!(observed["status"], "success");
                assert_eq!(observed["verifiedSuccess"], true);
                assert_eq!(observed["firstPassSuccess"], true);
            }
        }
    }
    Ok(())
}

fn subsets(gate: &Gate, token_arm: &Value) -> Result<()> {
    for (part, parent, opposite, inverted, known_part) in [
        ("cachedInputTokens", "inputTokens", "outputTokens", 41, 20),
        ("reasoningTokens", "outputTokens", "inputTokens", 11, 5),
    ] {
        let mut invalid = token_arm.clone();
        set_metric(&mut invalid, token_arm, opposite, unknown());
        set_metric(&mut invalid, token_arm, part, known(inverted));
        subset_parity(gate, &invalid, true)?;

        let mut equal = token_arm.clone();
        let limit = equal["metrics"][parent]["value"].as_u64().unwrap();
        set_metric(&mut equal, token_arm, part, known(limit));
        subset_parity(gate, &equal, false)?;
        for unavailable in ["unknown", "unsupported", "withheld"] {
            let mut missing_subset = token_arm.clone();
            set_metric(
                &mut missing_subset,
                token_arm,
                part,
                json!({"state": unavailable}),
            );
            subset_parity(gate, &missing_subset, false)?;
            let mut missing_parent = token_arm.clone();
            set_metric(
                &mut missing_parent,
                token_arm,
                parent,
                json!({"state": unavailable}),
            );
            set_metric(&mut missing_parent, token_arm, part, known(known_part));
            subset_parity(gate, &missing_parent, false)?;
        }
    }
    Ok(())
}

pub(super) fn verify(gate: &Gate) -> Result<()> {
    let arm = gate.fixture("arm", "b-neutral")?;
    totals(gate, &arm)?;
    subsets(gate, &arm)
}
