use crate::{object, read, reference, save, save_bytes, strings, DIALECT};
use lekalo_contract_gates::diagnostic_registry::{entries, id};
use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

const FIELDS: [&str; 18] = [
    "durationMs",
    "filesRead",
    "filesChanged",
    "toolCalls",
    "retryCount",
    "replanCount",
    "inputTokens",
    "outputTokens",
    "reasoningTokens",
    "totalTokens",
    "contextBytes",
    "contextTokens",
    "includedFacts",
    "candidateFacts",
    "cachedTokens",
    "fixCycles",
    "firstPassSuccess",
    "humanInterventions",
];
const PROTOCOL: &str = "framework-lift-paired-trials/1";
const DEFINITION: &str = "metrics-aggregation-definition";
const EVALUATION: &str = "evaluation-export-input";
const REGISTRY: &str = "contracts/diagnostic-registry.v0.6.4.json";
const BASELINE: &str = "tests/fixtures/metrics-export/registry-baseline.json";
const PROVENANCE: &str = "tests/fixtures/fixture-provenance.json";
const GENERATION: u64 = 9_007_199_254_740_991;

fn string(pattern: &str, limit: usize) -> Value {
    json!({"type": "string", "pattern": pattern, "maxLength": limit})
}

fn digest() -> Value {
    string("^sha256:[0-9a-f]{64}$", 71)
}

fn run_id() -> Value {
    string("^[0-9a-f]{32}$", 32)
}

fn token() -> Value {
    string("^[a-z0-9][a-z0-9._-]{0,127}$", 128)
}

fn count(minimum: u64, maximum: u64) -> Value {
    json!({"type": "integer", "minimum": minimum, "maximum": maximum})
}

fn array(items: Value, maximum: usize, minimum: usize) -> Value {
    json!({"type": "array", "items": items, "maxItems": maximum, "minItems": minimum, "uniqueItems": true})
}

fn state(value: Value) -> Value {
    json!({"oneOf": [object(json!({"state": {"const": "known"}, "value": value})),
        object(json!({"state": {"enum": ["unknown", "withheld", "unsupported"]}}))]})
}

fn rational() -> Value {
    object(
        json!({"numerator": string("^-?[0-9]{1,40}$", 41), "denominator": string("^[1-9][0-9]{0,39}$", 40)}),
    )
}

fn fields(names: &[&str], value: &Value) -> Value {
    Value::Object(
        names
            .iter()
            .map(|name| ((*name).to_owned(), value.clone()))
            .collect(),
    )
}

fn schema_version(family: &str) -> String {
    format!("lekalo/{family}/v0.6.4")
}

fn identity(family: &str) -> String {
    format!("dev.lekalo.{family}@0.6.4")
}

fn with_header(family: &str, mut properties: Value) -> Value {
    let mut document = json!({
        "schema_version": {"const": schema_version(family)}, "identity": {"const": identity(family)},
    });
    document
        .as_object_mut()
        .unwrap()
        .extend(std::mem::take(properties.as_object_mut().unwrap()));
    document
}

fn publish(name: &str, body: Value, defs: Option<&Map<String, Value>>, check: bool) -> Result<()> {
    let mut schema = json!({
        "$schema": DIALECT,
        "$id": format!("dev.lekalo.{name}-schema@0.6.4"),
        "title": format!("Lekalo {name}"),
    });
    schema
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    if let Some(definitions) = defs {
        schema["$defs"] = Value::Object(definitions.clone());
    }
    save(
        &format!("contracts/{name}.schema.v0.6.4.json"),
        &schema,
        check,
    )
}

fn embedded(path: &str, prefix: &str, definitions: &mut Map<String, Value>) -> Result<Value> {
    let mut schema = read(path)?;
    strings(&mut schema, &|text| {
        text.contains("#/$defs/")
            .then(|| text.replace("#/$defs/", &format!("#/$defs/{prefix}")))
    });
    if let Some(defs) = schema["$defs"].as_object_mut() {
        for (key, definition) in std::mem::take(defs) {
            definitions.insert(format!("{prefix}{key}"), definition);
        }
    }
    Ok(json!({
        "type": "object", "additionalProperties": false,
        "required": schema["required"], "properties": schema["properties"],
    }))
}

