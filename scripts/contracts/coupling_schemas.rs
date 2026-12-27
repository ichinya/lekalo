use crate::{reference, referenced_defs, save, DIALECT};
use lekalo_contract_gates::Result;
use serde_json::{json, Map, Value};

pub const VERSION: &str = "0.6.4";
const SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const FAMILIES: [&str; 5] = [
    "profile",
    "report",
    "comparison",
    "evidence",
    "change-input",
];
const METRICS: [&str; 18] = [
    "fanInSymbols",
    "fanOutSymbols",
    "fanInModules",
    "fanOutModules",
    "publicContractsAffected",
    "internalSymbolsAffected",
    "semanticSymbolsAffected",
    "modulesAffected",
    "affectedArtifacts",
    "affectedTests",
    "affectedTargets",
    "requiredChecks",
    "crossModuleCycles",
    "sharedMutableResources",
    "transactionSpread",
    "sharedAbstractionRadius",
    "publicTargetExposure",
    "duplicationDivergence",
];

fn object(properties: Value) -> Value {
    let required: Vec<_> = properties.as_object().unwrap().keys().collect();
    json!({"type": "object", "additionalProperties": false, "properties": properties, "required": required})
}

fn bound_string(maximum: usize) -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": maximum})
}

fn token() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 192, "pattern": "^[A-Za-z0-9][A-Za-z0-9._:/#-]*$"})
}

fn array(items: Value, limit: usize) -> Value {
    json!({"type": "array", "items": items, "maxItems": limit, "uniqueItems": true})
}

fn min_array(items: Value, limit: usize, minimum: usize) -> Value {
    let mut list = array(items, limit);
    list["minItems"] = json!(minimum);
    list
}

fn rows(items: Value) -> Value {
    array(items, 50000)
}

fn number(minimum: i64) -> Value {
    json!({"type": "integer", "minimum": minimum, "maximum": SAFE_INTEGER})
}

fn digest() -> Value {
    json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"})
}

fn state(value: Value) -> Value {
    json!({"oneOf": [object(json!({"state": {"const": "known"}, "value": value})),
        object(json!({"state": {"enum": ["unknown", "withheld", "unsupported"]}}))]})
}

fn optional(value: Value) -> Value {
    json!({"oneOf": [object(json!({"state": {"const": "known"}, "value": value})),
        object(json!({"state": {"const": "unknown"}}))]})
}

fn fields(names: &[&str], value: &Value) -> Value {
    Value::Object(
        names
            .iter()
            .map(|name| ((*name).to_owned(), value.clone()))
            .collect::<Map<_, _>>(),
    )
}

fn directory(value: Value, maximum: usize) -> Value {
    json!({"type": "object", "propertyNames": token(), "additionalProperties": value, "maxProperties": maximum})
}

fn contract(family: &str, body: Value) -> Value {
    let mut properties = json!({
        "schemaVersion": {"const": format!("lekalo/coupling-{family}/v{VERSION}")},
        "identity": {"const": format!("dev.lekalo.coupling-{family}@{VERSION}")},
    });
    properties
        .as_object_mut()
        .unwrap()
        .extend(body.as_object().unwrap().clone());
    object(properties)
}

fn profile() -> Value {
    contract(
        "profile",
        json!({
            "profileId": token(), "profileRevision": number(1), "measurement": object(json!({
                "recipe": {"const": "declared-architecture/1"}, "includeObserved": {"type": "boolean"},
            })),
            "project": reference("limits"), "modules": array(object(json!({"module": token(), "thresholds": reference("limits")})), 2000),
            "domainGroups": array(object(json!({"id": token(), "modules": min_array(token(), 2000, 1)})), 2000),
            "centralityDeclarations": array(object(json!({
                "subject": token(), "reason": bound_string(256), "reviewRef": token(),
                "rules": array(json!({"enum": ["coupling.fan-exceeded", "coupling.public-contract-amplification", "coupling.shared-abstraction-radius"]}), 3),
            })), 256),
            "gate": object(json!({
                "mode": {"enum": ["advisory", "strict"]},
                "failOn": array(json!({"enum": ["baseline-regression", "required-incomplete", "threshold-exceeded"]}), 3),
                "baselineReadyRef": optional(digest()),
            })),
        }),
    )
}

