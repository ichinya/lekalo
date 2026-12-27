use crate::{files, golden_publication, logical};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, sha256, unique_json, Result,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const FIXTURES: &str = "tests/fixtures/task-external-links";
const PROJECT: &str = "tests/fixtures/task-external-links/project";
const BASE: &str = "contracts/integration.json";
const PAIR: &str = "impact/provider-change-pair.json";
const OWNERS: &[&str] = &["transaction-concurrency", "extended-effects"];
const IR_IDENTITY: &str = "dev.lekalo.ir@0.8.0";
const VERSION: &str = "0.8.0";
const REVISION_MEMBERS: &[&str] = &[
    "schemaVersion",
    "identity",
    "projectId",
    "modelRef",
    "irRef",
    "ownerContractPins",
    "entities",
    "relations",
    "uniqueConstraints",
    "providerContracts",
    "linkCapabilityRequirements",
    "fieldPolicies",
    "actionPolicies",
    "operationBindings",
    "deliveryRules",
    "contributions",
];
const OUTBOX_STATES: &[&str] = &[
    "pending",
    "leased",
    "accepted_pending_ack",
    "delivered",
    "retry_wait",
    "conflicted",
    "cancelled",
    "dead_letter",
    "unknown_delivery",
];

fn parse(path: &str, bytes: &[u8]) -> Result<Value> {
    unique_json::parse(std::str::from_utf8(bytes)?)
        .map_err(|error| format!("{path}: {error}").into())
}

fn canonical_digest(mut value: Value) -> String {
    value.sort_all_objects();
    sha256(value.to_string())
}

fn revision(document: &Value) -> Option<String> {
    let owned = REVISION_MEMBERS
        .iter()
        .map(|&member| Some((member.to_owned(), document.get(member)?.clone())))
        .collect::<Option<Map<String, Value>>>()?;
    Some(canonical_digest(Value::Object(owned)))
}

fn owned_family(pin: &Value) -> Option<&str> {
    pin["family"]
        .as_str()
        .filter(|family| OWNERS.contains(family))
}

