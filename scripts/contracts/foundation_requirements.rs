use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{
    read_json, repository, sha256, unique_json, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;

const ROOT: &str = "tests/fixtures/requirements";
const INVALID: &str = "tests/fixtures/requirements/invalid";
const DIFF: &str = "tests/fixtures/requirements/diff";
const GOLDENS: [&str; 3] = [
    "planner.report.json",
    "planner.trace.json",
    "maximal.trace.json",
];

fn document(path: &str) -> Result<Value> {
    let source = fs::read_to_string(repository().join(path))?;
    unique_json::parse(&source).map_err(|error| format!("{path}: {error}").into())
}

fn golden(name: &str) -> Result<(String, Value)> {
    let path = repository().join(ROOT).join("golden").join(name);
    let source = fs::read_to_string(path)?;
    let payload = source.strip_suffix('\n').unwrap_or(&source);
    let sidecar = fs::read_to_string(
        repository()
            .join(ROOT)
            .join("golden")
            .join(format!("{name}.sha256")),
    )?;
    assert_eq!(sidecar.trim(), sha256(payload), "{name}: digest drift");
    Ok((payload.to_owned(), unique_json::parse(payload)?))
}

fn fields<'a>(row: &'a Value, keys: &'a [&str]) -> impl Iterator<Item = &'a str> {
    keys.iter().map(|key| row[key].as_str().unwrap_or_default())
}

fn sorted_rows(rows: &[Value], keys: &[&str]) -> bool {
    rows.windows(2)
        .all(|pair| fields(&pair[0], keys).le(fields(&pair[1], keys)))
}

fn ordered_values(values: &Value) -> bool {
    values
        .as_array()
        .is_none_or(|array| array.iter().map(|item| item.as_str().unwrap()).is_sorted())
}

fn report_is_canonical(report: &Value, bytes: &str) -> bool {
    if report["schemaVersion"] == "lekalo/requirements-report/v0.2.16" {
        for (field, keys) in [
            ("providers", &["source"][..]),
            ("requirements", &["source", "id"][..]),
            (
                "references",
                &["symbol", "relation", "source", "requirement", "revision"][..],
            ),
            ("coverageGaps", &["source", "id"][..]),
            (
                "conflicts",
                &["source", "capability", "subjectId", "detail"][..],
            ),
            ("impact", &["source", "requirement", "change"][..]),
        ] {
            let rows = report[field].as_array().unwrap();
            if !sorted_rows(rows, keys)
                || !rows.iter().all(|row| {
                    ordered_values(&row["symbols"]) && ordered_values(&row["renameCandidates"])
                })
            {
                return false;
            }
        }
    }
    canonical(report) == bytes
}

const NODE_KINDS: &[&str] = &[
    "requirement",
    "symbol",
    "artifact",
    "scenario",
    "native_test",
    "gate",
    "diagnostic",
];
const RELATION_KINDS: &[&str] = &[
    "implements",
    "binds",
    "covers",
    "verifies",
    "evidences",
    "derived_from",
    "references",
    "supersedes",
];
const GAP_KINDS: &[&str] = &[
    "missing-requirement",
    "missing-symbol",
    "missing-binding",
    "missing-artifact",
    "missing-scenario",
    "missing-native-test",
    "missing-gate",
    "stale-revision",
    "digest-mismatch",
    "conflict",
    "unsupported-provider",
    "privacy-redacted",
];

fn ranked_rows(rows: &[Value], kind: &str, ranks: &[&str], keys: &[&str]) -> bool {
    let rank = |row: &Value| ranks.iter().position(|name| row[kind] == *name);
    rows.iter().all(|row| rank(row).is_some())
        && rows.windows(2).all(|pair| {
            rank(&pair[0])
                .cmp(&rank(&pair[1]))
                .then_with(|| fields(&pair[0], keys).cmp(fields(&pair[1], keys)))
                .is_le()
        })
}

fn trace_fields_in_order(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return value
            .as_array()
            .is_none_or(|items| items.iter().all(trace_fields_in_order));
    };
    let order: &[&str] = if object.contains_key("nodes") {
        &[
            "schemaVersion",
            "identity",
            "manifestId",
            "projectRef",
            "completeness",
            "sourceRevision",
            "modelRef",
            "irRef",
            "graphRef",
            "artifactManifestRef",
            "exportProfile",
            "nodes",
            "relations",
            "gaps",
        ]
    } else if object.contains_key("nodeKind") {
        &[
            "nodeId",
            "nodeKind",
            "requirementId",
            "semanticId",
            "artifactId",
            "ownership",
            "path",
            "contentDigest",
            "revision",
            "generatorRef",
            "manifestDigest",
            "scenarioId",
            "testId",
            "gateId",
            "diagnosticId",
            "contractVersion",
            "evidenceDigest",
            "externalRefs",
        ]
    } else if object.contains_key("relationKind") {
        &[
            "relationId",
            "relationKind",
            "fromNode",
            "toNode",
            "occurrence",
            "provenance",
            "confidence",
            "status",
            "evidenceRefs",
        ]
    } else if object.contains_key("origin") {
        &[
            "origin",
            "sourceSystem",
            "sourceRevision",
            "sourceDigest",
            "recordedBy",
            "sourcePath",
        ]
    } else if object.contains_key("originalId") {
        &[
            "system",
            "originalId",
            "contractVersion",
            "revision",
            "digest",
        ]
    } else if object.contains_key("gapKind") {
        &["gapKind", "status", "anchorNode", "expected", "sourcePath"]
    } else {
        &["schemaVersion", "digest"]
    };
    object.keys().map(String::as_str).eq(order
        .iter()
        .copied()
        .filter(|key| object.contains_key(*key)))
        && object.values().all(trace_fields_in_order)
}