fn subject() -> Value {
    object(json!({
        "subject": token(), "module": {"type": "string", "maxLength": 192},
        "measurementBasis": {"enum": ["exact-declared", "owner-conservative", "aggregate-declared"]},
        "metrics": reference("metrics"), "impact": reference("partition"), "possible": rows(token()),
        "lowerBounds": {"type": "object", "additionalProperties": false, "properties": fields(&METRICS, &number(0))},
        "fanIn": rows(token()), "fanOut": rows(token()), "affectedModules": rows(token()), "artifacts": rows(bound_string(1024)),
        "tests": rows(token()), "targets": rows(token()), "checks": rows(token()), "resources": rows(token()),
        "sharedResources": rows(token()), "targetExposure": rows(token()), "replicaObligations": rows(token()),
        "importEdgeKeys": rows(bound_string(1024)), "transactionGroups": rows(token()),
        "transactionScopes": rows(object(json!({"group": token(), "modules": rows(token()), "domainGroups": rows(token()),
            "classified": {"type": "boolean"}}))),
        "witnessRefs": rows(digest()), "gaps": array(token(), 256),
    }))
}

fn report() -> Value {
    let rules = [
        "input-invalid",
        "profile-unsupported",
        "fan-exceeded",
        "public-contract-amplification",
        "cross-module-cycle",
        "shared-mutable-state",
        "change-amplification",
        "transaction-spread",
        "shared-abstraction-radius",
        "public-target-exposure",
        "duplication-divergence",
        "evidence-incomplete",
        "baseline-incomparable",
        "baseline-regression",
        "policy-denied",
    ]
    .map(|rule| format!("coupling.{rule}"));
    contract(
        "report",
        json!({
            "metricVersion": {"const": "coupling-metrics/1"},
            "scope": object(json!({"kind": {"enum": ["symbol", "module", "all", "changed"]}, "selector": token(),
                "roots": array(token(), 2000), "changedInput": optional(digest())})),
            "recipe": {"const": "declared-architecture/1"}, "profile": reference("profile"),
            "provenance": object(json!({"inputs": reference("pins"), "evidence": optional(digest()),
                "profileDigest": digest(), "measurementDigest": digest(), "projectionDigest": digest()})),
            "projection": reference("snapshot"),
            "coverage": object(fields(&["declared", "observed", "artifacts", "tests", "members", "transactions"], &state(token()))),
            "subjects": array(reference("subject"), 2000), "summary": reference("partition"),
            "publicContractCounts": object(fields(&["type", "entity", "operation", "event", "endpoint"], &number(0))),
            "cycles": array(object(json!({"series": {"enum": ["symbols", "modules"]},
                "members": rows(token()), "modules": rows(token()), "edgeKeys": array(bound_string(1024), 1000000)})), 100000),
            "witnesses": rows(reference("witness")),
            "findings": array(object(json!({"rule": {"enum": rules}, "subject": token(), "metric": {"enum": METRICS},
                "detail": token(), "witnessRefs": rows(digest()), "centrality": optional(token())})), 20000),
            "suggestions": array(object(json!({"subject": token(), "action": {"const": "review-consumer-projection-or-boundary-cut"},
                "witnessRefs": min_array(digest(), 50000, 1), "preserve": array(json!({"enum": ["semantic-identity",
                    "public-contract-compatibility", "types-nullability-presence", "policy-errors",
                    "effects-transaction-boundaries", "invariants-ownership"]}), 6), "applied": {"const": false}})), 16),
            "planning": object(json!({"publicContracts": rows(token()), "internalSymbols": rows(token()),
                "resources": rows(token()), "transactionGroups": rows(token()), "requiredChecks": rows(token()),
                "evidenceGaps": array(token(), 256), "contextBudget": state(bound_string(32 * 1024 * 1024)),
                "runtimeConflicts": state(bound_string(32 * 1024 * 1024)), "reviewOverlap": rows(token())})),
            "complete": {"type": "boolean"},
        }),
    )
}

fn comparison() -> Value {
    contract(
        "comparison",
        json!({
            "metricVersion": {"const": "coupling-metrics/1"}, "baselineDigest": digest(),
            "candidateDigest": digest(), "comparable": {"type": "boolean"},
            "rows": array(object(json!({
                "subject": token(), "metric": {"enum": METRICS},
                "state": {"enum": ["added", "removed", "incomparable", "comparable"]}, "base": state(number(0)),
                "candidate": state(number(0)), "absolute": state(number(-SAFE_INTEGER)), "relative": optional(reference("rational")),
                "verdict": {"enum": ["indeterminate", "unchanged-or-allowed", "regression"]},
                "reason": {"enum": ["subject-added", "subject-removed", "measurement-mismatch", "unavailable-evidence",
                    "zero-baseline", "decrease", "none"]},
            })), 20000),
            "regressions": number(0), "reasons": array(token(), 16),
        }),
    )
}