struct Policy {
    defs: Map<String, Value>,
    template: Value,
    output: Value,
    policy_ref: Value,
    authority_ref: Value,
}

impl Policy {
    fn load() -> Result<Self> {
        let mut defs = Map::new();
        let mut template = embedded(
            "contracts/privacy-export.schema.v0.3.2.json",
            "privacy-",
            &mut defs,
        )?;
        let output = embedded(
            "contracts/privacy-export.schema.v0.3.2.output.json",
            "output-",
            &mut defs,
        )?;
        embedded(
            "contracts/run-record.schema.v0.4.0.json",
            "record-",
            &mut defs,
        )?;

        // This template cannot authorize a decision. Evidence remains absent until
        // the production decision-input path validates the actual authorization.
        for name in [
            "privacy-aggregationDecision",
            "privacy-declassificationDecision",
        ] {
            defs[name]["properties"]["decisionRef"] = json!({"type": "null"});
        }
        let required = template["required"]
            .as_array_mut()
            .expect("privacy required properties");
        if !required.iter().any(|field| field == "derivedArtifact") {
            required.push(json!("derivedArtifact"));
        }
        template["properties"]["derivedArtifact"] = reference("privacy-derivedArtifact");
        Ok(Self {
            defs,
            policy_ref: template["properties"]["policyRef"].clone(),
            authority_ref: template["properties"]["authorityRef"].clone(),
            template,
            output,
        })
    }
}

fn definition() -> Value {
    let mut fields = FIELDS;
    fields.sort_unstable();
    json!({
        "schema_version": schema_version(DEFINITION), "identity": identity(DEFINITION),
        "minimumSamples": 5, "samplingUnit": "scheduled-paired-trial",
        "recipe": "complete-population-sums-rationals-microcost/1", "fields": fields,
        "aliasRule": "export-local-ordered-provenance/1", "rules": {
            "population": "all-selected-paired-trials-without-outcome-filtering",
            "numeric": "checked-u128-sum-and-unreduced-sum-over-n-rational",
            "cost": "exact-six-decimal-micro-units-no-rounding-no-fx",
            "uncertainty": "withheld-first-all-unsupported-otherwise-unknown",
            "smallCells": "suppress-entire-cohort-numeric-values-on-nonzero-bucket-below-five",
            "comparison": "assisted-success-rate-minus-baseline-only-with-complete-matching-pins",
            "releaseBudget": "one-confirmed-release-per-scope-lifetime",
        },
    })
}

fn evaluation() -> Value {
    let trial = object(json!({
        "unit": token(), "arm": {"enum": ["baseline", "lekalo-assisted"]},
        "runId": run_id(), "requiredAssertions": array(token(), 64, 0),
    }));
    object(with_header(
        EVALUATION,
        json!({
            "protocol": {"const": PROTOCOL}, "approved": {"type": "boolean"}, "trials": array(trial, 1024, 2),
        }),
    ))
}

fn cohort(role: Value) -> Value {
    let samples = count(5, 1024);
    let bucket = json!({"oneOf": [{"const": 0}, samples]});
    let statistic = object(
        json!({"sample": state(samples.clone()), "sum": state(string("^[0-9]{1,40}$", 40)),
        "mean": state(rational())}),
    );
    let version = state(string(r"^[0-9]+\.[0-9]+\.[0-9]+$", 64));
    object(json!({
        "arm": {"enum": ["baseline", "lekalo-assisted"]}, "pilot": {"enum": ["greenfield", "brownfield"]},
        "scopeState": {"enum": ["observed", "contracted", "hybrid"]}, "repositoryRole": {"enum": role},
        "repositoryAlias": {"const": "consumer-01"}, "profileAlias": state(string("^profile-[0-9]{2,3}$", 16)),
        "modelAlias": state(string("^model-[0-9]{2,3}$", 16)), "harnessAlias": state(string("^harness-[0-9]{2,3}$", 16)),
        "stack": object(json!({"state": {"const": "unknown"}})), "contextCoverage": state(rational()),
        "coreVersion": version, "profileVersion": version, "harnessVersion": version, "sample": state(samples),
        "outcomes": state(object(fields(&["pass", "warn", "fail", "unsupported", "infrastructure"], &bucket))),
        "coverage": state(object(fields(&["complete", "incomplete", "unknown"], &bucket))),
        "metrics": object(fields(&FIELDS, &statistic)), "verifiedSuccess": state(bucket),
        "successRate": state(rational()),
        "cost": state(object(json!({"currency": string("^[A-Z]{3}$", 3), "basis": {"enum": ["reported", "estimated"]},
            "amount": string(r"^[0-9]{1,34}\.[0-9]{6}$", 41), "perSuccess": state(rational())}))),
        "confidence": object(json!({"state": {"const": "unknown"}})),
    }))
}

