use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, Contracts, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const ACTORS: [&str; 5] = [
    "public",
    "identity.user",
    "identity.service",
    "system.job",
    "internal",
];
const SCOPE: [&str; 3] = ["tenant", "workspace", "user"];
const SECTIONS: [&str; 2] = ["capabilities", "roles"];
const REQUIRED: [&str; 12] = [
    "same-tenant-workspace-owner-allowed",
    "same-tenant-wrong-user-denied",
    "cross-tenant-denied-with-role-and-capability",
    "missing-authentication-denied",
    "missing-scope-denied",
    "capability-absent-denied",
    "ownership-mismatch-denied",
    "private-field-read-denied-for-member",
    "system-job-declared-grant-allowed",
    "system-job-wrong-job-denied",
    "deny-overrides-allow-for-archived",
    "public-title-read-denied",
];

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn unique<'a>(values: impl IntoIterator<Item = &'a Value>) -> bool {
    let mut seen = BTreeSet::new();
    values
        .into_iter()
        .all(|value| seen.insert(value.as_str().unwrap()))
}

fn declarations(document: &Value, name: &str, symbol: &Regex) {
    assert_eq!(document["schema_version"], "lekalo/authorization/v0.2.16");
    assert_eq!(document["identity"], "dev.lekalo.authorization@0.2.16");
    assert_eq!(
        document["profile_ref"],
        "dev.lekalo.authorization-profile@0.2.16"
    );
    let mut declared = BTreeSet::new();
    for section in SECTIONS {
        let declarations = rows(&document[section]);
        assert!(
            unique(declarations.iter().map(|entry| &entry["id"])),
            "{name}: duplicate {section}"
        );
        for entry in declarations {
            assert!(
                unique(rows(&entry["implies"])),
                "{name}: duplicate {section} implication"
            );
            declared.insert(entry["id"].as_str().unwrap());
        }
    }
    let policies = rows(&document["policies"]);
    let ids: BTreeSet<_> = policies
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert_eq!(policies.len(), ids.len(), "{name}: duplicate policy");
    for policy in policies {
        let id = policy["id"].as_str().unwrap();
        let actor = policy["actor"].as_str().unwrap();
        assert!(ACTORS.contains(&actor), "{name}:{id}: actor");
        assert!(
            matches!(policy["decision"].as_str(), Some("allow" | "deny")),
            "{name}:{id}: decision"
        );
        assert!(
            policy["error_ref"]
                .as_str()
                .is_some_and(|value| symbol.is_match(value)),
            "{name}:{id}: error reference"
        );
        assert!(
            unique(rows(&policy["applies_to"])),
            "{name}:{id}: duplicate apply target"
        );
        assert_eq!(
            actor == "system.job",
            policy["job"].is_string(),
            "{name}:{id}: job pairing"
        );
        if let Some(scope) = policy["scope"].as_object() {
            assert!(scope.len() <= SCOPE.len());
            assert!(
                scope
                    .keys()
                    .all(|dimension| SCOPE.contains(&dimension.as_str())),
                "{name}:{id}: unregistered scope"
            );
        }
        for section in SECTIONS {
            let references = rows(&policy[section]);
            assert!(
                unique(references),
                "{name}:{id}: duplicate {section} reference"
            );
            assert!(
                references.iter().all(|value| value
                    .as_str()
                    .is_some_and(|reference| declared.contains(reference))),
                "{name}:{id}: unresolved {section} reference"
            );
        }
        if let Some(reference) = policy.get("composition") {
            assert!(
                reference
                    .as_str()
                    .is_some_and(|value| symbol.is_match(value)),
                "{name}:{id}: composition reference"
            );
        }
    }
    for composition in rows(&document["compositions"]) {
        let id = composition["id"].as_str().unwrap();
        assert!(symbol.is_match(id), "{name}:{id}: composition ID");
        assert!(
            !ids.contains(id),
            "{name}:{id}: composition collides with policy"
        );
    }
}

fn successor(schemas: &Contracts, sample: &Value) -> Result<()> {
    let mut candidate = sample.clone();
    candidate["schema_version"] = json!("lekalo/authorization/v1.3.6");
    candidate["identity"] = json!("dev.lekalo.authorization@1.3.6");
    let mut mismatched = candidate.clone();
    mismatched["model_ref"]["schema_version"] = json!("1.3.6");
    if !rows(&mismatched["mappings"]).is_empty() {
        schemas.rejects("authorization-successor", &mismatched);
    }

    if let Some(mappings) = candidate["mappings"].as_array_mut() {
        for mapping in mappings {
            mapping["authorization_contract_ref"] = json!("dev.lekalo.authorization@1.3.6");
        }
    }
    for version in ["0.2.16", "0.8.0", "1.3.6"] {
        candidate["model_ref"]["schema_version"] = json!(version);
        schemas.validate("authorization-successor", &candidate)?;
    }
    candidate["model_ref"]["schema_version"] = json!("9.9.9");
    schemas.rejects("authorization-successor", &candidate);
    Ok(())
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[
        ("authorization", "authorization.schema.v0.2.16.json"),
        (
            "authorization-successor",
            "authorization.schema.v1.3.6.json",
        ),
    ])?;
    let root = "tests/fixtures/authorization/golden";
    let goldens: Vec<_> = fixtures(root)?
        .into_iter()
        .filter(|name| name.ends_with(".canonical.json"))
        .collect();
    let first = goldens.first().ok_or("no authorization goldens")?;
    let symbol = Regex::new(r"^[a-z][a-z0-9_]{0,62}(\.[a-z][a-z0-9_]{0,62}){1,2}$")?;
    let mut policies = 0;
    for name in &goldens {
        let document = read_json(&format!("{root}/{name}"))?;
        schemas.validate("authorization", &document)?;
        declarations(&document, name, &symbol);
        policies += rows(&document["policies"]).len();
    }
    successor(&schemas, &read_json(&format!("{root}/{first}"))?)?;
    let source = read_json("tests/fixtures/authorization/vectors.json")?;
    let vectors = source["vectors"]
        .as_array()
        .ok_or("missing authorization vectors")?;
    assert!(!vectors.is_empty(), "no authorization vectors");
    let mut names = BTreeSet::new();
    for vector in vectors {
        let name = vector["name"]
            .as_str()
            .ok_or("missing authorization vector name")?;
        assert!(names.insert(name), "duplicate vector {name}");
        match vector["expect"].as_str() {
            Some("allowed") => assert!(
                vector["expect_policy"]
                    .as_str()
                    .is_some_and(|policy| !policy.is_empty()),
                "missing policy for allowed vector {name}"
            ),
            Some("denied") => {}
            _ => return Err(format!("invalid authorization vector outcome: {name}").into()),
        }
    }
    for name in REQUIRED {
        assert!(
            names.contains(name),
            "missing authorization evaluation vector: {name}"
        );
    }
    Ok(
        json!({"ok": true, "goldens": goldens.len(), "policies": policies, "vectors": vectors.len()}),
    )
}
