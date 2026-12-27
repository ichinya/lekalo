use crate::{fixtures_at, schema_names_at};
use lekalo_contract_gates::diagnostic_registry::{
    admit_family, entries, entries_mut, id, Registry,
};
use lekalo_contract_gates::{read_json_at, Contracts, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

const FIXTURES: &str = "tests/fixtures/search";
const GOLDENS: &str = "tests/fixtures/search/golden";
const DIAGNOSTICS: &str = "search-diagnostics";
const OWNERSHIP: &str = "search-ownership";
const QUERY: &str = "search-query";
const RESULT: &str = "search-result";
const INDEX: &str = "search-index";
const INPUTS: &str = "search-inputs";
const REGISTRY: &str = "diagnostic-registry";
const EFFECTS: &str = "effect-graph";
const TRACE: &str = "trace-manifest";
const SCHEMAS: &[(&str, &str)] = &[
    (QUERY, "search-query.schema.v0.8.0.json"),
    (RESULT, "search-result.schema.v0.8.0.json"),
    (INDEX, "search-index.schema.v0.8.0.json"),
    (INPUTS, "search-inputs.schema.v0.8.0.json"),
    (REGISTRY, "diagnostic-registry.schema.v0.8.0.json"),
    (EFFECTS, "effect-graph.schema.v0.2.16.json"),
    (TRACE, "trace-manifest.schema.v0.2.16.json"),
    (DIAGNOSTICS, "search-diagnostics.schema.v0.8.0.json"),
    (OWNERSHIP, "search-ownership-profile.schema.v0.8.0.json"),
];
const SEARCH_CODES: &[(&str, &str)] = &[
    ("search.ambiguous", "LEK-SRCH-008"),
    ("search.coverage-incomplete", "LEK-SRCH-007"),
    ("search.cursor-invalid", "LEK-SRCH-005"),
    ("search.index-stale", "LEK-SRCH-004"),
    ("search.input-invalid", "LEK-SRCH-003"),
    ("search.query-invalid", "LEK-SRCH-001"),
    ("search.result-limit", "LEK-SRCH-006"),
    ("search.version-unsupported", "LEK-SRCH-002"),
];

fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(
            json!({"ok":false, "gate":"search-contracts", "reason":reason})
                .to_string()
                .into(),
        );
    }
    Ok(())
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn evidence(root: &Path, file: &str) -> Result<Value> {
    read_json_at(root, &format!("{FIXTURES}/planner/evidence/{file}"))
}

fn registry_controls(schemas: &Contracts, registry: &Registry) -> Result<()> {
    schemas.validate(REGISTRY, &registry.successor)?;
    registry.assert_admitted_family("search.", SEARCH_CODES.len())?;
    registry.assert_family_codes("search.", SEARCH_CODES);

    let template = registry.family("search.")[0];
    let admit = |candidate: &Value| {
        admit_family(
            &registry.predecessor,
            candidate,
            "search.",
            SEARCH_CODES.len(),
        )
    };
    let mut expanded = registry.successor.clone();
    for (index, family) in ["adoption", "tasklink", "worklog-changelog", "watch"]
        .iter()
        .enumerate()
    {
        push_rule(
            &mut expanded,
            template,
            &format!("{family}.registry-union-sim-{index}"),
            &format!("LEK-SIM-{index:03}"),
        );
    }
    admit(&expanded)?;
    let mut stray = expanded.clone();
    push_rule(
        &mut stray,
        template,
        "bogus.registry-union-stray",
        "LEK-SIM-999",
    );
    require(
        admit(&stray).is_err_and(|error| {
            error.to_string() == "foreign-family addition: bogus.registry-union-stray"
        }),
        "stray registry family accepted",
    )?;

    let mut dropped = expanded.clone();
    entries_mut(&mut dropped).retain(|entry| id(entry) != "adapter.check-failed");
    require(
        admit(&dropped).is_err_and(|error| {
            error.to_string() == "registry-predecessor-missing: adapter.check-failed"
        }),
        "missing predecessor registry entry accepted",
    )?;

    push_rule(&mut expanded, template, "search.ninth-rule", "LEK-SRCH-009");
    require(
        admit(&expanded)
            .is_err_and(|error| error.to_string() == "own-family addition count: search."),
        "a ninth search rule was accepted",
    )
}

