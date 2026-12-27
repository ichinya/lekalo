use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, sha256, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const NODE_KINDS: &[&str] = &[
    "project",
    "module",
    "type",
    "entity",
    "operation",
    "policy",
    "event",
    "effect",
    "endpoint",
    "scenario",
    "target-binding",
    "requirement",
];
const RELATION_KINDS: &[&str] = &[
    "requires",
    "references",
    "accepts",
    "returns",
    "reads",
    "writes",
    "emits",
    "authorizes",
    "exposes",
    "implements",
    "verifies",
    "derived_from",
];
const RISK_DIMENSIONS: &[&str] = &[
    "public_contract",
    "migration_data",
    "transaction",
    "authorization",
    "portability",
    "effects",
    "bindings_artifacts",
    "scenarios_tests",
];
const GATE_STATES: &[&str] = &["selected", "not-required", "unknown", "blocked"];
const SECTION_STATES: &[&str] = &[
    "complete",
    "incomplete",
    "stale",
    "unknown",
    "unsupported",
    "conflicting",
];
const SURFACES: &[&str] = &[
    "graph",
    "effects",
    "changed-inputs",
    "detected-evidence",
    "manifests",
    "scenarios",
    "tests",
];
const SECTION_KEYS: &[&str] = &[
    "state",
    "complete",
    "returned",
    "omitted",
    "frontier",
    "reasonRefs",
    "provenance",
    "confidence",
];
const ITEM_KEYS: &[&str] = &[
    "subject",
    "scope",
    "distance",
    "reasonRefs",
    "pathRefs",
    "evidenceState",
    "confidence",
    "riskRefs",
    "requiredGateRefs",
];
const DOCUMENT_KEYS: &[&str] = &[
    "schemaVersion",
    "identity",
    "algorithm",
    "modelVersion",
    "project",
    "input",
    "request",
    "roots",
    "direct",
    "transitive",
    "mandatoryPublic",
    "risks",
    "targets",
    "artifacts",
    "scenarios",
    "tests",
    "gates",
    "explanations",
    "evidence",
    "completeness",
    "diagnosticRefs",
    "digest",
];

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn assert_node_order<'a>(location: &str, ids: impl Iterator<Item = &'a str>) {
    let keys = ids.map(|id| {
        let kind = id.split_once(':').map_or("", |(kind, _)| kind);
        let rank = NODE_KINDS
            .iter()
            .position(|candidate| *candidate == kind)
            .unwrap_or_else(|| panic!("{location}: unknown node kind in {id}"));
        (rank, id)
    });
    assert!(keys.is_sorted(), "{location}: nodes out of order");
}

