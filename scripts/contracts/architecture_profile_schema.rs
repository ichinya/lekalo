use crate::{digest as digest_schema, reference as schema_ref, referenced_defs, strings, DIALECT};
use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) const VERSION: &str = "0.6.5";
pub(super) const FAMILIES: &[&str] = &[
    "architecture-rule-catalog",
    "architecture-profile",
    "architecture-profile-resolved",
    "architecture-profile-lock",
    "architecture-profile-report",
    "architecture-profile-diff",
    "architecture-adoption",
];

pub(super) fn pretty(value: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(value)? + "\n")
}

pub(super) fn hash(value: &Value) -> String {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    sha256(sorted.to_string())
}

pub(super) fn known(value: Value) -> Value {
    json!({"state":"known","value":value})
}

pub(super) fn unknown() -> Value {
    json!({"state":"unknown"})
}

pub(super) fn header(family: &str) -> Value {
    json!({
        "schemaVersion":format!("lekalo/{family}/v{VERSION}"),
        "identity":format!("dev.lekalo.{family}@{VERSION}"),
    })
}

fn document(family: &str, values: Value) -> Value {
    let mut head = header(family);
    head.as_object_mut()
        .unwrap()
        .extend(values.as_object().unwrap().clone());
    head
}

fn read(root: &Path, file: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join(file))?)?)
}

fn pins(id: &str, version: &str, digest: String) -> Value {
    json!({"id":id,"version":version,"digest":digest})
}

fn catalog(registry_digest: String) -> Value {
    let mut rules = RULES.iter().map(|(id, coverage, producer, measurement, basis, rationale, alternative)| {
        let mandatory = *id == "stable-semantic-ids";
        json!({
            "id":format!("architecture.{id}"),"revision":1,"owner":"lekalo-core","producer":producer,
            "measurement":measurement,"coverage":coverage,"mandatory":mandatory,"blockingBasis":basis,
            "severity":if mandatory { "error" } else { "warning" }, "rationale":rationale,"alternative":alternative,
        })
    }).collect::<Vec<_>>();
    rules.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    document(
        "architecture-rule-catalog",
        json!({
            "recipe":"architecture-core/1","registryRef":pins("diagnostic-registry",VERSION,registry_digest),"rules":rules,
        }),
    )
}

fn selection(id: &Value, enabled: bool, severity: &str, required: bool) -> Value {
    json!({"id":id,"enabled":enabled,"severity":severity,"required":required,"limit":unknown()})
}

fn merged_rules(previous: &[Value], layer: &[Value]) -> Vec<Value> {
    previous
        .iter()
        .map(|rule| {
            layer
                .iter()
                .find(|candidate| candidate["id"] == rule["id"])
                .unwrap_or(rule)
                .clone()
        })
        .collect()
}

fn profile(id: &str, parent: Value, rules: &[Value]) -> Value {
    json!({"id":id,"version":"1","extends":parent,"rules":rules})
}

fn profiles(catalog: &Value, catalog_digest: String) -> Value {
    let rules = catalog["rules"].as_array().unwrap();
    let roots = rules
        .iter()
        .map(|rule| {
            let mandatory = rule["mandatory"] == true;
            selection(
                &rule["id"],
                mandatory,
                if mandatory { "error" } else { "info" },
                mandatory,
            )
        })
        .collect::<Vec<_>>();
    let legacy = profile("legacy-observed", unknown(), &roots);
    let standard_layer = rules
        .iter()
        .filter(|rule| rule["mandatory"] == false)
        .map(|rule| selection(&rule["id"], true, "info", false))
        .collect::<Vec<_>>();
    let standard = profile(
        "contracted-standard",
        known(pins("legacy-observed", "1", hash(&json!(roots)))),
        &standard_layer,
    );
    let standard_resolved = merged_rules(&roots, &standard_layer);
    let strict_layer = rules
        .iter()
        .filter(|rule| rule["coverage"] == "complete" && rule["mandatory"] == false)
        .map(|rule| selection(&rule["id"], true, "warning", true))
        .collect::<Vec<_>>();
    let strict = profile(
        "ai-strict",
        known(pins(
            "contracted-standard",
            "1",
            hash(&json!(standard_resolved)),
        )),
        &strict_layer,
    );
    let strict_resolved = merged_rules(&standard_resolved, &strict_layer);
    let managed = profile(
        "managed-generated",
        known(pins("ai-strict", "1", hash(&json!(strict_resolved)))),
        &[selection(
            &json!("architecture.deterministic-generation"),
            true,
            "info",
            true,
        )],
    );
    document(
        "architecture-profile",
        json!({
            "catalogRef":pins("architecture-core",VERSION,catalog_digest),"profiles":[strict,standard,legacy,managed],
            "assignments":[],
        }),
    )
}

