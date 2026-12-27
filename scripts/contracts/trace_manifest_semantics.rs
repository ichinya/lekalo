use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const IDENTITIES: &[(&str, &str)] = &[
    ("requirement", "requirementId"),
    ("symbol", "semanticId"),
    ("artifact", "artifactId"),
    ("scenario", "scenarioId"),
    ("native_test", "testId"),
    ("gate", "gateId"),
    ("diagnostic", "diagnosticId"),
];
pub(super) const RELATIONS: &[&str] = &[
    "implements",
    "binds",
    "covers",
    "verifies",
    "evidences",
    "derived_from",
    "references",
    "supersedes",
];
const SYSTEMS: &[&str] = &["openspec", "hlv", "source-native", "aifhub", "lekalo"];
const ORIGINS: &[&str] = &["declared", "observed", "inferred", "imported"];
const CONFIDENCES: &[&str] = &["exact", "high", "medium", "low", "unknown"];
const STATUSES: &[&str] = &[
    "confirmed",
    "candidate",
    "stale",
    "conflicting",
    "invalid",
    "unsupported",
    "infrastructure",
];
const DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

pub(super) fn word(value: &Value) -> &str {
    value.as_str().expect("schema-validated trace string")
}

pub(super) fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(reason.to_owned().into());
    }
    Ok(())
}

fn logical_path(path: &str) -> bool {
    // The ASCII grammar also excludes percent escapes, alternate separators,
    // drive/scheme prefixes, short-name aliases and non-normalized spellings.
    path.split('/').all(|segment| {
        let mut bytes = segment.bytes();
        matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9' | b'_'))
            && segment.len() <= 64
            && !segment.ends_with('.')
            && bytes.all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
            && !DEVICE_NAMES.contains(&segment.split('.').next().unwrap_or_default())
    })
}

fn legal_endpoints(kind: &str, from: &str, to: &str) -> bool {
    match kind {
        "implements" => from == "symbol" && to == "requirement",
        "binds" => from == "symbol" && to == "artifact",
        "covers" => from == "scenario" && matches!(to, "symbol" | "requirement"),
        "verifies" => from == "native_test" && matches!(to, "scenario" | "symbol"),
        "evidences" => from == "gate" && matches!(to, "native_test" | "scenario" | "symbol"),
        "derived_from" | "supersedes" => from == to,
        "references" => {
            matches!((from, to), ("gate", "diagnostic") | ("diagnostic", "gate"))
                || (from == to
                    && matches!(from, "requirement" | "symbol" | "artifact" | "scenario"))
        }
        _ => false,
    }
}

fn check_nodes(nodes: &[Value]) -> Result<BTreeMap<&str, &str>> {
    let mut ids = BTreeMap::new();
    let mut identities = BTreeSet::new();
    for node in nodes {
        let kind = word(&node["nodeKind"]);
        let field = IDENTITIES
            .iter()
            .find(|(member, _)| *member == kind)
            .ok_or("node-kind")?
            .1;
        let identity = node
            .get(field)
            .and_then(Value::as_str)
            .ok_or("missing-identity")?;
        let foreign = IDENTITIES
            .iter()
            .any(|(member, field)| *member != kind && node.get(field).is_some());
        require(!foreign, "foreign-identity")?;
        require(
            ids.insert(word(&node["nodeId"]), kind).is_none(),
            "duplicate-node-id",
        )?;
        require(identities.insert((kind, identity)), "duplicate-identity")?;
        if kind == "artifact" {
            for key in ["ownership", "path", "contentDigest"] {
                require(node.get(key).is_some(), "artifact-custody")?;
            }
            require(logical_path(word(&node["path"])), "artifact-path")?;
        }
        for external in items(&node["externalRefs"]) {
            require(
                SYSTEMS.contains(&word(&external["system"])),
                "external-system",
            )?;
        }
    }
    Ok(ids)
}

