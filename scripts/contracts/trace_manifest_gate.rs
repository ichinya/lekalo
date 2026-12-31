use crate::trace_manifest_semantics::{self as semantics, items, word, IDENTITIES, RELATIONS};
use lekalo_contract_gates::{sha256, unique_json, Contracts, Result, SchemaResource};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

const GOLDEN: &str = "tests/fixtures/trace/golden/planner.trace.json";
const SIDECAR: &str = "tests/fixtures/trace/golden/planner.trace.sha256";
const INVALID: &str = "tests/fixtures/trace/invalid";
const CONTRACT: &str = "trace-manifest";

const MANIFEST_KEYS: &[&str] = &[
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
];
const NODE_KEYS: &[&str] = &[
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
];
const RELATION_KEYS: &[&str] = &[
    "relationId",
    "relationKind",
    "fromNode",
    "toNode",
    "occurrence",
    "provenance",
    "confidence",
    "status",
    "evidenceRefs",
];
const PROVENANCE_KEYS: &[&str] = &[
    "origin",
    "sourceSystem",
    "sourceRevision",
    "sourceDigest",
    "recordedBy",
    "sourcePath",
];
const EXTERNAL_KEYS: &[&str] = &[
    "system",
    "originalId",
    "contractVersion",
    "revision",
    "digest",
];
const REFERENCE_KEYS: &[&str] = &["schemaVersion", "digest"];
const GAP_KEYS: &[&str] = &["gapKind", "status", "anchorNode", "expected", "sourcePath"];

fn field_order(object: &Map<String, Value>) -> Option<&'static [&'static str]> {
    if object.contains_key("relations") && object.contains_key("nodes") {
        return Some(MANIFEST_KEYS);
    }
    for (discriminator, order) in [
        ("nodeKind", NODE_KEYS),
        ("relationKind", RELATION_KEYS),
        ("origin", PROVENANCE_KEYS),
        ("originalId", EXTERNAL_KEYS),
        ("gapKind", GAP_KEYS),
        ("schemaVersion", REFERENCE_KEYS),
    ] {
        if object.contains_key(discriminator) {
            return Some(order);
        }
    }
    None
}

fn ordered_keys(value: &Value) -> Value {
    match value {
        Value::Array(values) => Value::Array(values.iter().map(ordered_keys).collect()),
        Value::Object(object) => {
            let keys = match field_order(object) {
                Some(order) => order.to_vec(),
                None => {
                    let mut keys: Vec<_> = object.keys().map(String::as_str).collect();
                    keys.sort_unstable();
                    keys
                }
            };
            Value::Object(
                keys.into_iter()
                    .filter_map(|key| {
                        object
                            .get(key)
                            .map(|child| (key.to_owned(), ordered_keys(child)))
                    })
                    .collect(),
            )
        }
        _ => value.clone(),
    }
}

fn sort_manifest(document: &mut Value) {
    let node_key = |node: &Value| {
        IDENTITIES
            .iter()
            .position(|(kind, _)| node["nodeKind"] == *kind)
    };
    let nodes = document["nodes"]
        .as_array_mut()
        .expect("validated trace nodes");
    nodes.sort_by(|left, right| {
        node_key(left)
            .cmp(&node_key(right))
            .then_with(|| word(&left["nodeId"]).cmp(word(&right["nodeId"])))
    });
    for node in nodes {
        if let Some(refs) = node.get_mut("externalRefs").and_then(Value::as_array_mut) {
            refs.sort_by(|left, right| compare(left, right, &["system", "originalId"]));
        }
    }
    let relation_key = |relation: &Value| {
        RELATIONS
            .iter()
            .position(|kind| relation["relationKind"] == *kind)
    };
    let relations = document["relations"]
        .as_array_mut()
        .expect("validated trace relations");
    relations.sort_by(|left, right| {
        relation_key(left)
            .cmp(&relation_key(right))
            .then_with(|| compare(left, right, &["fromNode", "toNode", "occurrence"]))
    });
    if let Some(gaps) = document.get_mut("gaps").and_then(Value::as_array_mut) {
        gaps.sort_by(|left, right| compare(left, right, &["gapKind", "anchorNode", "expected"]));
    }
}