fn byte_pins() -> Result<Value> {
    let mut pins = Map::new();
    for (name, file) in [
        ("policyFile", "privacy-policy.v0.3.2.json"),
        ("policyManifest", "privacy-policy.v0.3.2.manifest.json"),
        (
            "classification",
            "privacy-policy.v0.2.16.classification.json",
        ),
        (
            "authorizingEvidence",
            "privacy-authorizing-evidence.v0.2.16.json",
        ),
        (
            "authorizationSubjectProfile",
            "privacy-authorization-subject-profile.v0.2.16.json",
        ),
        ("privacyInputSchema", "privacy-export.schema.v0.3.2.json"),
        (
            "privacyOutputSchema",
            "privacy-export.schema.v0.3.2.output.json",
        ),
    ] {
        pins.insert(
            name.to_owned(),
            json!({"const": sha256(fs::read(Path::new("contracts").join(file))?)}),
        );
    }
    Ok(object(Value::Object(pins)))
}

fn public_metrics(policy: &Policy, definition_ref: &Value, role: Value) -> Value {
    object(with_header(
        "public-metrics",
        json!({
            "artifactKind": {"const": "aggregate.artifact"}, "policyRef": policy.policy_ref,
            "authorityRef": policy.authority_ref, "definitionRef": definition_ref, "evaluationProtocol": {"const": PROTOCOL},
            "cohorts": array(cohort(role), 64, 1),
            "comparisons": array(object(json!({"baselineCohort": count(0, 1024), "assistedCohort": count(0, 1024),
                "successLift": state(rational())})), 32, 0),
        }),
    ))
}

fn redaction() -> Value {
    object(
        json!({"appliedTransforms": array(json!({"type": "string"}), 0, 0),
        "findings": array(json!({"type": "string"}), 0, 0)}),
    )
}

fn leak_scan() -> Value {
    object(json!({"scannerVersion": {"const": "119/1"},
        "representation": {"const": "typed-public-string-values/1"}, "residuals": array(json!({"type": "string"}), 0, 0)}))
}

fn public_manifest(policy: &Policy, definition_ref: &Value) -> Result<Value> {
    Ok(object(with_header(
        "metrics-export-manifest",
        json!({
            "view": {"const": "public"}, "artifactKind": {"const": "aggregate.artifact"},
            "payloadDigest": digest(), "payloadBytes": count(1, 1048576), "policyRef": policy.policy_ref,
            "authorityRef": policy.authority_ref, "privacyBytePins": byte_pins()?, "definitionRef": definition_ref,
            "canonicalization": {"const": "sorted-utf8-compact-json-lf/1"},
            "validityProtocol": {"const": "live-history-and-current-privacy/1"}, "offlineStatus": {"const": "unverified"},
            "minimumSamples": {"const": 5}, "redactionDiff": redaction(), "leakScan": leak_scan(),
            "status": {"enum": ["valid-at-export", "invalidated", "unverified"]},
        }),
    )))
}