fn evidence() -> Value {
    contract(
        "evidence",
        json!({
            "inputs": reference("pins"), "artifacts": state(reference("attachment")), "trace": state(reference("attachment")),
            "queries": state(reference("attachment")), "transactions": state(reference("attachment")),
            "replicas": array(object(json!({"obligation": token(), "subjects": min_array(token(), 64, 2), "reviewRef": token()})), 256),
        }),
    )
}

fn changed_inputs() -> Value {
    contract(
        "change-input",
        json!({
            "mode": {"enum": ["committed", "index", "worktree", "mixed"]},
            "baseRevision": optional(token()), "candidateRevision": optional(token()),
            "entries": {"type": "array", "minItems": 1, "maxItems": 2000, "items": object(json!({
                "symbolIds": array(token(), 2000),
                "members": array(object(json!({"entity": token(), "field": token(),
                    "change": {"enum": ["removed", "type-narrowed"]}})), 2000),
                "path": bound_string(1024), "fromPath": optional(bound_string(1024)),
                "change": {"enum": ["added", "modified", "deleted", "renamed"]},
                "evidence": {"enum": ["canonical", "verified", "extracted", "stale", "unknown"]},
            }))},
        }),
    )
}

fn definitions() -> Value {
    json!({
        "rational": object(json!({"numerator": number(0), "denominator": number(1)})),
        "limits": object(json!({
            "limits": array(object(json!({"metric": {"enum": METRICS}, "maximum": number(0)})), 18),
            "regressionLimits": array(object(json!({"metric": {"enum": METRICS},
                "absoluteIncrease": number(0), "relativeIncrease": optional(reference("rational"))})), 18),
        })),
        "profile": profile(),
        "pins": object(json!({
            "project": token(), "modelVersion": token(), "sourceRevision": optional(json!({"type": "string",
                "minLength": 1, "maxLength": 64, "pattern": "^(?:[0-9a-f]{40}|[0-9a-f]{64})$"})),
            "modelDigest": optional(digest()), "irDigest": digest(), "semanticDigest": digest(),
            "graphDigest": digest(), "effectDigest": digest(),
        })),
        "partition": object(json!({"publicContracts": rows(token()), "internalSymbols": rows(token()),
            "supportingSymbols": rows(token()), "unclassifiedSymbols": rows(token())})),
        "metrics": object(fields(&METRICS, &state(number(0)))),
        "edge": object(json!({
            "key": bound_string(1024), "from": token(), "to": token(),
            "relation": {"enum": ["references", "accepts", "returns", "reads", "emits", "exposes"]},
            "occurrence": number(0), "role": {"enum": ["entity-field", "value-object-field", "event-payload",
                "command-effect", "effect-entity", "command-input", "query-returns", "query-reads", "endpoint-invokes", "effect-emits"]},
            "confidence": {"const": "canonical"},
        })),
        "witness": object(json!({
            "id": digest(), "root": token(), "subject": token(), "direction": {"enum": ["reverse", "forward", "effects"]},
            "edges": {"type": "array", "items": reference("edge"), "maxItems": 256}, "evidenceRefs": rows(bound_string(1024)),
            "confidence": {"const": "canonical"},
        })),
        "subject": subject(),
        "symbolFact": object(json!({
            "module": {"type": "string", "maxLength": 192}, "class": {"enum": ["public", "internal", "supporting", "unclassified"]},
            "targetSpecific": {"type": "boolean"}, "effectOperation": {"enum": ["none", "create", "update", "delete"]},
        })),
        "snapshot": object(json!({"symbols": directory(reference("symbolFact"), 100000),
            "edges": array(reference("edge"), 1000000), "fields": directory(directory(array(token(), 1), 10000), 100000)})),
        "report": report(),
        "comparison": comparison(),
        "attachment": object(json!({"digest": digest(), "bytes": bound_string(16 * 1024 * 1024)})),
        "evidence": evidence(),
        "change-input": changed_inputs(),
    })
}

pub fn generate(check: bool) -> Result<Value> {
    let definitions = definitions();
    for family in FAMILIES {
        let path = format!("coupling-{family}.schema.v{VERSION}.json");
        let entry = reference(family);
        let schema = json!({
            "$schema": DIALECT,
            "$id": format!("https://lekalo.dev/contracts/{path}"),
            "title": format!("Coupling {family} {VERSION}"),
            "$ref": entry["$ref"],
            "$defs": referenced_defs(&entry, &definitions)?,
        });
        save(&format!("contracts/{path}"), &schema, check)?;
    }
    Ok(json!({"ok": true, "families": FAMILIES.len(), "version": VERSION}))
}