fn compare(left: &Value, right: &Value, fields: &[&str]) -> std::cmp::Ordering {
    let left = fields
        .iter()
        .map(|&field| left[field].as_str().unwrap_or_default());
    let right = fields
        .iter()
        .map(|&field| right[field].as_str().unwrap_or_default());
    left.cmp(right)
}

fn reverse_members(document: &mut Value, fields: &[&str]) {
    for field in fields {
        if let Some(rows) = document.get_mut(*field).and_then(Value::as_array_mut) {
            rows.reverse();
        }
    }
}

fn permute(document: &mut Value) {
    reverse_members(document, &["nodes", "relations", "gaps"]);
    for node in document["nodes"]
        .as_array_mut()
        .expect("validated trace nodes")
    {
        reverse_members(node, &["externalRefs"]);
    }
    for relation in document["relations"]
        .as_array_mut()
        .expect("validated trace relations")
    {
        reverse_members(relation, &["evidenceRefs"]);
    }
}

fn failure(reason: &str, detail: Value) -> Box<dyn std::error::Error> {
    json!({"ok": false, "reason": reason, "detail": detail})
        .to_string()
        .into()
}

fn read_valid(contracts: &Contracts, text: &str) -> Result<Value> {
    let document = unique_json::parse(text)?;
    contracts.validate(CONTRACT, &document)?;
    semantics::verify(&document)?;
    Ok(document)
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let contracts = Contracts::compile(vec![SchemaResource::read(
        root,
        CONTRACT,
        "trace-manifest.schema.v0.2.16.json",
        None,
    )?])?;
    let raw = fs::read_to_string(root.join(GOLDEN))?.replace("\r\n", "\n");
    let golden_text = raw.strip_suffix('\n').unwrap_or(&raw);
    let mut golden = read_valid(&contracts, golden_text)
        .map_err(|error| failure("golden-invalid", json!(error.to_string())))?;
    sort_manifest(&mut golden);
    let canonical = serde_json::to_string(&ordered_keys(&golden))?;
    if golden_text != canonical {
        return Err(failure(
            "golden-not-canonical",
            json!({"expectedLength": canonical.len(), "goldenLength": golden_text.len()}),
        ));
    }
    let digest = sha256(golden_text);
    let pinned = fs::read_to_string(root.join(SIDECAR))?;
    if digest != pinned.trim() {
        return Err(failure(
            "golden-digest",
            json!({"digest":digest, "pinnedDigest":pinned.trim()}),
        ));
    }

    let mut permuted = golden.clone();
    permute(&mut permuted);
    sort_manifest(&mut permuted);
    let permuted_bytes = serde_json::to_string(&ordered_keys(&permuted))?;
    if permuted_bytes != canonical {
        return Err(failure("permutation-not-stable", Value::Null));
    }
    if sha256(permuted_bytes) != digest {
        return Err(failure("permutation-digest", Value::Null));
    }

    let mut files = fs::read_dir(root.join(INVALID))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|file| {
        file.extension()
            .is_some_and(|extension| extension == "json")
    });
    files.sort_unstable();
    for file in &files {
        let bytes = fs::read(file)?;
        if std::str::from_utf8(&bytes).is_ok_and(|text| read_valid(&contracts, text).is_ok()) {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            return Err(failure(&format!("{name}-accepted"), json!(name)));
        }
    }
    Ok(json!({
        "ok": true, "validator": "boon", "golden": GOLDEN, "digest": digest,
        "nodes": items(&golden["nodes"]).len(), "relations": items(&golden["relations"]).len(),
        "gaps": items(&golden["gaps"]).len(), "invalidFixtures": files.len(),
    }))
}
