use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, sha256, Contracts, Result, SchemaResource};
use roxmltree::{Document, Node};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const ROOT: &str = "tests/fixtures/ci-report";

fn indexes(document: &Value) -> impl Iterator<Item = u64> + '_ {
    document["diagnosticIndexes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_u64().unwrap())
}

fn semantic_check(document: &Value, rules: &BTreeMap<&str, &Value>) -> Result<()> {
    let checks = document["checks"].as_array().unwrap();
    let suites = document["suites"].as_array().unwrap();
    for (name, rows) in [("checks", checks), ("suites", suites)] {
        if rows
            .windows(2)
            .any(|pair| pair[0]["id"].as_str() >= pair[1]["id"].as_str())
        {
            return Err(format!("{name} are out of order or repeat").into());
        }
    }

    for field in ["commandResult", "evaluation"] {
        let outcome = &document[field];
        let expected = match outcome["status"].as_str() {
            Some("valid") => 0,
            Some("invalid") => 1,
            Some("denied") => 3,
            Some("unsupported" | "unavailable") => 4,
            Some("unsupported-version") => 5,
            status => return Err(format!("unknown {field} status {status:?}").into()),
        };
        if outcome["exitCode"] != expected {
            return Err(format!("{field} status disagrees with exit code").into());
        }
    }
    let evidence = checks.iter().chain(
        suites
            .iter()
            .flat_map(|suite| suite["cases"].as_array().unwrap()),
    );
    let has_blocking = document["commandResult"]["exitCode"] != 0
        || evidence
            .clone()
            .any(|row| matches!(row["effectiveOutcome"].as_str(), Some("fail" | "error")));
    if (document["evaluation"]["verdict"] == "blocked") != has_blocking {
        return Err("verdict disagrees with blocking evidence".into());
    }
    let working_set = &document["provenance"]["git"]["workingSetDigest"];
    if working_set["state"] == "known" && working_set["value"] == sha256([]) {
        return Err("working set claims the digest of an empty inventory".into());
    }

    let declared: Vec<_> = indexes(document).collect();
    let referenced: Vec<_> = evidence
        .flat_map(indexes)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if declared != referenced {
        return Err("diagnostic indexes disagree with the sorted referenced set".into());
    }
    let diagnostics = document["diagnostics"].as_array().unwrap();
    if declared
        .iter()
        .any(|&index| index >= diagnostics.len() as u64)
    {
        return Err("dangling diagnostic index".into());
    }
    for diagnostic in diagnostics {
        let id = diagnostic["id"].as_str().unwrap();
        let code = rules
            .get(id)
            .ok_or_else(|| format!("unregistered diagnostic {id}"))?;
        if diagnostic["code"] != **code {
            return Err(format!("code drift for diagnostic {id}").into());
        }
    }
    let raw = serde_json::to_string(document)?;
    for marker in [r"C:\", r"\\ workstation", "file://", r"D:\"] {
        if raw.contains(marker) {
            return Err(format!("host path marker {marker:?} present").into());
        }
    }
    Ok(())
}

fn markdown() -> Result<()> {
    let summary = fs::read_to_string(repository().join(ROOT).join("valid.summary.golden.md"))?;
    assert!(
        summary.starts_with("## Lekalo "),
        "Markdown missing command heading"
    );
    assert!(
        summary.contains("| pin | value |"),
        "Markdown missing revisions table"
    );
    assert!(
        summary.ends_with('\n') && !summary.ends_with("\n\n"),
        "Markdown must end with one LF"
    );
    let lowercase = summary.to_ascii_lowercase();
    assert!(
        !lowercase.contains("<script") && !lowercase.contains("javascript:"),
        "unescaped Markdown projection"
    );
    Ok(())
}

fn sarif(reports: &BTreeMap<String, Value>) -> Result<()> {
    // The pinned OASIS schema declares Draft 4. The compiler selects that
    // dialect even though local Lekalo contracts default to Draft 2020-12.
    let schema = read_json("scripts/lib/sarif-schema-2.1.0.json")?;
    let uri = schema["id"].as_str().unwrap().to_owned();
    let contracts = Contracts::compile(vec![SchemaResource {
        name: "sarif",
        uri,
        fragment: "",
        document: schema,
    }])?;
    let sarif = read_json(&format!("{ROOT}/valid.sarif.golden.sarif"))?;
    contracts.validate("sarif", &sarif)?;
    assert_eq!(sarif["version"], "2.1.0");
    let run = &sarif["runs"][0];
    assert!(run.is_object(), "SARIF missing a run");
    let driver = &run["tool"]["driver"];
    assert_eq!(driver["name"], "Lekalo");
    assert_eq!(run["columnKind"], "unicodeCodePoints");
    let properties = &run["properties"];
    let digest = properties["lekaloReportDigest"]
        .as_str()
        .unwrap_or_default();
    let bound = reports
        .get(digest)
        .ok_or_else(|| format!("SARIF references unknown report digest {digest}"))?;
    for (sarif_field, json_field) in [
        ("lekaloStatus", "status"),
        ("lekaloExitCode", "exitCode"),
        ("lekaloVerdict", "verdict"),
    ] {
        assert_eq!(
            properties[sarif_field], bound["evaluation"][json_field],
            "SARIF report binding for {sarif_field}"
        );
    }
    let rules = driver["rules"]
        .as_array()
        .expect("SARIF missing derived rules");
    assert!(!rules.is_empty(), "SARIF missing derived rules");
    assert!(
        rules
            .iter()
            .map(|rule| rule["id"].as_str().unwrap())
            .is_sorted(),
        "SARIF rules out of order"
    );
    let results = run["results"].as_array().expect("SARIF missing results");
    assert!(
        results.iter().any(|result| {
            result["locations"][0]["physicalLocation"]["artifactLocation"]["uri"]
                .as_str()
                .is_some_and(|uri| !uri.is_empty())
        }),
        "SARIF missing a result location"
    );
    Ok(())
}