fn cli(binary: &Path, root: &Path, args: &[&str]) -> Result<Value> {
    let output = capture_for(
        Command::new(binary)
            .current_dir(root)
            .args(["--no-cache", "--json"])
            .args(args),
        1024 * 1024,
        Duration::from_secs(120),
    )?;
    check_status(&output, args, 0)?;
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn source_pins(family: &str, digest: &str) -> Value {
    json!({
        "schemaVersion": format!("lekalo/{family}/v{VERSION}"),
        "identity": format!("dev.lekalo.{family}@{VERSION}"),
        "projectId": "tasklinks",
        "modelRef": { "modelVersion": VERSION, "digest": digest },
        "irRef": { "identity": IR_IDENTITY, "digest": digest },
        "effectGraphRef": { "identity": "dev.lekalo.effects@0.8.0", "digest": digest }
    })
}

fn transaction(digest: &str, effects: &Value) -> Result<Value> {
    let requirements = [
        "transaction.atomic_group",
        "transaction.rollback",
        "isolation.serializable",
        "idempotency.durable_key",
        "idempotency.replay",
    ];
    let refs: Vec<_> = (0..requirements.len())
        .map(|index| format!("tasklinks.req/transaction-{index}"))
        .collect();
    let capabilities: Vec<_> = requirements
        .iter()
        .zip(&refs)
        .map(|(capability, id)| {
            json!({
                "capability": capability, "minimum": "full",
                "reason": "The local Task/decision/outbox/audit commit is indivisible and durable.",
                "requirementId": id
            })
        })
        .collect();
    let effect_refs = effects["edges"]
        .as_array()
        .ok_or("Missing live effect edges")?
        .iter()
        .map(|edge| {
            let tokens = [
                &edge["operation"],
                &edge["kind"],
                &edge["resource"]["id"],
                &edge["effect"],
            ]
            .map(|value| value.as_str().ok_or("Missing effect identity"));
            let [operation, kind, resource, effect] = tokens;
            let order = edge["occurrence"]
                .as_u64()
                .ok_or("Missing effect occurrence")?;
            Ok::<_, Box<dyn std::error::Error>>(format!(
                "{}|{}|{}|{}|{order}",
                operation?, kind?, resource?, effect?
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut document = source_pins("transaction-concurrency", digest);
    document["capabilityRequirements"] = json!(capabilities);
    document["operations"] = json!([{
        "operationRef": "operation:tasklinks.request_action",
        "operationVersion": VERSION,
        "transaction": "required",
        "isolationRequirement": "serializable",
        "atomicEffectGroups": [{
            "groupId": "tasklinks/tx-intent-local", "scope": "local",
            "atomicity": "all_or_nothing", "failurePolicy": "abort",
            "commitBoundary": "before_external_effects", "effectRefs": effect_refs
        }],
        "preconditions": [], "failureBoundaries": [], "capabilityRequirements": refs,
        "idempotency": {
            "mode": "key_required", "keyRef": "intent_id", "scope": "tasklinks.resource/intent",
            "record": "durable", "duplicate": "replay_result", "sameKeyDifferentRequest": "conflict"
        },
        "retry": { "condition": "idempotency_key", "phases": ["before_commit","after_commit_unknown"], "safety": "conditional" }
    }]);
    document["invariants"] = json!([]);
    document["concurrencyCases"] = json!([]);
    Ok(document)
}

fn extended(mut document: Value, digest: &str, ir: &Value) -> Result<Value> {
    let definition = |suffix: &str| {
        let id = format!("tasklinks.{suffix}");
        ir["definitions"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == id))
            .map(|row| canonical_digest(row.clone()))
            .ok_or_else(|| format!("Missing IR definition {id}"))
    };
    document
        .as_object_mut()
        .ok_or("Missing Extended Effects object")?
        .extend(
            source_pins("extended-effects", digest)
                .as_object()
                .unwrap()
                .clone(),
        );
    let mut primary = document["calls"][0].clone();
    primary["contributions"]["graph"] = json!(true);
    primary["effectRef"] = json!(
        "operation:tasklinks.dispatch_outbox|external-call|tasklinks.provider/github-issues|#0|0"
    );
    primary["requestDigest"] = json!(definition("primary_request")?);
    primary["responseDigest"] = json!(definition("primary_response")?);
    let mut secondary = primary.clone();
    secondary["contractRef"] = json!("tasklinks.call/secondary-write");
    secondary["effectRef"] = json!(
        "operation:tasklinks.dispatch_outbox|external-call|tasklinks.provider/mock-secondary|#1|1"
    );
    secondary["requestDigest"] = json!(definition("secondary_request")?);
    secondary["responseDigest"] = json!(definition("secondary_response")?);

    let partial = &mut document["partialFailureCases"][0];
    partial["scenarioRef"]["irDigest"] = json!(definition("scenario.partial_delivery")?);
    partial["steps"] = json!([
        { "stepId": "s_primary", "contractRef": primary["contractRef"], "fault": "none" },
        { "stepId": "s_secondary", "contractRef": secondary["contractRef"], "fault": "timeout" }
    ]);
    partial["expectedOutcomes"] = json!([
        { "contractRef": primary["contractRef"], "outcome": "success" },
        { "contractRef": secondary["contractRef"], "outcome": "error" }
    ]);
    partial["schedule"] = json!([
        { "nodeId": "n_primary", "kind": "invoke", "stepId": "s_primary", "joins": [] },
        { "nodeId": "n_secondary", "kind": "invoke", "stepId": "s_secondary", "joins": ["n_primary"] },
        { "nodeId": "n_eval", "kind": "barrier", "joins": ["n_primary", "n_secondary"] }
    ]);
    document["calls"] = json!([primary, secondary]);
    let job = &mut document["jobs"][0];
    job["contributions"]["graph"] = json!(true);
    job["effectRef"] =
        json!("operation:tasklinks.dispatch_outbox|enqueue-job|tasklinks.queue/outbox|#2|2");
    job["payloadDigest"] = json!(definition("outbox_item")?);
    let event = &mut document["events"][0];
    event["contributions"]["graph"] = json!(true);
    event["effectRef"] =
        json!("operation:tasklinks.ack_delivery|emit-event|tasklinks.delivery_recorded|#3|3");
    event["schemaDigest"] = json!(definition("delivery_recorded")?);
    Ok(document)
}

fn providers(document: &mut Value) {
    // Migrate the old free-symbol wire refs to declared Model definitions.
    if let Some(contracts) = document["providerContracts"].as_array_mut() {
        for contract in contracts {
            for member in ["requestSchemaRef", "responseSchemaRef", "errorSchemaRef"] {
                let renamed = contract[member]
                    .as_str()
                    .and_then(|value| value.strip_prefix("tasklinks.provider."));
                if let Some(name) = renamed.filter(|name| {
                    let Some((provider, kind)) = name.split_once('_') else {
                        return false;
                    };
                    matches!(provider, "primary" | "secondary")
                        && matches!(kind, "request" | "response" | "error")
                }) {
                    contract[member] = json!(format!("tasklinks.{name}"));
                }
            }
        }
    }
}

fn derived_pins(document: &mut Value, path: &str, base: &Value, digest: &str) {
    let schema = document["schemaVersion"].as_str().unwrap_or("");
    if path == "contracts/detected-effects.json" {
        document["sourceRevision"] = json!(digest);
        let mut payload = document.clone();
        payload.as_object_mut().unwrap().remove("evidenceDigest");
        document["evidenceDigest"] = json!(canonical_digest(payload));
    } else if schema.starts_with("lekalo/task-links-integration/") {
        if let Some(delivery) = document["deliveryRules"].as_object_mut() {
            delivery.insert("outboxStates".into(), json!(OUTBOX_STATES));
        }
        if let Some(pins) = document["ownerContractPins"].as_array_mut() {
            let accepted = base["ownerContractPins"].as_array().unwrap();
            for pin in pins {
                if let Some(owner) = owned_family(pin).and_then(|family| {
                    accepted
                        .iter()
                        .find(|predecessor| predecessor["family"] == family)
                }) {
                    pin["identity"] = owner["identity"].clone();
                    if path != "invalid/pin-owner-pin-stale.json" {
                        pin["digest"] = owner["digest"].clone();
                    }
                }
            }
        }
        // Keep intentional stale pins in the mutation fixtures.
        let stale = path == "invalid/pin-ir-digest-stale.json";
        if document["irRef"].is_object() {
            document["irRef"]["identity"] = json!(IR_IDENTITY);
            if !stale {
                document["irRef"]["digest"] = json!(digest);
            }
        }
        if document["modelRef"].is_object() {
            document["modelRef"]["schemaVersion"] = json!(VERSION);
            if !stale {
                document["modelRef"]["irDigest"] = json!(digest);
            }
        }
        providers(document);
        if let Some(revision) = revision(document) {
            document["attachmentRevision"] = json!(revision);
        }
    } else if schema.starts_with("lekalo/task-links-evidence/") {
        if path != "invalid/evidence-stale.json" {
            document["attachmentRevision"] = base["attachmentRevision"].clone();
        }
        if document["modelRef"].is_object() {
            document["modelRef"]["irDigest"] = json!(digest);
            document["modelRef"]["schemaVersion"] = json!(VERSION);
        }
    }
}

pub fn generate(root: &Path) -> Result<Value> {
    let fixture = root.join(FIXTURES);
    let binary = checkout_binary()?;
    if !binary.is_file() {
        return Err("build first (cargo build --workspace --locked); the IR pins require the live compilation".into());
    }
    let mut inputs = BTreeMap::new();
    let mut ordered_paths = Vec::new();
    for file in files(&fixture)? {
        if file.extension().is_some_and(|ext| ext == "json")
            && file.file_name().is_none_or(|name| name != "expect.json")
        {
            let path = logical(&fixture, &file)?;
            inputs.insert(path.clone(), fs::read(file)?);
            ordered_paths.push(path);
        }
    }
    let input = |path: &str| {
        let bytes = inputs
            .get(path)
            .ok_or_else(|| format!("Missing fixture {path}"))?;
        parse(path, bytes)
    };
    let ir = cli(&binary, root, &["load", "--project", PROJECT, "--ir"])?
        .get("ir")
        .cloned()
        .ok_or("Missing live compilation IR")?;
    let digest = canonical_digest(ir.clone());
    let effects = cli(
        &binary,
        root,
        &[
            "effects",
            "show",
            "tasklinks.request_action",
            "--project",
            PROJECT,
        ],
    )?;
    let mut base = input(BASE)?;
    base["deliveryRules"]["outboxStates"] = json!(OUTBOX_STATES);
    base["irRef"]["digest"] = json!(digest);
    base["irRef"]["identity"] = json!(IR_IDENTITY);
    base["modelRef"]["irDigest"] = json!(digest);
    base["modelRef"]["schemaVersion"] = json!(VERSION);
    let pins = base["ownerContractPins"]
        .as_array_mut()
        .ok_or("Missing owner contract pins")?;
    for pin in pins {
        if let Some(family) = owned_family(pin) {
            let version = format!("dev.lekalo.{family}@{VERSION}");
            let digest = sha256(fs::read(
                root.join(format!("contracts/{family}.schema.v{VERSION}.json")),
            )?);
            pin["identity"] = json!(version);
            pin["digest"] = json!(digest);
        }
    }
    let base_revision = revision(&base).ok_or("Incomplete base attachment revision members")?;
    base["attachmentRevision"] = json!(base_revision);
    let mut pair = input(PAIR)?;
    let mut changed = base.clone();
    for contract in changed["providerContracts"]
        .as_array_mut()
        .ok_or("Missing provider contracts")?
    {
        if contract["contractId"] == pair["changed"]["contractId"] {
            contract["upstreamPin"] = pair["changed"]["upstreamPin"].clone();
        }
    }
    let changed_revision =
        revision(&changed).ok_or("Incomplete changed attachment revision members")?;
    pair["baseRevisionToken"] = json!(base_revision);
    pair["changedRevision"] = json!(changed_revision);

    let extended_path = "contracts/extended-effects.json";
    let mut staged = Vec::new();
    let mut stage = |path: &str, document: &Value| -> Result<()> {
        let bytes = (serde_json::to_string_pretty(document)? + "\n").into_bytes();
        let before = inputs.get(path).cloned();
        let path = fixture.join(path);
        if before.as_deref() != Some(&bytes) {
            staged.push(golden_publication::StagedWrite::new(path, &bytes, before)?);
        }
        Ok(())
    };
    stage(
        "contracts/transaction-concurrency.json",
        &transaction(&digest, &effects["effects"])?,
    )?;
    stage(
        extended_path,
        &extended(input(extended_path)?, &digest, &ir)?,
    )?;

    let mut written = Vec::new();
    for path in ordered_paths {
        if [
            BASE,
            PAIR,
            extended_path,
            "contracts/transaction-concurrency.json",
        ]
        .contains(&path.as_str())
        {
            continue;
        }
        let document = input(&path)?;
        let mut updated = document.clone();
        derived_pins(&mut updated, &path, &base, &digest);
        if updated != document {
            stage(&path, &updated)?;
            written.push(path);
        }
    }
    stage(BASE, &base)?;
    stage(PAIR, &pair)?;
    written.extend([BASE.into(), PAIR.into()]);
    golden_publication::publish(staged)?;
    Ok(json!({
        "ok": true, "regenerated": written.len(), "irDigest": digest,
        "baseRevision": base_revision, "changedRevision": changed_revision, "files": written,
    }))
}