fn local_manifest(policy: &Policy, evaluation: &Value) -> Value {
    let projection = object(json!({
        "artifactKind": {"const": "aggregate.decision"}, "operation": {"const": "derive-run-history-aggregates"},
        "generation": count(0, GENERATION), "evaluation": evaluation, "policyRef": policy.policy_ref,
        "sources": array(object(json!({"runId": run_id(), "recordDigest": digest(),
            "assertionDigest": {"oneOf": [digest(), {"type": "null"}]}, "privacy": reference("record-privacyBlock")})), 1024, 2),
    }));
    object(with_header(
        "metrics-export-manifest",
        json!({
            "view": {"const": "local"}, "tenantScopeId": run_id(), "generation": count(0, GENERATION),
            "dependentId": string("^mx-[0-9a-f]{64}$", 67), "evaluation": evaluation, "projection": projection,
            "payloadDigest": digest(), "manifestDigest": digest(), "decisionTemplate": policy.template,
        }),
    ))
}

fn preview(policy: &Policy, manifest: &Value) -> Value {
    let pending = object(
        json!({"decision": {"const": "deny"}, "reasonCodes": {"const": ["derived.aggregation-decision-required"]}}),
    );
    let export_id = string("^mx-[0-9a-f]{64}$", 67);
    let mut schema = object(with_header(
        "metrics-export-preview",
        json!({
            "status": {"enum": ["ready", "blocked", "written"]}, "dryRun": {"type": "boolean"},
            "written": {"type": "boolean"}, "payload": {"type": "string", "maxLength": 1048576},
            "payloadDigest": digest(), "manifest": manifest, "manifestDigest": digest(), "packageDigest": digest(), "previewDigest": digest(),
            "destination": {"enum": ["workspace", "repository-store", "transfer-tenant", "transfer-external", "transfer-cross-tenant", "publish"]},
            "decisionTemplate": policy.template, "authorizationSubject": string("^subject-sha256:[0-9a-f]{64}$", 79),
            "decision": {"oneOf": [pending, policy.output]}, "redactionDiff": redaction(), "leakScan": leak_scan(), "exportId": export_id,
        }),
    ));
    schema["required"]
        .as_array_mut()
        .unwrap()
        .retain(|property| property != "exportId");
    schema["oneOf"] = json!([
        {"properties": {"status": {"enum": ["ready", "blocked"]}, "dryRun": {"const": true}, "written": {"const": false}},
            "not": {"properties": {"exportId": export_id}, "required": ["exportId"]}},
        {"properties": {"status": {"const": "written"}, "dryRun": {"const": false},
            "written": {"const": true}, "exportId": export_id}, "required": ["exportId"]},
    ]);
    schema
}