fn diagnostic_registry(root: &Path) -> Result<(Value, Value)> {
    let mut registry = read(root, "contracts/diagnostic-registry.v0.6.4.json")?;
    let entries = registry["entries"].as_array_mut().unwrap();
    let previous = entries.len();
    assert!(previous >= 500, "predecessor diagnostic registry shrank");
    for (index, (suffix, status, message)) in [
        (
            "input-invalid",
            "invalid",
            "Architecture profile input is invalid.",
        ),
        (
            "version-unsupported",
            "unsupported-version",
            "Architecture profile contract version is unsupported.",
        ),
        (
            "inheritance-invalid",
            "invalid",
            "Architecture profile inheritance is invalid.",
        ),
        (
            "weakening-unacknowledged",
            "invalid",
            "Architecture profile inheritance or scope silently weakens policy.",
        ),
        (
            "evidence-incomplete",
            "valid",
            "Architecture profile evidence is incomplete.",
        ),
        (
            "policy-denied",
            "denied",
            "Architecture profile obligations are not satisfied.",
        ),
        (
            "adoption-invalid",
            "invalid",
            "Architecture adoption evidence is invalid.",
        ),
        (
            "baseline-incomparable",
            "invalid",
            "Architecture baseline is not comparable.",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("architecture-profile.{suffix}");
        entries.push(json!({
            "id":id,"code":format!("LEK-APR-{:03}",index+1),"category":"infrastructure",
            "default_severity":if status == "valid" { "info" } else { "error" },"allowed_statuses":[status],
            "message_id":id,"default_message":message,"location_requirement":"none",
            "data_fields":[{"name":"detail","type":"token"}],"allowed_fix_ids":[],"lifecycle":"active",
        }));
    }
    entries.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    registry["schema_version"] = json!(format!("lekalo/diagnostic-registry/v{VERSION}"));
    registry["identity"] = json!(format!("dev.lekalo.diagnostic-registry@{VERSION}"));
    registry["registry_version"] = json!(VERSION);

    let mut schema = read(root, "contracts/diagnostic-registry.schema.v0.6.4.json")?;
    strings(&mut schema, &|value| {
        value
            .contains("0.6.4")
            .then(|| value.replace("0.6.4", VERSION))
    });
    schema["description"] = json!(format!("Issue #84 additive union successor: the {previous} predecessor entries and entry grammar are preserved. Architecture policy adds eight service diagnostics; wire diagnostics remain v0.2.16."));
    Ok((registry, schema))
}

fn object(properties: Value) -> Value {
    let fields = properties.as_object().unwrap().keys().collect::<Vec<_>>();
    json!({"type":"object","properties":properties,"required":fields,"additionalProperties":false})
}

fn array(items: Value, max: usize, min: usize) -> Value {
    json!({"type":"array","items":items,"maxItems":max,"minItems":min})
}

fn state(value: Value, additional: &[&str]) -> Value {
    let mut variants = vec![object(json!({"state":{"const":"known"},"value":value}))];
    variants.extend(
        additional
            .iter()
            .map(|name| object(json!({"state":{"const":name}}))),
    );
    json!({"oneOf":variants})
}

fn shape(family: &str, properties: Value) -> Value {
    let mut identity: Map<_, _> = header(family)
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), json!({"const":value})))
        .collect();
    identity.extend(properties.as_object().unwrap().clone());
    object(Value::Object(identity))
}

