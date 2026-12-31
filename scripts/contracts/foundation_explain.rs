use crate::explain_catalog::{check_drift_refusal, write_or_check, CATALOG};
use crate::schema_names_at;
use lekalo_contract_gates::{diagnostic_registry, sha256, Contracts, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[path = "explain_live.rs"]
mod live;

const SCHEMAS: &[(&str, &str)] = &[
    ("catalog", "explain-catalog.schema.v0.8.0.json"),
    ("result", "explain-result.schema.v0.8.0.json"),
    ("provider", "explain-provider-catalog.schema.v0.8.0.json"),
    ("diagnostic", "diagnostic.schema.v0.2.16.json"),
    ("registry", "diagnostic-registry.schema.v0.8.0.json"),
];

fn provider_catalog(schemas: &Contracts) -> Result<Value> {
    let catalog = json!({
        "schemaVersion":"lekalo/explain-provider-catalog/v0.8.0",
        "identity":"dev.lekalo.explain-provider-catalog@0.8.0",
        "entries":[
            {"namespace":"com.example.alpha:1.0.0","originalCode":"A009","explanationRef":"urn:alpha:explain:1.0.0:A009"},
            {"namespace":"com.example.beta:2.0.0","originalCode":"B009","explanationRef":"urn:beta:explain:2.0.0:B009"},
        ]
    });
    schemas.validate("provider", &catalog)?;
    for (field, value) in [
        ("explanationRef", Value::Null),
        ("namespace", json!("core")),
        ("originalCode", json!("unsafe\ncode")),
    ] {
        let mut invalid = catalog.clone();
        invalid["entries"][0][field] = value;
        schemas.rejects("provider", &invalid);
    }
    Ok(catalog)
}

fn versions(root: &Path) -> Result<()> {
    for family in ["explain-catalog", "explain-result"] {
        let file = format!("{family}.schema.v0.8.0.json");
        let schema = lekalo_contract_gates::read_json_at(root, &format!("contracts/{file}"))?;
        let version = format!("lekalo/{family}/v0.8.0");
        assert_eq!(schema["title"], version, "{family} title");
        assert_eq!(schema["$id"], format!("https://dev.lekalo/{file}"));
        assert_eq!(schema["properties"]["schemaVersion"]["const"], version);
        assert_eq!(
            schema["properties"]["identity"]["const"],
            format!("dev.lekalo.{family}@0.8.0")
        );
    }
    Ok(())
}

fn texts(entry: &Value, fields: &[&str]) {
    for field in fields {
        assert!(
            entry[field].as_str().is_some_and(|text| !text.is_empty()),
            "{}: missing {field}",
            entry["code"]
        );
    }
}

fn catalog_entries<'a>(catalog: &'a Value, registry: &Value) -> Result<BTreeSet<&'a str>> {
    let registry_rows = diagnostic_registry::entries(registry);
    let rules: BTreeMap<_, _> = registry_rows
        .iter()
        .map(|entry| (entry["code"].as_str().expect("registered code"), entry))
        .collect();
    let entries = catalog["entries"].as_array().expect("catalog entries");
    let by_code: BTreeMap<_, _> = entries
        .iter()
        .map(|entry| (entry["code"].as_str().expect("explanation code"), entry))
        .collect();
    assert_eq!(
        entries.len(),
        rules.len(),
        "one explanation per registry code"
    );
    assert_eq!(entries.len(), by_code.len(), "repeated explanation code");
    for (&code, entry) in &by_code {
        let rule = rules
            .get(code)
            .ok_or_else(|| format!("{code} is not registered"))?;
        assert_eq!(entry["ruleId"], rule["id"], "{code} rule");
        assert_eq!(entry["category"], rule["category"], "{code} category");
        let severity = &entry["severityProfile"];
        assert_eq!(
            severity["defaultSeverity"], rule["default_severity"],
            "{code} severity"
        );
        let expected = strings(&rule["allowed_statuses"]);
        assert_eq!(
            strings(&severity["allowedStatuses"]),
            expected,
            "{code} statuses"
        );
        assert_eq!(
            severity["blocking"],
            expected.contains(&"invalid"),
            "{code} blocking"
        );
        texts(entry, &["title", "checks", "rationale"]);
        for field in ["rootCauses", "fixOptions", "examples"] {
            assert!(!array(entry, field).is_empty(), "{code}: missing {field}");
        }
        for related in strings(&entry["relatedCodes"]) {
            assert!(
                by_code.contains_key(related),
                "{code}: unknown related code {related}"
            );
        }
        let docs = array(entry, "docsLinks");
        assert!(!docs.is_empty() && docs.iter().all(|link| link["version"] == "0.8.0"));
        for fix in array(entry, "fixOptions") {
            assert!(matches!(
                fix["class"].as_str(),
                Some("safe" | "unsafe" | "breaking" | "manual-only")
            ));
        }
        if !entry["executableRecipeId"].is_null() {
            assert_eq!(entry["executableRecipeId"], "core.canonical-format");
            assert!(
                code.starts_with("LEK-FORMAT-"),
                "{code}: recipe outside format family"
            );
        }
    }
    for (code, tokens) in [
        (
            "LEK-IR-006",
            &[
                "string", "number", "boolean", "date", "datetime", "uuid", "uri",
            ][..],
        ),
        (
            "LEK-TGT-011",
            &["/usr/bin/bwrap", "bubblewrap", "prlimit"][..],
        ),
    ] {
        let explanation = by_code.get(code).ok_or_else(|| format!("missing {code}"))?;
        let text = explanation.to_string();
        for token in tokens {
            assert!(text.contains(token), "{code} does not document {token}");
        }
    }
    Ok(by_code.into_keys().collect())
}