fn registry() -> Result<(Value, Value)> {
    let mut registry = read(REGISTRY)?;
    let mut preserved: Vec<_> = entries(&registry)
        .iter()
        .filter(|entry| !id(entry).starts_with("metrics-export."))
        .cloned()
        .collect();
    // Evaluation landed at the same registry version. Preserve its rows and
    // verify the original predecessor projection against the frozen digest.
    let predecessor: Vec<_> = preserved
        .iter()
        .filter(|entry| !id(entry).starts_with("evaluation."))
        .collect();
    if predecessor.len() != 500 {
        return Err("unexpected registry successor base".into());
    }
    let digest = sha256(serde_json::to_string(&predecessor)?);
    if Path::new(BASELINE).try_exists()? && read(BASELINE)?["digest"] != digest {
        return Err("predecessor registry changed".into());
    }
    let baseline = json!({"entries": predecessor.len(), "digest": digest});
    for (index, (name, message)) in [
        ("input-invalid", "Invalid aggregate export input."),
        (
            "evaluation-required",
            "An approved paired evaluation selection is required.",
        ),
        (
            "source-invalidated",
            "Aggregate source evidence is unavailable or invalidated.",
        ),
        (
            "authorization-refused",
            "Aggregate export authorization was refused.",
        ),
        (
            "leak-refused",
            "Aggregate export contains a residual disclosure.",
        ),
        ("preview-stale", "The confirmed aggregate preview is stale."),
        (
            "storage-refused",
            "Aggregate export storage confinement refused the operation.",
        ),
        (
            "overlap-refused",
            "Overlapping aggregate release was refused.",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("metrics-export.{name}");
        preserved.push(json!({
            "id": id, "code": format!("LEK-MEXPORT-{:03}", index + 1), "category": "security",
            "default_severity": "error", "allowed_statuses": ["invalid", "denied"], "message_id": id,
            "default_message": message, "location_requirement": "none", "data_fields": [],
            "allowed_fix_ids": [], "lifecycle": "active",
        }));
    }
    preserved.sort_by(|left, right| id(left).cmp(id(right)));
    registry["entries"] = Value::Array(preserved);
    Ok((registry, baseline))
}

fn provenance(check: bool) -> Result<Value> {
    let mut provenance = read(PROVENANCE)?;
    let rows = provenance["families"]
        .as_array_mut()
        .expect("fixture provenance families");
    let existing = rows
        .iter()
        .find(|entry| entry["family"] == "metrics-export");
    if check && !existing.is_some_and(|entry| entry["origin"] == "synthetic") {
        return Err("missing synthetic metrics-export provenance".into());
    }
    if existing.is_none() {
        rows.push(json!({"family": "metrics-export", "origin": "synthetic",
            "note": "Issue #102: authored paired trial metadata, local recorder observations, aggregate/manifest/preview goldens and hostile lifecycle probes. No private consumer data or #100 evaluation claims."}));
    }
    rows.sort_by(|left, right| left["family"].as_str().cmp(&right["family"].as_str()));
    Ok(provenance)
}

fn golden(family: &str, mut document: Value, check: bool) -> Result<()> {
    let root = Path::new("tests/fixtures/metrics-export/goldens");
    if !check {
        fs::create_dir_all(root)?;
    }
    document.sort_all_objects();
    let path = root.join(format!("{family}.json"));
    save_bytes(
        path.to_str().unwrap(),
        &(document.to_string() + "\n"),
        check,
    )
}

fn selection() -> Value {
    let trials: Vec<_> = ["baseline", "lekalo-assisted"].into_iter().enumerate().map(|(index, arm)| {
        json!({"unit": "trial-01", "arm": arm, "runId": (index + 1).to_string().repeat(32), "requiredAssertions": []})
    }).collect();
    json!({
        "schema_version": schema_version(EVALUATION), "identity": identity(EVALUATION),
        "protocol": PROTOCOL, "approved": true, "trials": trials,
    })
}

pub fn generate(check: bool) -> Result<Value> {
    let (registry, baseline) = registry()?;
    let provenance = provenance(check)?;
    let policy = Policy::load()?;
    let roles =
        read("contracts/privacy-policy.v0.3.2.json")?["vocabularies"]["repositoryRole"].clone();
    let definition = definition();
    let definition_properties: Map<_, _> = definition
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, value)| (name.clone(), json!({"const": value})))
        .collect();
    let bytes = serde_json::to_string_pretty(&definition)? + "\n";
    let definition_ref = object(
        json!({"identity": {"const": definition["identity"]}, "digest": {"const": sha256(&bytes)}}),
    );
    let evaluation = evaluation();
    let manifest = public_manifest(&policy, &definition_ref)?;
    let families = [
        (EVALUATION, evaluation.clone(), None),
        (
            DEFINITION,
            object(Value::Object(definition_properties)),
            None,
        ),
        (
            "public-metrics",
            public_metrics(&policy, &definition_ref, roles),
            Some(&policy.defs),
        ),
        (
            "metrics-export-manifest",
            json!({"oneOf": [manifest, local_manifest(&policy, &evaluation)]}),
            Some(&policy.defs),
        ),
        (
            "metrics-export-preview",
            preview(&policy, &manifest),
            Some(&policy.defs),
        ),
    ];
    let names: Vec<_> = families.iter().map(|(name, _, _)| *name).collect();
    save_bytes(
        "contracts/metrics-aggregation-definition.v0.6.4.json",
        &bytes,
        check,
    )?;
    for (name, body, defs) in families {
        publish(name, body, defs, check)?;
    }
    save(REGISTRY, &registry, check)?;
    save(BASELINE, &baseline, check)?;
    golden(DEFINITION, definition, check)?;
    golden(EVALUATION, selection(), check)?;
    if !check {
        save(PROVENANCE, &provenance, false)?;
    }
    Ok(json!({"ok": true, "families": names, "registryEntries": entries(&registry).len()}))
}