const COUNT_FIELDS: [&str; 4] = ["tests", "failures", "errors", "skipped"];
const COUNT_TAGS: [&str; 4] = ["testcase", "failure", "error", "skipped"];

fn junit_count(node: Node<'_, '_>, field: &str) -> Result<usize> {
    let count = node
        .attribute(field)
        .ok_or_else(|| format!("JUnit missing {field} count"))?;
    if count.is_empty() || !count.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("JUnit malformed {field} count {count:?}").into());
    }
    Ok(count.parse()?)
}

fn junit() -> Result<()> {
    let source = fs::read_to_string(repository().join(ROOT).join("valid.suite.golden.junit.xml"))?;
    assert!(
        source.starts_with(r#"<?xml version="1.0" encoding="UTF-8"?>"#),
        "JUnit missing XML declaration"
    );
    assert!(
        !source
            .chars()
            .any(|c| matches!(c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}')),
        "JUnit contains raw control characters"
    );
    let document = Document::parse(&source)?;
    let aggregate = document.root_element();
    assert!(
        aggregate.has_tag_name("testsuites"),
        "JUnit missing aggregate"
    );
    let mut totals = [0; COUNT_FIELDS.len()];
    for suite in aggregate
        .children()
        .filter(|node| node.has_tag_name("testsuite"))
    {
        for (index, (field, tag)) in COUNT_FIELDS.into_iter().zip(COUNT_TAGS).enumerate() {
            let count = junit_count(suite, field)?;
            let emitted = suite
                .descendants()
                .filter(|node| node.has_tag_name(tag))
                .count();
            assert_eq!(
                count,
                emitted,
                "JUnit suite {} count {field}",
                suite.attribute("name").unwrap_or("")
            );
            totals[index] += count;
        }
    }
    for (field, total) in COUNT_FIELDS.into_iter().zip(totals) {
        assert_eq!(
            junit_count(aggregate, field)?,
            total,
            "JUnit aggregate count {field}"
        );
    }
    Ok(())
}

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[("report", "ci-report.schema.v0.6.3.json")])?;
    let registry = read_json("contracts/diagnostic-registry.v0.6.4.json")?;
    let rules: BTreeMap<_, _> = registry["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["id"].as_str().unwrap(), &entry["code"]))
        .collect();
    let goldens = fixtures(ROOT)?
        .into_iter()
        .filter(|name| name.starts_with("valid.") && name.ends_with(".json"))
        .collect::<Vec<_>>();
    for required in [
        "valid.validate.golden.json",
        "valid.verify.golden.json",
        "valid.generate-check.golden.json",
        "valid.readiness.golden.json",
    ] {
        assert!(
            goldens.iter().any(|name| name == required),
            "missing {required}"
        );
    }
    let mut verdicts = BTreeSet::new();
    let mut reports = BTreeMap::new();
    for name in &goldens {
        let path = repository().join(ROOT).join(name);
        let source = fs::read_to_string(path)?;
        let document: Value = serde_json::from_str(&source)?;
        schemas.validate("report", &document)?;
        semantic_check(&document, &rules).map_err(|error| format!("{name}: {error}"))?;
        assert_eq!(
            source,
            format!("{}\n", canonical(&document)),
            "{name}: noncanonical bytes"
        );
        verdicts.insert(
            document["evaluation"]["verdict"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
        reports.insert(sha256(source), document);
    }
    assert!(
        verdicts.contains("ready") && verdicts.contains("blocked"),
        "missing ready or blocked report"
    );
    let invalid = fixtures(&format!("{ROOT}/invalid"))?;
    assert!(invalid.len() >= 3, "missing CI report refusal vectors");
    for name in &invalid {
        let document = read_json(&format!("{ROOT}/invalid/{name}"))?;
        let valid = schemas.validate("report", &document).is_ok()
            && semantic_check(&document, &rules).is_ok();
        assert!(!valid, "{name}: unexpectedly satisfies report contract");
    }
    markdown()?;
    sarif(&reports)?;
    junit()?;
    Ok(json!({
        "ok": true, "checked": "ci-report-contracts-v1", "validator": "boon",
        "goldens": goldens.len(), "invalid": invalid.len(), "verdicts": verdicts,
    }))
}
