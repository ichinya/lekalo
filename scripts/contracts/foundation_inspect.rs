use crate::{fixtures_at, foundation_format::copy_fixture, schema_names_at};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, read_json_at, Contracts, Result,
};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const GOLDENS: &str = "tests/fixtures/inspect/golden";
const TASK_LINKS: &str = "tests/fixtures/task-external-links/project";
const LEGACY: (&str, &str) = ("0.2.16", "inspect.schema.v0.2.16.json");
const SUCCESSOR: (&str, &str) = ("0.8.0", "inspect.schema.v0.8.0.json");
const SECTIONS: &[&str] = &[
    "contract",
    "invariants",
    "policies",
    "effects",
    "dependencies",
    "dependents",
    "scenarios",
    "bindings",
    "ownership",
    "portability",
    "trace",
];
const SECTION_ORDER: &[&str] = &[
    "schemaVersion",
    "identity",
    "modelVersion",
    "project",
    "selector",
    "symbol",
    "contract",
    "invariants",
    "policies",
    "effects",
    "dependencies",
    "dependents",
    "scenarios",
    "bindings",
    "ownership",
    "portability",
    "trace",
    "completeness",
    "diagnostics",
];
const DEFINITION_KINDS: &[&str] = &[
    "scalar",
    "enum",
    "value-object",
    "entity",
    "command",
    "query",
    "policy",
    "event",
    "effect",
    "endpoint",
    "scenario",
    "target-binding",
];
const SECTION_STATES: &[&str] = &[
    "available",
    "empty",
    "unknown",
    "unsupported",
    "truncated",
    "error",
];
const RELATIONS: &[&str] = &[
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
const EFFECT_KINDS: &[&str] = &[
    "read",
    "create",
    "update",
    "delete",
    "write-field",
    "emit-event",
    "enqueue-job",
    "external-call",
    "cache-read",
    "cache-write",
    "cache-invalidate",
    "publish-output",
    "audit-log",
    "transaction-boundary",
];
const CONFIDENCES: &[&str] = &["canonical", "verified", "extracted", "inferred", "unknown"];

fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(format!("inspect-contract {reason}").into());
    }
    Ok(())
}

fn includes(allowed: &[&str], value: &Value) -> bool {
    value.as_str().is_some_and(|word| allowed.contains(&word))
}

fn items(section: &Value) -> &[Value] {
    section["items"].as_array().map_or(&[], Vec::as_slice)
}

fn check_bounds(inspect: &Value) -> Result<()> {
    let completeness = &inspect["completeness"];
    require(completeness["state"] == "partial", "completeness state")?;
    let reasons = completeness["reasons"]
        .as_array()
        .ok_or("missing completeness reasons")?;
    let distinct = reasons
        .iter()
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>();
    for reason in [
        "ownership-unavailable",
        "trace-unavailable",
        "scenario-details-unavailable",
    ] {
        require(distinct.contains(reason), reason)?;
    }
    require(
        distinct.len() == reasons.len(),
        "duplicate completeness reasons",
    )?;
    let mut total = 0;
    for name in &SECTIONS[..8] {
        let section = &inspect[*name];
        if let Some(bounds) = section.get("bounds") {
            let omitted = bounds["omitted"].as_u64().ok_or("invalid omitted count")?;
            let returned = bounds["returned"]
                .as_u64()
                .ok_or("invalid returned count")?;
            let limit = bounds["limit"].as_u64().ok_or("invalid bound limit")?;
            if omitted > 0 {
                require(section["state"] == "truncated", "bounds without truncation")?;
                require(
                    returned.saturating_add(omitted) >= limit,
                    "bound arithmetic",
                )?;
            }
            total += omitted;
        }
    }
    require(completeness["omittedItems"] == total, "omitted total")
}