fn verify_golden(name: &str, impact: &Value) -> Result<usize> {
    let mut payload = impact.clone();
    payload["digest"] = json!("");
    assert_eq!(
        impact["digest"],
        sha256(serde_json::to_vec(&payload)?),
        "{name}: digest"
    );
    let keys: Vec<_> = impact
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, DOCUMENT_KEYS, "{name}: field order");
    assert_node_order(name, items(&impact["roots"]).iter().map(text));

    let paths = items(&impact["explanations"]);
    let path_ids: BTreeSet<_> = paths.iter().map(|path| text(&path["pathId"])).collect();
    let mut total_items = 0;
    for (section_name, scope) in [
        ("direct", "direct"),
        ("transitive", "transitive"),
        ("mandatoryPublic", "mandatory-public"),
    ] {
        let section = &impact[section_name];
        let location = format!("{name}/{section_name}");
        for field in SECTION_KEYS {
            assert!(section.get(field).is_some(), "{location}: missing {field}");
        }
        assert!(
            SECTION_STATES.contains(&text(&section["state"])),
            "{location}: state"
        );
        assert!(
            section["complete"].is_boolean(),
            "{location}: complete flag"
        );
        let section_items = items(&section["items"]);
        for item in section_items {
            for field in ITEM_KEYS {
                assert!(
                    item.get(field).is_some(),
                    "{location}: missing item field {field}"
                );
            }
            assert_eq!(item["scope"], scope, "{location}: wrong scope");
            assert!(
                item["distance"].as_u64().unwrap() >= 1,
                "{location}: distance"
            );
            let refs = items(&item["pathRefs"]);
            assert!(
                !refs.is_empty(),
                "{location}: unexplained {}",
                item["subject"]
            );
            for reference in refs {
                let id = text(reference);
                assert!(path_ids.contains(id), "{location}: dangling path {id}");
            }
        }
        assert_node_order(
            &location,
            section_items.iter().map(|item| text(&item["subject"])),
        );
        total_items += section_items.len();
    }

    let risks = items(&impact["risks"]["items"]);
    assert!(
        risks
            .iter()
            .map(|risk| text(&risk["dimension"]))
            .is_sorted(),
        "{name}: risk order"
    );
    for risk in risks {
        assert!(
            RISK_DIMENSIONS.contains(&text(&risk["dimension"])),
            "{name}: risk dimension"
        );
        assert!(
            SECTION_STATES.contains(&text(&risk["state"])),
            "{name}: risk state"
        );
        if risk["state"] == "unknown" {
            assert_eq!(risk["confidence"], "unknown", "{name}: risk confidence");
        }
    }

    let gates = items(&impact["gates"]["items"]);
    let gate_ids = || gates.iter().map(|gate| text(&gate["gateId"]));
    assert!(gate_ids().is_sorted(), "{name}: gate order");
    assert!(
        gate_ids().any(|id| id == "impact.gate.semantic-validate"),
        "{name}: missing semantic validation gate"
    );
    for gate in gates {
        assert!(
            GATE_STATES.contains(&text(&gate["state"])),
            "{name}: gate state"
        );
        assert!(
            text(&gate["gateId"]).starts_with("impact.gate."),
            "{name}: gate id"
        );
    }

    for path in paths {
        let relations = items(&path["relationKinds"]);
        let edges = items(&path["orderedEdges"]);
        assert!(
            relations
                .iter()
                .all(|relation| RELATION_KINDS.contains(&text(relation))),
            "{name}: unknown path relation"
        );
        assert!(
            !edges.is_empty() && edges.len() + 1 >= relations.len(),
            "{name}: inconsistent explanation path"
        );
    }

    let surfaces = || {
        items(&impact["evidence"]["items"])
            .iter()
            .map(|surface| text(&surface["surface"]))
    };
    assert!(surfaces().is_sorted(), "{name}: evidence order");
    assert!(
        surfaces().all(|surface| SURFACES.contains(&surface)),
        "{name}: unknown evidence surface"
    );
    let completeness = &impact["completeness"];
    assert!(
        SECTION_STATES.contains(&text(&completeness["state"])),
        "{name}: completeness state"
    );
    if completeness["complete"] == true {
        assert_eq!(
            completeness["state"], "complete",
            "{name}: inconsistent completeness"
        );
    }
    Ok(total_items)
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[
        ("legacy", "impact.schema.v0.2.16.json"),
        ("successor", "impact.schema.v0.8.0.json"),
    ])?;
    let folder = "tests/fixtures/impact/golden";
    let goldens = fixtures(folder)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<Vec<_>>();
    assert!(!goldens.is_empty(), "missing impact goldens");
    let mut count = 0;
    for name in &goldens {
        let impact = read_json(&format!("{folder}/{name}"))?;
        schemas.validate("legacy", &impact)?;
        count += verify_golden(name, &impact)?;
    }
    let watch = read_json("tests/fixtures/watch/golden/successor-result.json")?;
    let successor = &watch["impact"];
    schemas.validate("successor", successor)?;
    assert_eq!(successor["algorithm"], "dev.lekalo.impact.algorithm@0.2.16");
    schemas.rejects("legacy", successor);
    let stale_pins = [
        ("modelVersion", "0.2.16"),
        ("modelVersion", "0.8.1"),
        ("identity", "dev.lekalo.impact@0.2.16"),
        ("schemaVersion", "lekalo/impact/v0.2.16"),
    ];
    for (field, stale) in stale_pins {
        let mut document = successor.clone();
        document[field] = json!(stale);
        schemas.rejects("successor", &document);
    }
    Ok(json!({
        "ok": true, "validator": "boon", "goldens": goldens.len(), "items": count,
        "successorGoldens": 1, "successorRefusals": stale_pins.len(),
    }))
}