fn check_relations<'a>(
    relations: &'a [Value],
    ids: &BTreeMap<&str, &str>,
    revision: &Value,
) -> Result<BTreeMap<&'a str, Vec<&'a str>>> {
    let mut tuples = BTreeSet::new();
    let mut outgoing = BTreeMap::<&str, Vec<&str>>::new();
    for relation in relations {
        let kind = word(&relation["relationKind"]);
        let from = word(&relation["fromNode"]);
        let to = word(&relation["toNode"]);
        let endpoints = ids.get(from).zip(ids.get(to)).ok_or("dangling-endpoint")?;
        require(RELATIONS.contains(&kind), "relation-kind")?;
        require(
            legal_endpoints(kind, endpoints.0, endpoints.1),
            "endpoints-illegal",
        )?;
        let occurrence = word(&relation["occurrence"]);
        let expected_id = sha256(serde_json::to_vec(&json!([
            "lekalo/trace-manifest/v0.2.16/relation",
            kind,
            from,
            to,
            occurrence,
        ]))?);
        require(relation["relationId"] == expected_id, "relation-id")?;
        require(
            tuples.insert((kind, from, to, occurrence)),
            "duplicate-relation",
        )?;
        let status = word(&relation["status"]);
        let confidence = word(&relation["confidence"]);
        let provenance = &relation["provenance"];
        let origin = word(&provenance["origin"]);
        require(STATUSES.contains(&status), "status")?;
        require(CONFIDENCES.contains(&confidence), "confidence")?;
        require(ORIGINS.contains(&origin), "origin")?;
        require(
            SYSTEMS.contains(&word(&provenance["sourceSystem"])),
            "source-system",
        )?;
        let evidence = items(&relation["evidenceRefs"]);
        if status == "confirmed" {
            require(
                &provenance["sourceRevision"] == revision,
                "confirmed-revision",
            )?;
            require(
                origin != "inferred"
                    && matches!(confidence, "exact" | "high")
                    && !evidence.is_empty(),
                "confirmed-policy",
            )?;
        }
        require(
            evidence.iter().all(|id| ids.contains_key(word(id))),
            "dangling-evidence",
        )?;
        outgoing.entry(from).or_default().push(to);
    }
    Ok(outgoing)
}

fn check_coverage(
    manifest: &Value,
    ids: &BTreeMap<&str, &str>,
    outgoing: &BTreeMap<&str, Vec<&str>>,
) -> Result<()> {
    let (source, sink) = match word(&manifest["exportProfile"]) {
        "requirement-to-gate" => ("gate", "requirement"),
        "requirement-to-test" => ("native_test", "requirement"),
        "requirement-to-scenario" => ("scenario", "requirement"),
        "artifact-to-gate" => ("gate", "artifact"),
        "artifact-to-test" => ("native_test", "artifact"),
        _ => return Err("profile".into()),
    };
    if manifest["completeness"] == "full" {
        let mut queue: Vec<_> = ids
            .iter()
            .filter_map(|(&id, &kind)| (kind == source).then_some(id))
            .collect();
        let mut reached = queue.iter().copied().collect::<BTreeSet<_>>();
        while let Some(current) = queue.pop() {
            for &next in outgoing.get(current).into_iter().flatten() {
                if reached.insert(next) {
                    queue.push(next);
                }
            }
        }
        require(
            ids.iter()
                .all(|(&id, &kind)| kind != sink || reached.contains(id)),
            "full-with-uncovered-sink",
        )?;
    }
    Ok(())
}

pub(super) fn verify(manifest: &Value) -> Result<()> {
    let ids = check_nodes(items(&manifest["nodes"]))?;
    for name in ["modelRef", "irRef", "graphRef"] {
        if let Some(reference) = manifest.get(name) {
            require(
                reference["schemaVersion"] == "0.2.16",
                &format!("{name}-version"),
            )?;
        }
    }
    let relations = items(&manifest["relations"]);
    let outgoing = check_relations(relations, &ids, &manifest["sourceRevision"])?;
    let gaps = items(&manifest["gaps"]);
    for gap in gaps {
        require(gap["status"] != "confirmed", "gap-confirmed")?;
        if let Some(anchor) = gap.get("anchorNode") {
            require(ids.contains_key(word(anchor)), "gap-anchor")?;
        }
        if let Some(path) = gap.get("sourcePath") {
            require(logical_path(word(path)), "gap-path")?;
        }
    }
    if manifest["completeness"] == "full" {
        require(gaps.is_empty(), "full-with-gaps")?;
        require(
            relations
                .iter()
                .all(|relation| relation["status"] == "confirmed"),
            "full-with-unconfirmed",
        )?;
    } else {
        require(!gaps.is_empty(), "partial-without-gap")?;
    }
    check_coverage(manifest, &ids, &outgoing)
}
