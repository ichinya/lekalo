use lekalo_core::privacy::evaluate::{authorization_subject_digest, validate_decision_input};
use lekalo_core::privacy::{evaluate_decision, ExportDecision, FrozenRefs, TrustedContext};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Oracle {
    format_version: u32,
    baseline: Value,
    baseline_digest: String,
    inventory: Vec<InventoryCase>,
}

#[derive(Deserialize)]
struct InventoryCase {
    id: String,
    path: String,
    digest: String,
    malformed: bool,
    reason: String,
}

fn field<'a>(input: &'a mut Value, path: &str) -> &'a mut Value {
    let mut current = input;
    for segment in path.split('.') {
        let name = segment.strip_suffix("[]").unwrap_or(segment);
        current = current
            .get_mut(name)
            .unwrap_or_else(|| panic!("missing {path}"));
        if name != segment {
            current = current
                .get_mut(0)
                .unwrap_or_else(|| panic!("missing array member at {path}"));
        }
    }
    current
}

fn hash_token(text: &str) -> bool {
    let Some((prefix, hex)) = text.split_once(':') else {
        return false;
    };
    [
        "sha256",
        "subject-sha256",
        "repo-sha256",
        "source-sha256",
        "artifact-sha256",
        "classification-sha256",
    ]
    .contains(&prefix)
        && hex.len() == 64
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn mutate(input: &mut Value, path: &str) {
    let target = field(input, path);
    *target = match target {
        Value::Bool(value) => json!(!*value),
        Value::Number(value) => match value.as_i64() {
            Some(integer) => json!(integer + 1),
            None => json!(value.as_f64().unwrap() + 1.0),
        },
        Value::String(value) if hash_token(value) => {
            let last = if value.ends_with('0') { '1' } else { '0' };
            json!(format!("{}{last}", &value[..value.len() - 1]))
        }
        Value::String(value) => json!(match value.as_str() {
            "internal" | "retention-limited" => "confidential".to_owned(),
            "public" => "internal".to_owned(),
            "known" => "unknown".to_owned(),
            _ => format!("{value}-mutation"),
        }),
        Value::Null => json!({}),
        Value::Object(object) => {
            object.insert("unexpectedMutationField".into(), json!(true));
            return;
        }
        Value::Array(_) => panic!("inventory path must name a value, not an array: {path}"),
    };
}

fn reversed_keys(value: &Value) -> String {
    match value {
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(reversed_keys)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(members) => {
            let fields: Vec<_> = members
                .iter()
                .rev()
                .map(|(key, value)| format!("{}:{}", json!(key), reversed_keys(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        _ => value.to_string(),
    }
}

fn equivalent(input: &Value, oracle: &Oracle, context: &TrustedContext, name: &str) {
    assert_eq!(
        authorization_subject_digest(input, context.authorization_subject_profile()),
        oracle.baseline_digest,
        "{name}"
    );
    assert_eq!(
        evaluate_decision(input, context).output.reason_codes()[0],
        "policy.allow",
        "{name}"
    );
}

#[test]
fn privacy_subject_inventory_matches_reference_projection_and_binding() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let oracle: Oracle = serde_json::from_slice(
        &fs::read(root.join("../../tests/fixtures/privacy/authorization-subject-parity.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(oracle.format_version, 1);
    let context = TrustedContext::embedded().unwrap();
    let profile = context.authorization_subject_profile();
    assert_eq!(
        context.policy()["authorizationSubjectProfileRef"],
        json!(FrozenRefs::frozen().authorization_subject_profile)
    );
    assert_eq!(validate_decision_input(&oracle.baseline, context), None);
    assert_eq!(
        evaluate_decision(&oracle.baseline, context)
            .output
            .decision(),
        ExportDecision::Allow
    );
    assert_eq!(
        authorization_subject_digest(&oracle.baseline, profile),
        oracle.baseline_digest
    );

    let entries = profile["decisionSemanticInventory"].as_array().unwrap();
    assert_eq!(entries.len(), 68);
    assert_eq!(entries.len(), oracle.inventory.len());
    let mut malformed = 0;
    let mut binding_denials = 0;
    for (entry, expected) in entries.iter().zip(&oracle.inventory) {
        assert_eq!(entry["id"], expected.id);
        assert_eq!(entry["path"], expected.path);
        let mut input = oracle.baseline.clone();
        mutate(&mut input, &expected.path);
        let actual_digest = authorization_subject_digest(&input, profile);
        assert_ne!(actual_digest, oracle.baseline_digest, "{}", expected.id);
        assert_eq!(actual_digest, expected.digest, "{}", expected.id);
        let decision = evaluate_decision(&input, context);
        assert_eq!(decision.malformed, expected.malformed, "{}", expected.id);
        assert_eq!(
            decision.output.reason_codes()[0],
            expected.reason,
            "{}",
            expected.id
        );
        if decision.malformed {
            malformed += 1;
        } else {
            assert_eq!(expected.reason, "evidence.binding-mismatch");
            binding_denials += 1;
        }
    }
    assert_eq!((malformed, binding_denials), (47, 21));

    let reversed = reversed_keys(&oracle.baseline);
    assert_ne!(
        reversed,
        oracle.baseline.to_string(),
        "permutation must exercise different wire bytes"
    );
    let reordered = serde_json::from_str(&reversed).unwrap();
    equivalent(&reordered, &oracle, context, "object key order");
    for pointer in [
        "/derivedArtifact/sourceArtifacts",
        "/derivedArtifact/sourceArtifacts/0/dataSensitivity",
        "/derivedArtifact/declassificationDecision/removedSensitivities",
        "/derivedArtifact/appliedTransforms",
        "/constraints",
    ] {
        let mut input = oracle.baseline.clone();
        let items = input.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
        items.reverse();
        assert_ne!(input, oracle.baseline, "permutation must change {pointer}");
        equivalent(&input, &oracle, context, pointer);
    }
    let mut trace_only = oracle.baseline.clone();
    trace_only["constraints"][0]["constraintRef"]["evidenceDigest"] =
        json!(format!("sha256:{}", "f".repeat(64)));
    equivalent(
        &trace_only,
        &oracle,
        context,
        "non-authorizing trace reference",
    );
    let mut numeric_spelling = oracle.baseline.clone();
    numeric_spelling["valueState"]["value"] = serde_json::from_str("-0.0").unwrap();
    equivalent(
        &numeric_spelling,
        &oracle,
        context,
        "equivalent numeric spelling",
    );
    for pointer in ["/dataSensitivity", "/derivedArtifact/sourceArtifacts"] {
        let mut input = oracle.baseline.clone();
        let items = input.pointer_mut(pointer).unwrap().as_array_mut().unwrap();
        items.push(items[0].clone());
        assert!(
            evaluate_decision(&input, context).malformed,
            "{pointer} duplicates"
        );
    }
}