fn trace_is_canonical(trace: &Value, bytes: &str) -> Result<bool> {
    if !trace_fields_in_order(trace) || serde_json::to_string(trace)? != bytes {
        return Ok(false);
    }
    let nodes = trace["nodes"].as_array().unwrap();
    let relations = trace["relations"].as_array().unwrap();
    let gaps = trace["gaps"].as_array().map_or(&[][..], Vec::as_slice);
    Ok(ranked_rows(nodes, "nodeKind", NODE_KINDS, &["nodeId"])
        && ranked_rows(
            relations,
            "relationKind",
            RELATION_KINDS,
            &["fromNode", "toNode", "occurrence"],
        )
        && ranked_rows(gaps, "gapKind", GAP_KINDS, &["anchorNode", "expected"])
        && nodes.iter().all(|node| {
            node["externalRefs"]
                .as_array()
                .is_none_or(|rows| sorted_rows(rows, &["system", "originalId"]))
        })
        && relations
            .iter()
            .all(|relation| ordered_values(&relation["evidenceRefs"])))
}

fn parser_controls() -> Result<()> {
    for source in [
        r#"{"references":[],"references":[]}"#,
        r#"{"providers":[{"root":"a","root":"b"}]}"#,
        r#"{"modelRef":{"digest":"a","\u0064igest":"b"}}"#,
        r#"{"references":[],"\u0072eferences":[]}"#,
    ] {
        let error = unique_json::parse(source).expect_err("duplicate key accepted");
        assert!(
            error.to_string().contains("duplicate object key"),
            "{error}"
        );
    }
    for source in [
        r#"{"a":{"x":1},"b":{"x":2}}"#,
        r#"{"a":"braces { and key \"x\":","b":2}"#,
    ] {
        unique_json::parse(source)?;
    }
    for source in [
        r#"{"z":1,"a":2}"#,
        r#"{"a":[{"z":1,"a":2}]}"#,
        r#"{"2":0,"10":0}"#,
    ] {
        assert!(
            !report_is_canonical(&unique_json::parse(source)?, source),
            "{source}"
        );
    }
    let canonical = r#"{"10":0,"2":0,"a":[{"a":2,"z":1}]}"#;
    assert!(report_is_canonical(
        &unique_json::parse(canonical)?,
        canonical
    ));
    Ok(())
}

