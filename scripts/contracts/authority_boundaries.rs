use crate::authority_matrix::{load, verify_manifest, PROFILES};
use lekalo_contract_gates::{read_json, repository, sha256, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::io::Write;

const BASELINE_KINDS: &[&str] = &[
    "source-native.source-code",
    "source-native.native-test",
    "generated.code",
    "native.source-map",
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BoundaryReceipt {
    pattern: String,
    path: String,
    conditional: bool,
    allowed: usize,
    relabel_denials: usize,
    decisions_digest: String,
}

fn sample(pattern: &str) -> String {
    let mut output = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' => {
                while chars.next_if_eq(&'*').is_some() {}
                output.push_str("sample");
            }
            '?' => output.push('q'),
            _ => output.push(ch),
        }
    }
    output
}

#[test]
fn decisions_match_the_independent_boundary_oracle_for_both_pinned_matrices() -> Result<()> {
    let root = repository();
    let manifest = verify_manifest(root)?;
    let mut receipts: BTreeMap<String, Vec<BoundaryReceipt>> =
        serde_json::from_value(read_json("tests/fixtures/authority/boundary-parity.json")?)?;
    for profile in &PROFILES {
        let expected = receipts
            .remove(profile.version)
            .ok_or("missing boundary oracle profile")?;
        let (matrix, document) = load(root, &manifest, profile, None)?;
        assert_eq!(matrix.boundary_patterns().count(), expected.len());
        let mut decisions = 0;
        for ((pattern, conditional), receipt) in matrix.boundary_patterns().zip(expected) {
            assert_eq!(pattern, receipt.pattern);
            assert_eq!(conditional, receipt.conditional);
            let path = sample(pattern);
            assert_eq!(path, receipt.path);
            let declared = ["pathBoundaries", "conditionalPathBoundaries"]
                .into_iter()
                .flat_map(|key| document[key].as_array().unwrap())
                .find(|entry| entry["pattern"] == pattern)
                .ok_or("undeclared boundary")?;
            let mut observed = Vec::new();
            let mut allowed = 0;
            let mut relabel_denials = 0;
            for kind in matrix.kinds() {
                let relabel = BASELINE_KINDS.contains(&kind.id.as_str())
                    && !declared["artifactKinds"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(kind.id));
                for actor in &matrix.actors {
                    for (operation, reference) in [("read", "source"), ("write", "target")] {
                        let mut input = json!({"action": operation, "actor": actor,
                            reference: {"artifactKind": kind.id, "path": path}});
                        if conditional {
                            input["context"] = json!({"hlvLayoutConfirmed": true});
                        }
                        let decision = matrix.evaluate(&input)?;
                        if relabel {
                            assert!(
                                !decision.allowed,
                                "{pattern}: {} relabeled by {actor}",
                                kind.id
                            );
                            relabel_denials += 1;
                        }
                        allowed += usize::from(decision.allowed);
                        decisions += 1;
                        writeln!(observed, "{}", serde_json::to_string(&decision)?)?;
                    }
                }
            }
            assert_eq!(allowed, receipt.allowed, "{pattern}");
            assert_eq!(relabel_denials, receipt.relabel_denials, "{pattern}");
            assert_eq!(sha256(observed), receipt.decisions_digest, "{pattern}");
        }
        println!(
            "{} matched {decisions} authority boundary decisions",
            profile.version
        );
    }
    assert!(receipts.is_empty());
    Ok(())
}

fn kinds(matrix: &Value) -> &[Value] {
    matrix["artifactKinds"].as_array().unwrap()
}

#[test]
fn reviewed_successor_keeps_the_predecessors_order_and_capabilities() -> Result<()> {
    let manifest = verify_manifest(repository())?;
    let (_, successor) = load(repository(), &manifest, &PROFILES[0], None)?;
    let (_, baseline) = load(repository(), &manifest, &PROFILES[1], None)?;
    let baseline_kinds = kinds(&baseline);
    let successor_kinds = kinds(&successor);
    let stable = [
        "id",
        "canonicalOwner",
        "classification",
        "allowedPaths",
        "allowedWriters",
        "allowedReaders",
    ];
    for (old, new) in baseline_kinds.iter().zip(successor_kinds) {
        for field in stable {
            assert_eq!(old[field], new[field], "stable {field} for {}", old["id"]);
        }
    }
    assert_eq!(baseline_kinds.len(), 49);
    assert_eq!(successor_kinds.len(), 57);
    let required = [
        "authority.contract",
        "authority.contract-manifest",
        "privacy.policy",
        "privacy.export-schema",
        "diagnostics.raw-tool-output",
        "context.capsule",
        "trace.manifest",
        "ai.prompt",
        "ai.response",
        "ai.tool-transcript",
        "metrics.evaluation-evidence",
        "fixture",
        "repository.identity",
        "native.symbol-identity",
        "native.source-map",
        "consumer.model",
        "consumer.target-bindings",
        "export.artifact",
        "export.decision",
        "redaction.artifact",
        "redaction.decision",
        "aggregate.artifact",
        "aggregate.decision",
    ];
    let find = |id| {
        successor_kinds
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}"))
    };
    let unique = successor_kinds
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect::<HashSet<_>>();
    for id in required {
        assert!(unique.contains(id), "missing {id}");
    }
    for id in [
        "source-native.source-code",
        "source-native.native-test",
        "fixture",
        "repository.identity",
        "native.symbol-identity",
        "native.source-map",
    ] {
        assert_eq!(find(id)["allowedWriters"], json!(["source-native"]));
    }
    assert_eq!(
        find("metrics.evaluation-evidence")["allowedWriters"],
        json!(["hlv"])
    );
    Ok(())
}