fn check_items(inspect: &Value) -> Result<usize> {
    for (name, key) in [
        ("policies", "id"),
        ("scenarios", "id"),
        ("bindings", "bindingId"),
    ] {
        let ids = items(&inspect[name])
            .iter()
            .map(|item| item[key].as_str().ok_or("missing item id"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        require(
            ids.windows(2).all(|pair| pair[0] <= pair[1]),
            &format!("{name} order"),
        )?;
    }
    let mut checked = 0;
    for item in items(&inspect["bindings"]) {
        require(item["status"] == "declared", "binding status")?;
        require(item["confidence"] == "canonical", "binding confidence")?;
        checked += 1;
    }
    for item in items(&inspect["dependencies"])
        .iter()
        .chain(items(&inspect["dependents"]))
    {
        require(includes(RELATIONS, &item["relation"]), "relation kind")?;
        require(
            includes(CONFIDENCES, &item["confidence"]),
            "relation confidence",
        )?;
        let provenance = &item["provenance"];
        require(
            provenance.get("referenceRole").is_none() || provenance.get("type").is_none(),
            "relation provenance shape",
        )?;
        checked += 1;
    }
    for item in items(&inspect["effects"]) {
        require(includes(EFFECT_KINDS, &item["kind"]), "effect kind")?;
        let confidence = &item["confidence"];
        let origin = &item["provenance"]["type"];
        require(includes(CONFIDENCES, confidence), "effect confidence")?;
        require(
            origin != "canonical-ir" || confidence == "canonical",
            "declared effect confidence",
        )?;
        require(
            origin != "evidence" || confidence != "canonical",
            "detected effect confidence",
        )?;
        require(
            !includes(&["create", "delete"], &item["kind"])
                || item.get("field") == Some(&Value::Null),
            "entity-wide effect scope",
        )?;
        checked += 1;
    }
    Ok(checked)
}

fn check_golden(envelope: &Value, schemas: &Contracts) -> Result<usize> {
    require(envelope["status"] == "valid", "envelope status")?;
    let inspect = &envelope["inspect"];
    let (version, _) = if inspect["schemaVersion"] == "lekalo/inspect/v0.8.0" {
        SUCCESSOR
    } else {
        LEGACY
    };
    schemas.validate(version, inspect)?;
    let fields = inspect.as_object().ok_or("missing inspect fields")?;
    require(
        fields
            .keys()
            .map(String::as_str)
            .eq(SECTION_ORDER.iter().copied()),
        "section order",
    )?;
    require(
        inspect["schemaVersion"] == format!("lekalo/inspect/v{version}"),
        "discriminator",
    )?;
    require(
        inspect["identity"] == format!("dev.lekalo.inspect@{version}"),
        "identity",
    )?;
    let selector = &inspect["selector"];
    let selected_id = if selector["mode"] == "short-name" {
        "resolvedId"
    } else {
        "input"
    };
    require(
        selector[selected_id] == inspect["symbol"]["id"],
        "selector identity",
    )?;
    require(
        includes(DEFINITION_KINDS, &inspect["symbol"]["kind"]),
        "definition kind",
    )?;
    for name in SECTIONS {
        require(
            includes(SECTION_STATES, &inspect[*name]["state"]),
            &format!("{name} state"),
        )?;
    }
    for name in ["ownership", "trace"] {
        let optional = &inspect[name];
        require(
            optional["state"] == "unsupported" && optional["complete"] == false,
            "optional ownership or trace completeness",
        )?;
    }
    check_bounds(inspect)?;
    check_items(inspect)
}

fn live(root: &Path, binary: &Path, symbol: &str, project: &str) -> Result<Value> {
    let args = [
        "--no-cache",
        "--json",
        "inspect",
        symbol,
        "--project",
        project,
    ];
    let output = capture_for(
        Command::new(binary).current_dir(root).args(args),
        1024 * 1024,
        Duration::from_secs(120),
    )?;
    check_status(&output, &args, 0)?;
    let envelope: Value = serde_json::from_slice(&output.stdout)?;
    Ok(envelope["inspect"].clone())
}

fn live_model_invariants(schemas: &Contracts, report: &Value) -> Result<()> {
    schemas.validate(SUCCESSOR.0, report)?;
    require(
        report["schemaVersion"] == "lekalo/inspect/v0.8.0",
        "live discriminator",
    )?;
    require(report["modelVersion"] == "0.8.0", "live model version")?;
    require(
        report["project"]["irRef"]["identity"] == "dev.lekalo.ir@0.8.0",
        "live IR identity",
    )?;
    let invariants = &report["invariants"];
    let facts = items(invariants);
    let relation = facts
        .iter()
        .find(|item| item["type"] == "relation")
        .ok_or("missing relation invariant")?;
    require(
        relation["relation"] == "tasklinks.rel.task_links"
            && relation["target"] == "planner.task"
            && relation["min"] == 1
            && relation["max"] == 1
            && relation["onDetach"] == "retain-history"
            && relation["onDelete"] == "restrict",
        "live relation invariant",
    )?;
    let index = facts
        .iter()
        .position(|item| item["type"] == "unique-constraint")
        .ok_or("missing unique invariant")?;
    let unique = &facts[index];
    require(
        unique["constraint"] == "tasklinks.uq_external_identity"
            && unique["fields"]
                .as_array()
                .is_some_and(|fields| fields.len() == 5)
            && unique["comparison"] == "exact-text"
            && unique.get("normalizationRef") == Some(&Value::Null),
        "live unique invariant",
    )?;
    require(
        invariants["state"] == "available" && invariants["complete"] == true,
        "live invariant completeness",
    )?;
    let mut contradictory = report.clone();
    contradictory["invariants"]["items"][index]["normalizationRef"] = json!("planner.task");
    require(
        schemas.validate(SUCCESSOR.0, &contradictory).is_err(),
        "successor exact-text normalization accepted",
    )?;
    let changed = &mut contradictory["invariants"]["items"][index];
    changed["comparison"] = json!("declared-normalization");
    changed["normalizationRef"] = Value::Null;
    require(
        schemas.validate(SUCCESSOR.0, &contradictory).is_err(),
        "successor unpinned normalization accepted",
    )
}

fn live_invariant_bound(root: &Path, binary: &Path, schemas: &Contracts) -> Result<()> {
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("inspect-contract-")
        .tempdir_in(target)?;
    let project = scratch.path().join("many-invariants");
    copy_fixture(&root.join(TASK_LINKS), &project)?;
    let source = project.join("lekalo/modules/tasklinks/entities.yaml");
    let before = fs::read_to_string(&source)?;
    let start = before
        .find("      - id: \"tasklinks.rel.task_links\"")
        .ok_or("missing relation source")?;
    let end = start
        + before[start..]
            .find("    uniqueConstraints:")
            .ok_or("missing constraints source")?;
    let template = &before[start..end];
    let additions: String = (0..62)
        .map(|index| {
            template.replacen(
                "tasklinks.rel.task_links",
                &format!("tasklinks.rel.extra_{index:03}"),
                1,
            )
        })
        .collect();
    let after = [&before[..end], &additions, &before[end..]].concat();
    fs::write(source, after)?;
    let project = project
        .strip_prefix(root)?
        .to_str()
        .ok_or("project path is not UTF-8")?
        .replace('\\', "/");
    let report = live(root, binary, "tasklinks.task_external_link", &project)?;
    schemas.validate(SUCCESSOR.0, &report)?;
    let invariants = &report["invariants"];
    require(
        invariants["state"] == "available"
            && invariants["complete"] == true
            && items(invariants).len() == 65
            && invariants.get("bounds").is_none(),
        "invariant facts missing",
    )
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    for (version, schema) in [LEGACY, SUCCESSOR] {
        let document = read_json_at(root, &format!("contracts/{schema}"))?;
        require(
            document["properties"]["schemaVersion"]["const"]
                == format!("lekalo/inspect/v{version}"),
            "schema discriminator",
        )?;
    }
    let schemas = schema_names_at(root, &[LEGACY, SUCCESSOR])?;
    let mut goldens = 0;
    let mut checked_items = 0;
    for name in fixtures_at(root, GOLDENS)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
    {
        let envelope = read_json_at(root, &format!("{GOLDENS}/{name}"))?;
        checked_items +=
            check_golden(&envelope, &schemas).map_err(|error| format!("{name}: {error}"))?;
        goldens += 1;
    }
    require(goldens > 0, "no goldens")?;

    let binary = checkout_binary()?;
    let tasklinks = live(root, &binary, "tasklinks.task_external_link", TASK_LINKS)?;
    live_model_invariants(&schemas, &tasklinks)?;
    live_invariant_bound(root, &binary, &schemas)?;
    let legacy = live(
        root,
        &binary,
        "planner.task",
        "tests/fixtures/inspect/planner",
    )?;
    schemas.validate(SUCCESSOR.0, &legacy)?;
    require(legacy["modelVersion"] == "0.2.16", "legacy model version")?;
    if let Some(identity) = legacy["project"]["irRef"]["identity"]
        .as_str()
        .filter(|s| !s.is_empty())
    {
        require(identity == "dev.lekalo.ir@0.2.16", "legacy IR identity")?;
    }
    require(
        items(&legacy["invariants"])
            .iter()
            .all(|item| item["type"] == "identity"),
        "invented legacy invariant",
    )?;

    Ok(json!({
        "ok": true, "validator": "boon", "goldens": goldens,
        "sections": goldens * SECTIONS.len(), "items": checked_items, "liveSuccessor": true,
    }))
}
