use crate::canonical;
use lekalo_contract_gates::{sha256, unique_json, Contracts, Result, SchemaResource};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

#[path = "openapi_emitter_yaml.rs"]
mod emitter_yaml;
#[path = "openapi_fixture_refs.rs"]
mod references;

const ROOT: &str = "tests/fixtures/openapi";
const OFFICIAL: [(&str, &str, &str); 2] = [
    ("official-3.1", "openapi.schema.v3.1.0.json", "$id"),
    ("official-3.0", "openapi.schema.v3.0.0.json", "id"),
];
const VALIDATED: [(&str, &str, &str); 2] = [
    ("3.1", "openapi.validator.v3.1.json", "$id"),
    ("3.0", "openapi.validator.v3.0.json", "id"),
];
const GENERATOR: &str = "lekalo-core/openapi";

fn require(condition: bool, reason: &str, detail: impl std::fmt::Display) -> Result<()> {
    if !condition {
        return Err(format!("{reason}: {detail}").into());
    }
    Ok(())
}

fn text(root: &Path, path: &str) -> Result<String> {
    Ok(fs::read_to_string(root.join(ROOT).join(path))?)
}

fn json_at(root: &Path, path: &str) -> Result<Value> {
    unique_json::parse(&text(root, path)?).map_err(|error| format!("{path}: {error}").into())
}

fn schemas(root: &Path) -> Result<(Contracts, String)> {
    let mut resources = Vec::new();
    for (name, filename, id) in OFFICIAL.into_iter().chain(VALIDATED) {
        let path = format!("meta/{filename}");
        let raw = text(root, &path)?;
        let pinned = text(root, &format!("{path}.sha256"))?;
        let actual = sha256(raw.as_bytes());
        require(
            actual == format!("sha256:{}", pinned.trim()),
            "meta-schema-pin",
            filename,
        )?;
        let document = unique_json::parse(&raw).map_err(|error| format!("{path}: {error}"))?;
        let uri = document[id]
            .as_str()
            .ok_or_else(|| format!("{path}: missing schema ID"))?
            .to_owned();
        resources.push(SchemaResource {
            name,
            uri,
            fragment: "",
            document,
        });
    }
    let official_id = resources[0].uri.clone();
    Ok((Contracts::compile(resources)?, official_id))
}

fn validate_document(schemas: &Contracts, value: &Value) -> Result<()> {
    let version = value["openapi"].as_str().unwrap_or_default();
    let family = match version.get(..4) {
        Some("3.1.") => "3.1",
        Some("3.0.") => "3.0",
        _ => return Err(format!("unsupported OpenAPI version: {version}").into()),
    };
    schemas.validate(family, value)?;
    references::validate(value)
}

fn present(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.is_empty())
}

fn golden_31(root: &Path, schemas: &Contracts) -> Result<String> {
    const FILE: &str = "valid/planner.openapi.json";
    let raw = text(root, FILE)?;
    let golden = unique_json::parse(&raw).map_err(|error| format!("{FILE}: {error}"))?;
    require(
        canonical(&golden) == raw.trim_end(),
        "golden-not-canonical",
        FILE,
    )?;
    validate_document(schemas, &golden)
        .map_err(|error| format!("golden-meta-schema-invalid: {error}"))?;
    let provenance = &golden["x-lekalo-provenance"];
    require(
        provenance["generator"]["id"] == GENERATOR
            && provenance["generator"]["version"] == "0.4.0"
            && provenance["transportRef"]["schemaVersion"] == "lekalo/transport-http/v0.4.0"
            && provenance["transportRef"]["digest"]
                .as_str()
                .is_some_and(|digest| digest.starts_with("sha256:")),
        "golden-provenance",
        FILE,
    )?;
    for (template, path) in golden["paths"].as_object().ok_or("golden paths object")? {
        for (method, operation) in path.as_object().ok_or("golden path item")? {
            require(
                present(&operation["x-lekalo-endpoint"])
                    && present(&operation["x-lekalo-operation"]),
                "golden-anchor-missing",
                format!("{template} {method}"),
            )?;
        }
    }
    if let Some(symbols) = golden["components"]["schemas"].as_object() {
        for (name, schema) in symbols {
            require(
                present(&schema["x-lekalo-symbol"]),
                "golden-symbol-missing",
                name,
            )?;
        }
    }
    let yaml = text(root, "valid/planner.openapi.yaml")?;
    let document = emitter_yaml::parse(&yaml)?;
    require(
        canonical(&document) == canonical(&golden),
        "yaml-golden-drift",
        FILE,
    )?;
    validate_document(schemas, &document)
        .map_err(|error| format!("yaml-golden-meta-schema-invalid: {error}"))?;
    Ok(sha256(raw))
}