pub fn verify() -> Result<Value> {
    parser_controls()?;
    let schemas = schema_names(&[
        ("attachment", "requirements.schema.v0.2.16.json"),
        ("report", "requirements-report.schema.v0.2.16.json"),
        ("trace", "trace-manifest.schema.v0.2.16.json"),
    ])?;
    let attachment = document(&format!("{ROOT}/planner/requirements.attachment.json"))?;
    schemas.validate("attachment", &attachment)?;
    let mut model = SchemaResource::read(
        repository(),
        "project-id",
        "model.schema.v0.2.16.json",
        None,
    )?;
    model.fragment = "#/$defs/projectId";
    let project_ids = Contracts::compile(vec![model])?;
    let vectors = read_json(&format!("{ROOT}/project-id-vectors.json"))?;
    let vectors = vectors.as_array().unwrap();
    for vector in vectors {
        let expected = vector["valid"].as_bool().unwrap();
        let id = &vector["id"];
        let mut candidate = attachment.clone();
        candidate["projectId"] = id.clone();
        assert_eq!(
            schemas.validate("attachment", &candidate).is_ok(),
            expected,
            "attachment project ID {id}"
        );
        assert_eq!(
            project_ids.validate("project-id", id).is_ok(),
            expected,
            "Model project ID {id}"
        );
    }
    let invalid = fixtures(INVALID)?;
    for name in &invalid {
        let vector = document(&format!("{INVALID}/{name}"))?;
        let typed_refusal = matches!(
            name.as_str(),
            "bad-symbol.json" | "provider-root-traversal.json"
        );
        assert_eq!(
            schemas.validate("attachment", &vector).is_ok(),
            typed_refusal,
            "{name}"
        );
    }
    let semantic = fixtures(DIFF)?;
    for name in &semantic {
        let vector = document(&format!("{DIFF}/{name}"))?;
        schemas.validate("attachment", &vector)?;
    }

    let (report_bytes, report) = golden(GOLDENS[0])?;
    schemas.validate("report", &report)?;
    assert!(
        report_is_canonical(&report, &report_bytes),
        "noncanonical requirements report"
    );
    let (trace_bytes, trace) = golden(GOLDENS[1])?;
    let (maximal_bytes, maximal) = golden(GOLDENS[2])?;
    for (bytes, document) in [(&trace_bytes, &trace), (&maximal_bytes, &maximal)] {
        schemas.validate("trace", document)?;
        assert!(
            trace_is_canonical(document, bytes)?,
            "noncanonical requirements trace"
        );
    }

    let reversed = Value::Object(
        trace
            .as_object()
            .unwrap()
            .iter()
            .rev()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    );
    assert!(!trace_is_canonical(
        &reversed,
        &serde_json::to_string(&reversed)?
    )?);
    let mut reversed_nodes = trace.clone();
    reversed_nodes["nodes"].as_array_mut().unwrap().reverse();
    assert!(!trace_is_canonical(
        &reversed_nodes,
        &serde_json::to_string(&reversed_nodes)?
    )?);
    let maximal_symbols: Vec<_> = maximal["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| {
            node["semanticId"]
                .as_str()
                .is_some_and(|id| id.len() == 191)
        })
        .collect();
    assert_eq!(maximal_symbols.len(), 2);
    assert_eq!(
        maximal_symbols
            .iter()
            .map(|node| node["nodeId"].as_str().unwrap())
            .collect::<BTreeSet<_>>()
            .len(),
        2
    );
    for field in ["modelVersion", "digest"] {
        assert_eq!(
            report["modelRef"][field], attachment["modelRef"][field],
            "report Model pin"
        );
    }
    assert_eq!(
        report["sourceRevision"], trace["sourceRevision"],
        "trace revision"
    );

    let mut oversized = report.clone();
    oversized["providers"][0]["root"] = json!("a".repeat(513));
    schemas.rejects("report", &oversized);
    oversized = report.clone();
    oversized["requirements"][0]["id"] =
        json!(format!("{}.REQ-{}", "a".repeat(63), "b".repeat(64)));
    schemas.rejects("report", &oversized);
    oversized = report.clone();
    oversized["providers"][0]["capabilityCount"] = json!(257);
    schemas.rejects("report", &oversized);
    oversized = report.clone();
    oversized["requirements"] = Value::Array(vec![report["requirements"][0].clone(); 10001]);
    schemas.rejects("report", &oversized);
    let mut private = report;
    private["conflicts"] = json!([{"source":"openspec","capability":"planner","title":"raw text","detail":"duplicate-title"}]);
    schemas.rejects("report", &private);

    Ok(json!({
        "ok": true, "gate": "requirements", "attachment": "valid",
        "invalidVectors": invalid.len(), "semanticVectors": semantic.len(),
        "projectIdVectors": vectors.len(), "goldens": GOLDENS,
    }))
}