fn schema_shapes() -> (Value, Vec<(&'static str, Value)>) {
    let token =
        json!({"type":"string","pattern":"^[A-Za-z0-9_.:/@-]+$","minLength":1,"maxLength":256});
    let pin = digest_schema();
    let prose = json!({"type":"string","minLength":1,"maxLength":2000,"pattern":r"^[^\u0000-\u001f\u007f]+$"});
    let rules = {
        let mut ids = RULES
            .iter()
            .map(|(id, ..)| format!("architecture.{id}"))
            .collect::<Vec<_>>();
        ids.sort();
        json!({"enum":ids})
    };
    let severity = json!({"enum":["info","warning","error"]});
    let limit_state = state(schema_ref("limit"), &["unknown"]);
    let resolved = shape(
        "architecture-profile-resolved",
        json!({
            "profileRef":schema_ref("reference"),"sourceDigest":pin,"catalogRef":schema_ref("reference"),
            "chain":array(schema_ref("reference"),8,1),"rules":array(schema_ref("selection"),15,15),
        }),
    );
    let defs = json!({
        "reference":object(json!({"id":token,"version":token,"digest":pin})),
        "scope":object(json!({"kind":{"enum":["project","module"]},"id":token})),
        "limit":object(json!({"maximum":{"type":"integer","minimum":0,"maximum":10_000_000},"calibrationRef":token})),
        "selection":object(json!({"id":rules,"enabled":{"type":"boolean"},"severity":severity,"required":{"type":"boolean"},"limit":limit_state})),
        "profile":object(json!({"id":token,"version":{"const":"1"},"extends":state(schema_ref("reference"), &["unknown"]),"rules":array(schema_ref("selection"),256,0)})),
        "assignment":object(json!({"scope":schema_ref("scope"),"profileRef":schema_ref("reference")})),
        "rule":object(json!({
            "id":rules,"revision":{"const":1},"owner":{"const":"lekalo-core"},"producer":token,"measurement":token,
            "coverage":{"enum":["complete","partial","unsupported"]},"mandatory":{"type":"boolean"},
            "blockingBasis":{"enum":["semantic","measured","advisory"]},"severity":severity,"rationale":prose,"alternative":prose,
        })),
        "resolved":resolved,
        "row":object(json!({
            "ruleId":rules,"module":token,"producer":token,"measurement":token,
            "coverage":{"enum":["complete","partial","unsupported","disabled"]},
            "value":state(json!({"type":"integer","minimum":0,"maximum":9_007_199_254_740_991_i64}),&["unknown","unsupported","withheld"]),
            "witnesses":array(token.clone(),10_000,0),"severity":severity,"required":{"type":"boolean"},"limit":limit_state,
            "disposition":{"enum":["disabled","observed","evidence-gap","violation","adopted"]},
            "conditionDigest":pin,"rationale":prose,"alternative":prose,
        })),
        "change":object(json!({
            "scope":token,"ruleId":token,"member":{"enum":["enabled","severity","required","limit","membership","assignments","document"]},
            "strength":{"enum":["weakened","strengthened","incomparable"]},"before":{"type":"string","maxLength":2000},
            "after":{"type":"string","maxLength":2000},
        })),
        "debt":object(json!({
            "ruleId":rules,"module":token,"conditionDigest":pin,"owner":token,"reason":prose,"reviewRef":token,
            "expiresOn":{"type":"string","pattern":r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$"},
        })),
    });
    let properties = [
        json!({"recipe":{"const":"architecture-core/1"},"registryRef":schema_ref("reference"),"rules":array(schema_ref("rule"),15,15)}),
        json!({"catalogRef":schema_ref("reference"),"profiles":array(schema_ref("profile"),256,1),"assignments":array(schema_ref("assignment"),256,0)}),
        resolved["properties"].clone(),
        json!({"documentDigest":pin,"catalogRef":schema_ref("reference"),"profiles":array(schema_ref("resolved"),256,1),"assignments":array(schema_ref("assignment"),256,0)}),
        json!({
            "recipe":{"const":"architecture-core/1"},"scope":schema_ref("scope"),"documentDigest":pin,"modelRef":pin,
            "irRef":pin,"snapshotRef":pin,"profiles":array(schema_ref("resolved"),256,1),"rows":array(schema_ref("row"),10_000,0),
            "baselineRef":state(pin.clone(),&["unknown"]),"assessment":{"enum":["advisory","denied","adopting","enforced-core"]},
        }),
        json!({"baseRef":pin,"candidateRef":pin,"comparable":{"const":true},"changes":array(schema_ref("change"),20_000,0)}),
        json!({"snapshotRef":pin,"baselineRef":pin,"entries":array(schema_ref("debt"),10_000,0)}),
    ];
    (defs, FAMILIES.iter().copied().zip(properties).collect())
}

pub(super) fn artifacts(root: &Path) -> Result<BTreeMap<String, String>> {
    let (registry, registry_schema) = diagnostic_registry(root)?;
    let registry_bytes = pretty(&registry)?;
    let catalog = catalog(sha256(&registry_bytes));
    let catalog_bytes = pretty(&catalog)?;
    let profiles = profiles(&catalog, sha256(&catalog_bytes));
    let mut files = BTreeMap::from([
        (
            format!("contracts/diagnostic-registry.v{VERSION}.json"),
            registry_bytes,
        ),
        (
            format!("contracts/diagnostic-registry.schema.v{VERSION}.json"),
            pretty(&registry_schema)?,
        ),
        (
            format!("contracts/architecture-rule-catalog.v{VERSION}.json"),
            catalog_bytes,
        ),
        (
            format!("contracts/architecture-profile.v{VERSION}.json"),
            pretty(&profiles)?,
        ),
    ]);
    let (defs, shapes) = schema_shapes();
    for (family, properties) in shapes {
        let body = shape(family, properties);
        let mut schema = json!({
            "$schema":DIALECT,"$id":format!("dev.lekalo.{family}-schema@{VERSION}"),
            "title":format!("Lekalo {family} {VERSION}"),
        });
        schema
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        let refs = referenced_defs(&body, &defs)?;
        schema["$defs"] = serde_json::to_value(refs.into_iter().collect::<BTreeMap<_, _>>())?;
        files.insert(
            format!("contracts/{family}.schema.v{VERSION}.json"),
            pretty(&schema)?,
        );
    }
    Ok(files)
}

pub(super) fn generate(root: &Path, check: bool) -> Result<usize> {
    let files = artifacts(root)?;
    for (path, expected) in &files {
        let path = root.join(path);
        if check {
            let committed = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if committed.replace("\r\n", "\n") != *expected {
                return Err(
                    format!("{}: generated architecture profile drift", path.display()).into(),
                );
            }
        } else {
            fs::write(path, expected)?;
        }
    }
    Ok(files.len())
}

type Rule = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const RULES: &[Rule] = &[
    ("explicit-operation-contracts", "unsupported", "contracted/error-contract", "operationContractCoverage", "advisory", "Declare kind-appropriate IO, errors and effects so a change has a visible behavioral boundary. Command output and native exception completeness are unavailable here.", "Author the operation contract and formal error attachment, then attach current native conformance evidence."),
    ("stable-semantic-ids", "complete", "compiled-ir", "declaredSemanticIds", "semantic", "Canonical semantic identities must be unique and resolvable; ordinary compilation and semantic validation remain mandatory. This count does not prove lifetime stability in native code.", "Declare stable semantic IDs and use explicit rename history when an identity changes."),
    ("strict-native-types", "unsupported", "adapter", "nativeTypeCoverage", "advisory", "Native type completeness requires an adapter-qualified inventory, beyond portable Model type declarations.", "Select the target type checker and supply current operation-to-native bindings and typed results."),
    ("immutable-defaults", "unsupported", "adapter", "mutationCoverage", "advisory", "Unclassified native mutation cannot establish immutability by default; a style preference alone must not block.", "Use immutable values where applicable and explicitly declare mutable owners and permitted writes."),
    ("explicit-dependencies", "complete", "compiled-ir", "fanOutModules", "measured", "Declared module imports expose dependencies and permit a calibrated fan-out bound. Native constructor and runtime dependency completeness remain outside this measurement.", "Declare the direct dependency or reduce the witnessed imports while preserving required behavior."),
    ("bounded-context", "complete", "context-budget/0.6.3", "minimumRequiredSemanticTokens", "measured", "The maximum minimum-required semantic token estimate across a module links policy to complete declared closure. It is a structural estimate, not empirical agent comprehension.", "Split the change boundary or reduce declared closure while retaining every required semantic fact."),
    ("single-entrypoint", "unsupported", "adapter", "entrypointCoverage", "advisory", "A single native behavior entrypoint needs exact operation bindings and dispatch coverage. Endpoint declarations alone cannot prove it.", "Bind the operation to one explicit entrypoint and declare any boundary dispatch."),
    ("no-hidden-observers", "unsupported", "adapter/ai-lint", "observerCoverage", "advisory", "Hidden native observer activation needs complete current target evidence; a clean token scan is insufficient.", "Declare observer activation, owners and effects explicitly or use a direct operation path."),
    ("no-service-locator-magic", "unsupported", "adapter/ai-lint", "locatorCoverage", "advisory", "Service locator and magic resolution require adapter-specific evidence and must not be inferred from language-neutral names.", "Pass explicit dependencies and bind dynamic resolution at a documented boundary."),
    ("deterministic-generation", "unsupported", "artifacts", "repeatedGenerationEquality", "semantic", "Determinism requires independent repeated outputs with pinned inputs and generator identity; content ownership alone is insufficient.", "Derive paths from stable IDs and declare nondeterministic inputs, then compare repeated generation receipts."),
    ("explicit-target-bindings", "unsupported", "bindings/adapter", "nativeBindingCoverage", "advisory", "A target name in Model does not establish exact operation-to-native binding or current target authority.", "Attach an explicit confirmed operation binding with current source and adapter pins."),
    ("scenario-linked-behavior", "partial", "compiled-ir/trace", "publicOperationsWithoutScenario", "advisory", "Missing scenario declarations are visible, but covers lists alone do not prove branch coverage or successful native gates.", "Add a scenario for the operation and link the behavior and error cases to current passing gates."),
    ("errors-as-contracts", "unsupported", "error-contract/adapter", "nativeErrorValueCoverage", "advisory", "Formal error declarations cannot prove that native failures return values rather than escape as exceptions.", "Use the existing typed error union and explicit boundary conversion with current native evidence."),
    ("justified-abstractions", "partial", "coupling/0.6.4", "sharedAbstractionRadius", "advisory", "Shared abstraction radius is a structural proxy; it cannot determine whether abstraction is premature and never blocks here.", "Keep a concrete local implementation or record the shared contract, named consumers and reuse rationale."),
    ("tracked-duplication", "unsupported", "coupling/adapter", "replicaTrackingCoverage", "advisory", "Declared replica obligations do not inventory every native source duplicate; full tracking coverage is unavailable here.", "Record semantic replica obligations and synchronization review, or justify independent contracts."),
];