fn push_rule(registry: &mut Value, template: &Value, rule: &str, code: &str) {
    let mut entry = template.clone();
    entry["id"] = json!(rule);
    entry["code"] = json!(code);
    let entries = entries_mut(registry);
    entries.push(entry);
    entries.sort_by(|left, right| id(left).cmp(id(right)));
}

fn check_evidence(root: &Path, schemas: &Contracts) -> Result<usize> {
    let graph = evidence(root, "effects.detected.json")?;
    schemas.validate(EFFECTS, &graph)?;
    let detected: Vec<_> = rows(&graph["effects"])
        .iter()
        .filter(|row| row["provenance"]["type"] == "evidence")
        .collect();
    require(detected.len() == 5, "detected effect count")?;
    require(
        detected
            .iter()
            .filter(|row| row["kind"] == "write-field" && row["field"] == "focused_at")
            .count()
            == 2,
        "focused_at writer count",
    )?;
    for manifest in ["trace.openspec.json", "trace.aifhub.json"] {
        schemas.validate(TRACE, &evidence(root, manifest)?)?;
    }
    let manifest = evidence(root, "search-inputs.json")?;
    schemas.validate(INPUTS, &manifest)?;
    let mut inputs = BTreeSet::new();
    for input in rows(&manifest["inputs"]) {
        require(
            inputs.insert((input["kind"].as_str(), input["path"].as_str())),
            "duplicate evidence input kind and path",
        )?;
    }
    Ok(detected.len())
}

fn reject(schemas: &Contracts, name: &str, document: &Value, reason: &str) -> Result<()> {
    require(schemas.validate(name, document).is_err(), reason)
}

fn producer_checks(root: &Path, schemas: &Contracts) -> Result<usize> {
    let diagnostics = evidence(root, "diagnostics.json")?;
    let ownership = evidence(root, "ownership-profile.json")?;
    schemas.validate(DIAGNOSTICS, &diagnostics)?;
    schemas.validate(OWNERSHIP, &ownership)?;
    let controls = [
        (DIAGNOSTICS, &diagnostics, "/extra", json!(1)),
        (DIAGNOSTICS, &diagnostics, "/findings/0/extra", json!(1)),
        (
            DIAGNOSTICS,
            &diagnostics,
            "/schemaVersion",
            json!("lekalo/search-diagnostics/v0.9.0"),
        ),
        (
            DIAGNOSTICS,
            &diagnostics,
            "/findings/0/severity",
            json!("critical"),
        ),
        (
            DIAGNOSTICS,
            &diagnostics,
            "/findings/1/subject",
            Value::Null,
        ),
        (OWNERSHIP, &ownership, "/extra", json!(1)),
        (OWNERSHIP, &ownership, "/artifacts/0/extra", json!(1)),
        (
            OWNERSHIP,
            &ownership,
            "/identity",
            json!("dev.lekalo.search-ownership-profile@0.9.0"),
        ),
        (
            OWNERSHIP,
            &ownership,
            "/artifacts/0/ownership",
            json!("team"),
        ),
        (
            OWNERSHIP,
            &ownership,
            "/artifacts/0/path",
            json!("../escape.ts"),
        ),
        (OWNERSHIP, &ownership, "/profiles/0/members", json!([])),
    ];
    let count = controls.len();
    for (schema, original, path, value) in controls {
        let mut hostile = original.clone();
        let (parent, field) = path
            .rsplit_once('/')
            .ok_or("invalid producer control pointer")?;
        let object = hostile
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .ok_or("missing producer mutation object")?;
        object.insert(field.into(), value);
        reject(
            schemas,
            schema,
            &hostile,
            &format!("{schema} accepted mutation at {path}"),
        )?;
    }

    let mut max_diagnostics = diagnostics.clone();
    let mut findings: Vec<_> = (0..4097)
        .map(|index| {
            let mut row = diagnostics["findings"][0].clone();
            row["id"] = json!(format!("bound-{index:04}"));
            row
        })
        .collect();
    let excess = findings.pop().ok_or("missing excess finding")?;
    max_diagnostics["findings"] = json!(findings);
    max_diagnostics["metadata"]["findingCount"] = json!(4096);
    schemas.validate(DIAGNOSTICS, &max_diagnostics)?;
    max_diagnostics["findings"]
        .as_array_mut()
        .ok_or("missing finding array")?
        .push(excess);
    max_diagnostics["metadata"]["findingCount"] = json!(4097);
    reject(
        schemas,
        DIAGNOSTICS,
        &max_diagnostics,
        "4097 findings accepted",
    )?;

    let member = ownership["profiles"][0]["members"][0].clone();
    let mut max_ownership = ownership;
    max_ownership["profiles"][0]["members"] = json!(vec![member.clone(); 4096]);
    schemas.validate(OWNERSHIP, &max_ownership)?;
    max_ownership["profiles"][0]["members"]
        .as_array_mut()
        .ok_or("missing profile member array")?
        .push(member);
    reject(
        schemas,
        OWNERSHIP,
        &max_ownership,
        "4097 profile members accepted",
    )?;
    Ok(count + 4)
}