fn array<'a>(document: &'a Value, field: &str) -> &'a [Value] {
    document[field]
        .as_array()
        .unwrap_or_else(|| panic!("missing array {field}"))
}

fn strings(document: &Value) -> Vec<&str> {
    let mut strings: Vec<_> = document
        .as_array()
        .expect("array")
        .iter()
        .map(|value| value.as_str().expect("string"))
        .collect();
    strings.sort_unstable();
    strings
}

pub(super) fn verify(root: &Path, schema_only: bool) -> Result<Value> {
    let schemas = schema_names_at(root, SCHEMAS)?;
    versions(root)?;
    let provider = provider_catalog(&schemas)?;
    let registry = diagnostic_registry::Registry::load_at(root)?;
    schemas.validate("registry", &registry.successor)?;
    registry.assert_admitted_family("explain.", 3)?;
    registry.assert_family_codes(
        "explain.",
        &[
            ("explain.catalog-invalid", "LEK-EXPLAIN-002"),
            ("explain.code-unexplained", "LEK-EXPLAIN-001"),
            ("explain.report-invalid", "LEK-EXPLAIN-003"),
        ],
    );
    let path = root.join(CATALOG);
    let bytes = fs::read(&path)?;
    let modified = fs::metadata(&path)?.modified()?;
    let catalog: Value = serde_json::from_slice(&bytes)?;
    schemas.validate("catalog", &catalog)?;
    assert_eq!(catalog["closed"], true);
    assert_eq!(catalog["catalogVersion"], "1.3.6");
    assert_eq!(
        catalog["registryIdentity"],
        "dev.lekalo.diagnostic-registry@0.8.0"
    );
    assert_eq!(
        catalog["registryDigest"],
        sha256(fs::read(
            root.join("contracts/diagnostic-registry.v0.8.0.json")
        )?)
    );
    let codes = catalog_entries(&catalog, &registry.successor)?;
    let family = registry.family("explain.");
    for (rule, status) in [
        ("explain.catalog-invalid", "unavailable"),
        ("explain.code-unexplained", "unsupported"),
        ("explain.report-invalid", "invalid"),
    ] {
        let entry = family
            .iter()
            .find(|entry| entry["id"] == rule)
            .expect("explain rule");
        assert_eq!(entry["allowed_statuses"], json!([status]));
        assert!(codes.contains(entry["code"].as_str().expect("explain code")));
    }
    write_or_check(root, false)?;
    check_drift_refusal(root, &bytes, &catalog)?;
    assert_eq!(
        fs::read(&path)?,
        bytes,
        "catalog check modified checked-in bytes"
    );
    assert_eq!(
        fs::metadata(&path)?.modified()?,
        modified,
        "catalog check modified mtime"
    );

    let replay = if schema_only {
        None
    } else {
        let binary = live::binary()?;
        live::verify(root, &schemas, &provider, &binary)?;
        Some(binary)
    };
    live::goldens(root, replay.as_deref())?;
    Ok(json!({
        "ok":true, "gate":"test-explain-contracts",
        "registryEntries":diagnostic_registry::entries(&registry.successor).len(),
        "explainedCodes":codes.len(), "ownFamilyRules":3, "golden":4, "live":!schema_only
    }))
}
