use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const SECTIONS: &[&str] = &[
    "symbol",
    "policies",
    "effects",
    "dependencies",
    "scenarios",
    "public-impact",
    "bindings",
    "types",
    "closure",
];
const GAPS: &[&str] = &[
    "closure-bounded",
    "detected-effects-absent",
    "error-contracts-unrepresentable",
    "no-description",
    "no-effects",
    "no-policies",
    "no-relevant-bindings",
    "no-scenario-coverage",
];

fn fact_id(section: &str, fact: &Value) -> String {
    let text = |field: &str| fact[field].as_str().unwrap();
    match section {
        "symbol" | "types" | "policies" | "scenarios" | "bindings" => text("id").to_owned(),
        "effects" => {
            let resource = &fact["resource"];
            let id = resource["id"].as_str().unwrap();
            let subject = fact["field"]
                .as_str()
                .map_or_else(|| id.to_owned(), |field| format!("{id}.{field}"));
            format!(
                "effect:{}:{}->{}:{subject}#{}",
                text("kind"),
                text("operation"),
                resource["kind"].as_str().unwrap(),
                fact["occurrence"]
            )
        }
        _ => format!(
            "edge:{}:{}->{}#{}",
            text("relation"),
            text("from"),
            text("to"),
            fact["occurrence"]
        ),
    }
}

fn capsule_facts(name: &str, capsule: &Value) -> Result<usize> {
    assert_eq!(capsule["schemaVersion"], "lekalo/context/v0.2.16", "{name}");
    assert_eq!(capsule["identity"], "dev.lekalo.context@0.2.16", "{name}");
    assert_eq!(
        capsule["estimator"]["identity"], "dev.lekalo.estimator.chars-4@0.2.16",
        "{name}"
    );
    assert!(
        capsule["irDigest"].as_str().unwrap().starts_with("sha256:"),
        "{name}"
    );

    let included = capsule["manifest"]["included"].as_array().unwrap();
    let excluded = capsule["manifest"]["excluded"].as_array().unwrap();
    let coverage = &capsule["coverage"];
    let budget = &capsule["budget"];
    assert_eq!(
        coverage["candidates"],
        included.len() + excluded.len(),
        "{name}"
    );
    assert_eq!(coverage["included"], included.len(), "{name}");
    assert_eq!(coverage["excluded"], excluded.len(), "{name}");
    assert_eq!(budget["fits"], excluded.is_empty(), "{name}");
    assert!(
        !excluded.is_empty()
            || budget["estimated"].as_u64().unwrap() <= budget["limit"].as_u64().unwrap(),
        "{name}: a fitting budget exceeds its limit"
    );

    let mut emitted = BTreeSet::new();
    for (section, facts) in capsule["sections"].as_object().unwrap() {
        assert!(
            SECTIONS.contains(&section.as_str()),
            "{name}: unknown section {section}"
        );
        for fact in facts.as_array().unwrap() {
            let id = fact_id(section, fact);
            assert!(emitted.insert(id.clone()), "{name}: duplicate fact {id}");
        }
    }

    let mut seen = BTreeSet::new();
    let mut previous_rank = 0;
    for (is_included, row) in included
        .iter()
        .map(|row| (true, row))
        .chain(excluded.iter().map(|row| (false, row)))
    {
        let id = row["id"].as_str().unwrap();
        assert!(seen.insert(id), "{name}: duplicate manifest row {id}");
        let section = row["section"].as_str().unwrap();
        let rank = SECTIONS
            .iter()
            .position(|candidate| *candidate == section)
            .ok_or_else(|| format!("{name}: unknown manifest section {section}"))?;
        assert!(
            previous_rank <= rank,
            "{name}: manifest walk out of order at {id}"
        );
        previous_rank = rank;
        if is_included {
            assert!(emitted.contains(id), "{name}: missing included fact {id}");
        } else if row["reason"] == "budget" {
            assert!(
                !emitted.contains(id),
                "{name}: emitted budget exclusion {id}"
            );
        }
    }

    let mut gap_order = Vec::new();
    let mut standing_gap = false;
    for gap in capsule["gaps"].as_array().unwrap() {
        let id = gap["gap"].as_str().unwrap();
        assert!(GAPS.contains(&id), "{name}: unknown gap {id}");
        standing_gap |= id == "error-contracts-unrepresentable";
        let symbols = gap.get("symbols").cloned().unwrap_or_else(|| json!([]));
        gap_order.push(serde_json::to_string(&(id, symbols))?);
    }
    assert!(standing_gap, "{name}: missing error contracts gap");
    assert!(gap_order.is_sorted(), "{name}: unordered gaps");

    let bytes = serde_json::to_string(capsule)?;
    for marker in [r"\\", r"C:\", "C:/", ".env", "\0"] {
        assert!(
            !bytes.contains(marker),
            "{name}: private data marker {marker:?}"
        );
    }
    Ok(emitted.len())
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[("context", "context-capsule.schema.v0.2.16.json")])?;
    let folder = "tests/fixtures/context/golden";
    let goldens = fixtures(folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !name.ends_with(".envelope.json"))
        .collect::<Vec<_>>();
    assert!(!goldens.is_empty(), "missing context goldens");
    let mut facts = 0;
    for name in &goldens {
        let capsule = read_json(&format!("{folder}/{name}"))?;
        schemas.validate("context", &capsule)?;
        facts += capsule_facts(name, &capsule)?;
    }
    Ok(json!({"ok": true, "validator": "boon", "goldens": goldens.len(), "facts": facts}))
}