fn check_goldens(root: &Path, schemas: &Contracts) -> Result<usize> {
    let mut count = 0;
    for name in fixtures_at(root, GOLDENS)?
        .into_iter()
        .filter(|name| name.starts_with("query-") && name.ends_with(".json"))
    {
        let query = read_json_at(root, &format!("{GOLDENS}/{name}"))?;
        schemas
            .validate(QUERY, &query)
            .map_err(|error| format!("{name}: {error}"))?;
        count += 1;
    }
    require(count >= 3, "too few golden search requests")?;

    let mut result = read_json_at(root, &format!("{GOLDENS}/result.search-focus.json"))?;
    let payload = result
        .as_object_mut()
        .ok_or("expected golden result envelope")?;
    for field in ["status", "diagnostics", "reasonCodes"] {
        payload.shift_remove(field);
    }
    schemas.validate(RESULT, &result)?;
    require(
        result["selection"] == "ambiguous",
        "golden search selection",
    )?;
    require(
        rows(&result["items"])
            .iter()
            .any(|row| row["card"]["key"] == "def:planner.focus_task"),
        "missing focus command candidate",
    )?;

    let index = read_json_at(root, &format!("{GOLDENS}/index-generation.json"))?;
    schemas.validate(INDEX, &index)?;
    let valid_digest = index["digest"]
        .as_str()
        .and_then(|pin| pin.strip_prefix("sha256:"))
        .is_some_and(|pin| {
            pin.len() == 64
                && pin
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        });
    require(valid_digest, "index digest grammar")?;
    require(
        index["recipe"] == "semantic-search/1",
        "golden index recipe",
    )?;
    Ok(count)
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let schemas = schema_names_at(root, SCHEMAS)?;
    let registry = Registry::load_at(root)?;
    registry_controls(&schemas, &registry)?;
    let detected = check_evidence(root, &schemas)?;
    let producers = producer_checks(root, &schemas)?;
    let goldens = check_goldens(root, &schemas)?;
    Ok(json!({
        "ok": true, "validator": "boon", "registryEntries": entries(&registry.successor).len(),
        "searchRules": SEARCH_CODES.len(), "goldenRequests": goldens, "detectedEffects": detected,
        "producerParityVectors": producers,
    }))
}
