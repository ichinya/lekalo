use crate::{fixtures, schema_names};
use lekalo_contract_gates::{read_json, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

fn entries(document: &Value) -> &[Value] {
    document["entries"].as_array().expect("registry entries")
}

fn ids(entries: &[Value]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| entry["id"].as_str().expect("rule ID"))
        .collect()
}

fn sorted_unique(values: &[&str], label: &str) {
    assert_eq!(
        values.iter().collect::<BTreeSet<_>>().len(),
        values.len(),
        "{label}: repeated rule"
    );
    assert!(
        values.windows(2).all(|pair| pair[0] < pair[1]),
        "{label}: rules are out of order"
    );
}

pub(super) fn registry_rules(registry: &Value) -> BTreeMap<&str, &Value> {
    let rules = entries(registry);
    sorted_unique(&ids(rules), "registry");
    let codes: BTreeSet<_> = rules
        .iter()
        .map(|rule| rule["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes.len(), rules.len(), "duplicate diagnostic codes");
    let mut by_id = BTreeMap::new();
    for rule in rules {
        let id = rule["id"].as_str().unwrap();
        by_id.insert(id, rule);
        assert_eq!(rule["message_id"], rule["id"]);
        assert!(matches!(
            rule["lifecycle"].as_str(),
            Some("active" | "reserved" | "retired")
        ));
        if rule["lifecycle"] == "retired" {
            assert!(
                rule["replacement"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty()),
                "{id}: retired rule has no replacement"
            );
        }
        let fields = rule["data_fields"].as_array().unwrap();
        let names: BTreeSet<_> = fields
            .iter()
            .map(|field| field["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), fields.len(), "{id}: duplicate data field");
    }
    by_id
}

pub fn diagnostics() -> Result<Value> {
    let contracts = schema_names(&[
        ("diagnostic", "diagnostic.schema.v0.2.16.json"),
        ("registry", "diagnostic-registry.schema.v0.6.4.json"),
    ])?;
    let registry = read_json("contracts/diagnostic-registry.v0.6.4.json")?;
    contracts.validate("registry", &registry)?;
    let by_id = registry_rules(&registry);
    const ROOT: &str = "tests/fixtures/diagnostics";
    let mut envelopes = 0;
    let mut checked = 0;
    for name in fixtures(ROOT)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
    {
        let document = read_json(&format!("{ROOT}/{name}"))?;
        let diagnostics = document["diagnostics"]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: missing diagnostics"));
        assert!(!diagnostics.is_empty(), "{name}: empty diagnostics");
        let mut seen = BTreeSet::new();
        let mut reasons = Vec::new();
        for row in diagnostics {
            contracts
                .validate("diagnostic", row)
                .map_err(|error| format!("{name}: {error}"))?;
            let id = row["id"].as_str().unwrap();
            let rule = by_id
                .get(id)
                .unwrap_or_else(|| panic!("{name}: unregistered ID {id}"));
            assert!(
                rule["allowed_statuses"]
                    .as_array()
                    .unwrap()
                    .contains(&document["status"]),
                "{name}: status is not registered for {id}"
            );
            for (wire, registered) in [
                ("code", "code"),
                ("severity", "default_severity"),
                ("category", "category"),
                ("message", "default_message"),
            ] {
                assert_eq!(row[wire], rule[registered], "{name}/{id}: {wire}");
            }
            if seen.insert(id) {
                reasons.push(id);
            }
            checked += 1;
        }
        assert_eq!(
            document["reasonCodes"],
            json!(reasons),
            "{name}: reason-code projection differs"
        );
        envelopes += 1;
    }
    Ok(
        json!({"ok": true, "validator": "boon", "registryEntries": by_id.len(),
        "envelopes": envelopes, "diagnosticItems": checked}),
    )
}

fn severity(value: &Value) -> usize {
    match value.as_str() {
        Some("info") => 0,
        Some("warning") => 1,
        Some("error") => 2,
        _ => panic!("Unknown severity {value}"),
    }
}

pub fn validation() -> Result<Value> {
    let contracts = schema_names(&[("validation", "validation-profile.schema.v0.6.4.json")])?;
    let registry = read_json("contracts/diagnostic-registry.v0.6.4.json")?;
    assert_eq!(registry["registry_version"], "0.6.4");
    let by_id: BTreeMap<_, _> = entries(&registry)
        .iter()
        .map(|rule| (rule["id"].as_str().unwrap(), rule))
        .collect();
    let owned: BTreeSet<_> = by_id
        .keys()
        .copied()
        .filter(|id| id.starts_with("semantic.") || id.starts_with("validate."))
        .collect();
    const PROFILES: [&str; 2] = ["default", "strict"];
    for name in PROFILES {
        let profile = read_json(&format!("contracts/validation-profile.{name}.v0.6.4.json"))?;
        contracts.validate("validation", &profile)?;
        assert_eq!(profile["profile_id"], name);
        assert_eq!(
            profile["diagnostic_registry_version"],
            registry["registry_version"]
        );
        let rules = profile["rules"].as_array().unwrap();
        let ids = ids(rules);
        sorted_unique(&ids, name);
        assert_eq!(
            ids.into_iter().collect::<BTreeSet<_>>(),
            owned,
            "{name}: profile rule coverage"
        );
        let mut overrides = Vec::new();
        for row in rules {
            let id = row["id"].as_str().unwrap();
            let reference = by_id
                .get(id)
                .unwrap_or_else(|| panic!("{name}: unregistered rule {id}"));
            assert_eq!(
                reference["lifecycle"], "active",
                "{name}: inactive rule {id}"
            );
            if let Some(override_severity) = row.get("severity_override") {
                assert_ne!(
                    reference["default_severity"], "error",
                    "{name}: error override for {id}"
                );
                assert!(
                    severity(override_severity) < severity(&reference["default_severity"]),
                    "{name}: non-downgrading override for {id}"
                );
                overrides.push((id, override_severity.as_str().unwrap()));
            }
        }
        if name == "default" {
            assert_eq!(overrides, [("semantic.portable-target-reference", "info")]);
        } else {
            assert!(overrides.is_empty(), "strict profile contains overrides");
        }
    }
    Ok(
        json!({"ok": true, "gate": "validation-profile-contracts", "registry": registry["registry_version"],
        "profiles": PROFILES, "owned": owned.len()}),
    )
}
