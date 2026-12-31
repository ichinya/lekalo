use crate::{canonical, fixtures, read_unique_fixture, schema_names};
use lekalo_contract_gates::{repository, sha256, unique_json, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

const ROOT: &str = "tests/fixtures/nfr";
const GOLDEN: &str = "planner.report.json";

fn canonical_source(source: &str, document: &Value) -> bool {
    canonical(document) == source.strip_suffix('\n').unwrap_or(source)
}

fn parser_controls() -> Result<()> {
    for source in [
        r#"{"constraints":[],"constraints":[]}"#,
        r#"{"results":[{"constraintId":"a"}],"results":[]}"#,
        r#"{"openQuestions":[{"questionId":"a","questionId":"b"}]}"#,
    ] {
        let error = unique_json::parse(source).expect_err("duplicate key accepted");
        assert!(
            error.to_string().contains("duplicate object key"),
            "{error}"
        );
    }
    for source in [r#"{"z":1,"a":2}"#, r#"{"2":0,"10":0}"#] {
        assert!(
            !canonical_source(source, &unique_json::parse(source)?),
            "{source}"
        );
    }
    let source = r#"{"10":0,"2":0,"a":[{"a":2,"z":1}]}"#;
    assert!(canonical_source(source, &unique_json::parse(source)?));
    Ok(())
}

pub fn verify() -> Result<Value> {
    parser_controls()?;
    let schemas = schema_names(&[
        ("attachment", "nfr.schema.v0.4.0.json"),
        ("evidence", "nfr-evidence.schema.v0.4.0.json"),
        ("report", "nfr-report.schema.v0.4.0.json"),
    ])?;
    let attachment = read_unique_fixture(&format!("{ROOT}/planner/nfr.attachment.json"))?;
    schemas.validate("attachment", &attachment)?;
    let evidence = [
        "nfr-evidence.staging-eu.json",
        "nfr-evidence.staging-us.json",
    ];
    for name in evidence {
        let document = read_unique_fixture(&format!("{ROOT}/planner/{name}"))?;
        schemas.validate("evidence", &document)?;
    }

    let invalid = fixtures(&format!("{ROOT}/invalid"))?;
    for name in &invalid {
        let document = read_unique_fixture(&format!("{ROOT}/invalid/{name}"))?;
        let schema = if name.starts_with("e-") {
            "evidence"
        } else {
            "attachment"
        };
        schemas.rejects(schema, &document);
    }

    let semantic = fixtures(&format!("{ROOT}/diff"))?;
    for name in &semantic {
        let document = read_unique_fixture(&format!("{ROOT}/diff/{name}"))?;
        let evidence = [
            "unknown-constraint-evidence",
            "unit-mismatch-evidence",
            "duplicate-result",
        ];
        let schema = if evidence.iter().any(|prefix| name.starts_with(prefix)) {
            "evidence"
        } else {
            "attachment"
        };
        schemas.validate(schema, &document)?;
    }

    let golden = repository().join(ROOT).join("golden").join(GOLDEN);
    let source = fs::read_to_string(&golden)?;
    let report = unique_json::parse(&source)?;
    schemas.validate("report", &report)?;
    assert!(
        canonical_source(&source, &report),
        "noncanonical NFR report"
    );
    let digest = fs::read_to_string(golden.with_extension("json.sha256"))?;
    assert_eq!(digest.trim(), sha256(source), "NFR report digest");
    for field in ["modelVersion", "digest"] {
        assert_eq!(
            report["modelRef"][field], attachment["modelRef"][field],
            "report Model pin"
        );
    }
    assert_eq!(
        report["projectId"], attachment["projectId"],
        "report project pin"
    );
    let runtime: BTreeSet<_> = report["runtime"]["constraints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["constraintId"].as_str().unwrap())
        .collect();
    for row in report["aiBudget"]["constraints"].as_array().unwrap() {
        let id = row["constraintId"].as_str().unwrap();
        assert!(
            !runtime.contains(id),
            "constraint {id} appears in both dimensions"
        );
    }
    Ok(json!({
        "ok": true, "gate": "nfr", "attachment": "valid", "evidenceSets": evidence.len(),
        "invalidVectors": invalid.len(), "semanticVectors": semantic.len(), "golden": GOLDEN,
    }))
}