fn golden_30(root: &Path, schemas: &Contracts) -> Result<()> {
    const FILE: &str = "valid/planner.openapi.3_0.json";
    let raw = text(root, FILE)?;
    let document = unique_json::parse(&raw).map_err(|error| format!("{FILE}: {error}"))?;
    require(document["openapi"] == "3.0.0", "golden30-version", FILE)?;
    require(!raw.contains("\"const\""), "golden30-dialect-const", FILE)?;
    let union_with_null = regex::Regex::new(r#""type":\[[^\]]*"null""#)?;
    require(
        !union_with_null.is_match(&raw),
        "golden30-dialect-type-array",
        FILE,
    )?;
    validate_document(schemas, &document)
        .map_err(|error| format!("golden30-invalid: {error}").into())
}

fn invalid_vectors(root: &Path, schemas: &Contracts) -> Result<()> {
    // Schema-invalid vectors cover missing reference targets and unsupported versions.
    let dangling = json_at(root, "invalid/dangling-ref.json")?;
    let error = validate_document(schemas, &dangling).expect_err("dangling OpenAPI ref admitted");
    require(
        error.to_string().starts_with("dangling OpenAPI reference:"),
        "dangling-ref-wrong-refusal",
        error,
    )?;
    let version = json_at(root, "invalid/wrong-openapi-version.json")?;
    let error =
        validate_document(schemas, &version).expect_err("unsupported OpenAPI version admitted");
    require(
        error
            .to_string()
            .starts_with("unsupported OpenAPI version:"),
        "wrong-version-wrong-refusal",
        error,
    )?;
    for (name, marker) in [
        ("bare-version", "openapi: 3.1.0"),
        ("flow-content", "openapi: {"),
    ] {
        let yaml = text(root, &format!("invalid/{name}.yaml"))?;
        require(yaml.contains(marker), "yaml-invalid-fixture-drift", name)?;
        require(
            emitter_yaml::parse(&yaml).is_err(),
            "yaml-invalid-fixture-admitted",
            name,
        )?;
    }
    Ok(())
}

fn projections(root: &Path) -> Result<(usize, usize)> {
    let map = json_at(root, "merge/planner.openapi.ownership.json")?;
    require(
        map["contract"] == "lekalo/openapi-map/v0.4.0",
        "ownership-contract",
        &map["contract"],
    )?;
    require(
        map["generator"]["id"] == GENERATOR,
        "ownership-generator",
        &map["generator"],
    )?;
    let pointers = map["pointers"]
        .as_object()
        .ok_or("ownership pointers object")?;
    let ids: Vec<_> = pointers.keys().collect();
    require(
        ids.is_sorted(),
        "ownership-pointers-unsorted",
        "pointer order",
    )?;
    for (pointer, owner) in pointers {
        require(pointer.starts_with('/'), "ownership-pointer-shape", pointer)?;
        require(present(owner), "ownership-owner-missing", pointer)?;
    }

    let view = json_at(root, "diff/candidate-add-required-param.pointerview.json")?;
    let diff = &view["openapiDiff"];
    let paths = diff["paths"].as_array().ok_or("pointer view paths")?;
    require(!paths.is_empty(), "pointer-view-empty", diff)?;
    for path in paths {
        require(
            matches!(
                path["class"].as_str(),
                Some("breaking" | "non-breaking" | "policy-change")
            ),
            "pointer-view-class",
            path,
        )?;
        require(
            path["pointers"]
                .as_array()
                .is_some_and(|pointers| !pointers.is_empty()),
            "pointer-view-pointers",
            path,
        )?;
    }
    require(
        diff["wireConsumerBlocked"] == true,
        "pointer-view-blocking",
        diff,
    )?;
    Ok((pointers.len(), paths.len()))
}

fn trace(root: &Path, golden: &str) -> Result<usize> {
    let trace = json_at(root, "trace/planner-openapi.trace.json")?;
    let nodes = trace["nodes"].as_array().ok_or("trace nodes array")?;
    let artifact = nodes
        .iter()
        .find(|node| node["nodeKind"] == "artifact")
        .ok_or("trace artifact node")?;
    require(
        artifact["generatorRef"] == "dev.lekalo/lekalo-core",
        "trace-generator",
        artifact,
    )?;
    require(
        artifact["contentDigest"] == golden,
        "trace-artifact-digest",
        &artifact["contentDigest"],
    )?;
    let export = json_at(root, "trace/planner-openapi.export.golden.json")?;
    require(
        export["trace"]["manifestId"] == trace["manifestId"],
        "trace-export-manifest",
        &export["trace"],
    )?;
    Ok(nodes.len())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let (schemas, id) = schemas(root)?;
    let golden = golden_31(root, &schemas)?;
    invalid_vectors(root, &schemas)?;
    let (pointers, paths) = projections(root)?;
    golden_30(root, &schemas)?;
    let nodes = trace(root, &golden)?;
    Ok(json!({
        "ok":true, "validator":"boon", "metaSchema":id,
        "goldenValid":true, "golden30Valid":true, "yamlGoldenValid":true,
        "invalidRefused":2, "ownershipPointers":pointers, "diffPaths":paths, "traceNodes":nodes
    }))
}
