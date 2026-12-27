use crate::{object, read, reference, save, strings, DIALECT};
use lekalo_contract_gates::Result;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub const BASE: &str = "0.6.4";
const SUCCESSOR: &str = "1.1.0";
const SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub const FAMILIES: [&str; 5] = ["baseline", "task", "campaign", "arm", "result"];
pub const METRICS: [&str; 25] = [
    "filesRead",
    "filesChanged",
    "unrelatedFiles",
    "unrelatedAddedLoc",
    "unrelatedDeletedLoc",
    "toolCalls",
    "retryCount",
    "replanCount",
    "fixCycles",
    "escapedRegressions",
    "durationMs",
    "humanInterventions",
    "humanDurationMs",
    "capsuleBytes",
    "capsuleEstimatedTokens",
    "includedFacts",
    "candidateFacts",
    "requiredFacts",
    "includedRequiredFacts",
    "inputTokens",
    "outputTokens",
    "reasoningTokens",
    "cachedInputTokens",
    "totalTokens",
    "costMicros",
];
const RECIPE: [&str; 2] = ["framework-lift-metrics-1", "framework-lift-agent-window-1"];

fn path(family: &str, version: &str) -> String {
    format!("contracts/framework-lift-{family}.schema.v{version}.json")
}

fn array(items: Value, maximum: usize, minimum: usize) -> Value {
    json!({"type": "array", "items": items, "minItems": minimum, "maxItems": maximum, "uniqueItems": true})
}

fn digest() -> Value {
    json!({"type": "string", "pattern": "^sha256:[0-9a-f]{64}$"})
}

fn id() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 96, "pattern": "^[a-z][a-z0-9-]*$"})
}

fn count(minimum: u64) -> Value {
    json!({"type": "integer", "minimum": minimum, "maximum": SAFE_INTEGER})
}

fn unavailable() -> Value {
    object(json!({"state": {"enum": ["unknown", "withheld", "unsupported"]}}))
}

fn state(value: Value) -> Value {
    json!({"oneOf": [object(json!({"state": {"const": "known"}, "value": value})), unavailable()]})
}

fn definitions() -> Value {
    let metric_properties: Map<_, _> = METRICS
        .into_iter()
        .map(|name| (name.to_owned(), state(count(0))))
        .collect();
    json!({
        "pilot": {"enum": ["greenfield-contracted", "brownfield-observed"]},
        "arm": {"enum": ["A", "B"]},
        "origin": {"enum": ["recorded-simulation", "recorded-external"]},
        "ref": object(json!({"id": id(), "digest": digest()})),
        "component": object(json!({"id": id(), "revision": id(), "digest": digest()})),
        "file": object(json!({"path": {"type": "string", "minLength": 1, "maxLength": 192,
            "pattern": "^[a-zA-Z0-9][a-zA-Z0-9._/-]*$"}, "digest": digest()})),
        "limits": object(json!({
            "maxTokens": count(1), "maxToolCalls": count(1), "deadlineMs": count(1),
            "maxFixCycles": count(0), "maxProviderRetries": count(0),
        })),
        "profile": object(json!({
            "executor": reference("component"), "provider": reference("component"), "model": reference("component"),
            "harness": reference("component"), "runtime": reference("component"),
            "sampling": object(json!({"temperatureMicros": count(0), "topPMicros": count(0), "reasoning": id(),
                "seed": state(count(0)), "maxOutputTokens": count(1)})),
            "network": {"enum": ["local-only", "public-synthetic"]}, "telemetry": {"const": "disabled"},
            "architectureProfile": state(reference("ref")),
            "pricing": object(json!({"digest": digest(), "currency": {"type": "string", "pattern": "^[A-Z]{3}$"},
                "basis": {"enum": ["reported", "estimated"]}})),
            "limits": reference("limits"), "measurementRecipe": {"const": RECIPE[0]},
        })),
        "slot": object(json!({"pairId": id(), "arm": reference("arm"), "repetition": count(1)})),
        "assertion": object(json!({"id": id(), "outcome": {"enum": ["pass", "fail", "unsupported", "infrastructure"]},
            "candidateDigest": digest(), "oracleDigest": digest(), "receiptDigest": digest()})),
        "failure": object(json!({"stage": {"enum": ["agent", "tool", "verifier", "provider", "setup", "custody"]},
            "class": {"enum": ["task", "provider", "infrastructure", "unsupported", "custody-security", "interrupted"]},
            "reason": id(), "evidenceDigest": digest()})),
        "event": object(json!({"sequence": count(0),
            "kind": {"enum": ["submit", "fix", "replan", "provider-attempt", "tool-call", "read", "human"]},
            "tool": {"enum": ["none", "native", "lekalo", "read", "search"]}, "evidenceDigest": digest()})),
        "metrics": object(Value::Object(metric_properties)),
        "source": object(json!({"metric": {"enum": METRICS}, "component": reference("component"), "evidenceDigest": digest()})),
        "row": object(json!({"slot": reference("slot"), "attempt": count(0), "armDigest": state(digest()),
            "origin": state(reference("origin")), "status": {"enum": ["success", "task", "provider", "infrastructure",
                "unsupported", "custody-security", "interrupted", "not-started"]}, "verifiedSuccess": {"type": "boolean"},
            "firstPassSuccess": {"type": "boolean"}, "metrics": reference("metrics")})),
        "ratio": object(json!({"numerator": count(0), "denominator": count(1)})),
        "interval": object(json!({"method": {"const": "wilson-95"}, "unit": {"const": "parts-per-million"},
            "lower": {"type": "integer", "minimum": 0, "maximum": 1000000},
            "upper": {"type": "integer", "minimum": 0, "maximum": 1000000}})),
        "lift": object(json!({"numerator": {"type": "integer", "minimum": -12800, "maximum": 12800},
            "denominator": {"type": "integer", "minimum": 2, "maximum": 128}})),
        "summary": object(json!({"arm": reference("arm"), "scheduled": count(0), "started": count(0), "attempts": count(0),
            "successes": count(0), "firstPassSuccesses": count(0), "costKnownRuns": count(0), "totalCostMicros": state(count(0)),
            "costPerSuccess": object(json!({"state": {"enum": ["known", "unknown"]},
                "reason": {"enum": ["complete", "no-success", "cost-incomplete"]}, "value": state(reference("ratio"))})),
            "successRate": reference("ratio"), "successInterval": reference("interval")})),
    })
}

fn approval() -> Value {
    object(json!({"contentDigest": digest(), "role": id(), "revision": count(1)}))
}

fn family_properties(family: &str) -> Value {
    const ANALYSIS: &str = "intent-to-run-wilson-95-paired-counts-1";
    match family {
        "baseline" => json!({
            "baselineId": id(), "pilot": reference("pilot"), "revision": {"type": "string", "pattern": "^[0-9a-f]{40}$"},
            "files": array(reference("file"), 256, 1), "dataSeedDigest": digest(), "semanticBundleDigest": digest(),
            "oracleDigest": digest(), "approval": approval(),
        }),
        "task" => json!({
            "taskId": id(), "taskVersion": count(1), "taskClass": {"enum": ["priority", "status-transition",
                "command-event", "authorization", "relation-many", "idempotency-concurrency", "service-extraction"]},
            "pilot": reference("pilot"), "baselineRef": reference("ref"), "requestDigest": digest(), "oracleDigest": digest(),
            "requiredAssertions": array(id(), 256, 1), "regressionAssertions": array(id(), 256, 1),
            "holdoutAssertions": array(id(), 256, 1), "limits": reference("limits"),
        }),
        "campaign" => json!({
            "campaignId": id(), "taskRef": reference("ref"), "baselineRef": reference("ref"), "profile": reference("profile"),
            "slots": array(reference("slot"), 256, 4), "randomizationSeed": count(0), "analysis": {"const": ANALYSIS},
            "approval": approval(),
        }),
        "arm" => json!({
            "runId": id(), "campaignRef": reference("ref"), "taskRef": reference("ref"), "baselineRef": reference("ref"),
            "slot": reference("slot"), "attempt": count(0), "origin": reference("origin"), "profileDigest": digest(),
            "applicationDigest": digest(), "policy": object(json!({"lekalo": {"type": "boolean"},
                "semanticExposure": {"type": "boolean"}, "network": {"enum": ["local-only", "public-synthetic"]}})),
            "candidateDigest": digest(), "coverage": {"enum": ["complete", "incomplete", "unknown"]},
            "assertions": array(reference("assertion"), 768, 0), "failures": array(reference("failure"), 32, 0),
            "events": array(reference("event"), 4096, 0), "metrics": reference("metrics"),
            "measurementSources": array(reference("source"), METRICS.len(), 0), "optionalJudge": state(count(0)),
        }),
        "result" => json!({
            "campaignRef": reference("ref"), "taskRef": reference("ref"), "baselineRef": reference("ref"),
            "profileDigest": digest(), "evidenceStatus": {"enum": ["recorded-simulation", "recorded-unverified"]},
            "exportDisposition": {"const": "local-private"}, "consumerRole": {"const": "consumer-repository"},
            "consumerAlias": id(), "pilot": reference("pilot"), "analysis": {"const": ANALYSIS},
            "rows": array(reference("row"), 1024, 0), "summaries": array(reference("summary"), 2, 2),
            "paired": object(json!({"bothSuccess": count(0), "aOnly": count(0), "bOnly": count(0),
                "neither": count(0), "incomplete": count(0)})),
            "liftPercentagePoints": reference("lift"), "uncertainty": object(json!({"method": {"const": "attrition-bounds"},
                "minimumLift": reference("lift"), "maximumLift": reference("lift")})),
            "claim": {"const": "tested-task-profile-only"},
        }),
        _ => unreachable!("unknown framework lift family"),
    }
}

fn used_defs<'a>(shape: &'a Value, defs: &'a Value, used: &mut BTreeSet<&'a str>) {
    match shape {
        Value::Array(values) => values.iter().for_each(|item| used_defs(item, defs, used)),
        Value::Object(object) => {
            if let Some(name) = object
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|path| path.strip_prefix("#/$defs/"))
            {
                if used.insert(name) {
                    used_defs(&defs[name], defs, used);
                }
            }
            for value in object.values() {
                used_defs(value, defs, used);
            }
        }
        _ => {}
    }
}

pub fn base(check: bool) -> Result<()> {
    let defs = definitions();
    for family in FAMILIES {
        let mut properties = json!({
            "schemaVersion": {"const": format!("lekalo/framework-lift-{family}/v{BASE}")},
            "identity": {"const": format!("dev.lekalo.framework-lift-{family}@{BASE}")},
        });
        let mut fields = family_properties(family);
        properties
            .as_object_mut()
            .unwrap()
            .extend(std::mem::take(fields.as_object_mut().unwrap()));
        let shape = object(properties);
        let mut used = BTreeSet::new();
        used_defs(&shape, &defs, &mut used);
        let definitions: Map<_, _> = used
            .into_iter()
            .map(|name| (name.to_owned(), defs[name].clone()))
            .collect();
        let mut schema = json!({
            "$schema": DIALECT,
            "$id": format!("dev.lekalo.framework-lift-{family}-schema@{BASE}"),
            "description": "Closed local-only recorded evaluation evidence. Simulation is never live agent evidence.",
        });
        schema
            .as_object_mut()
            .unwrap()
            .extend(shape.as_object().unwrap().clone());
        schema["$defs"] = Value::Object(definitions);
        save(&path(family, BASE), &schema, check)?;
    }
    Ok(())
}

fn require(schema: &mut Value, names: &[&str]) {
    schema["required"]
        .as_array_mut()
        .expect("required properties")
        .extend(names.iter().map(|name| json!(name)));
}

fn successor_profile(profile: &mut Value) {
    for name in ["temperatureMicros", "topPMicros", "maxOutputTokens"] {
        let field = &mut profile["properties"]["sampling"]["properties"][name];
        *field = json!({"oneOf": [field, unavailable()]});
    }
    let properties = &mut profile["properties"];
    properties["pricing"] = json!({"oneOf": [properties["pricing"], unavailable()]});
    properties["serverModelRevision"] = state(id());
    properties["telemetry"] = json!({"enum": ["disabled", "unknown"]});
    properties["measurementRecipe"] = json!({"enum": RECIPE});
    require(profile, &["serverModelRevision"]);
}

pub fn successor(check: bool) -> Result<Value> {
    let provenance = json!({"oneOf": [
        object(json!({"kind": {"const": "preregistered"}, "evidenceDigest": digest()})),
        object(json!({"kind": {"const": "post-run-import"}, "sourceCampaignDigest": digest(),
            "archiveManifestDigest": digest(), "translator": reference("component")})),
    ]});
    let mut campaign: Option<Value> = None;
    for family in FAMILIES {
        let mut schema = read(&path(family, BASE))?;
        strings(&mut schema, &|text| {
            text.contains(BASE).then(|| text.replace(BASE, SUCCESSOR))
        });
        schema["description"] = json!("Closed local-only recorded evaluation successor. Unknown policy and post-run import provenance do not authenticate execution.");
        let defs = &mut schema["$defs"];
        if let Some(pilot) = defs.get_mut("pilot") {
            pilot["enum"]
                .as_array_mut()
                .unwrap()
                .push(json!("public-synthetic-observed"));
        }
        if let Some(file) = defs.get_mut("file") {
            file["properties"]["path"]["pattern"] = json!("^[a-zA-Z0-9.][a-zA-Z0-9._/-]*$");
        }
        if let Some(limits) = defs.get_mut("limits") {
            for field in limits["properties"].as_object_mut().unwrap().values_mut() {
                *field = json!({"oneOf": [field, object(json!({"state": {"enum": ["unbounded", "unknown"]}}))]});
            }
        }
        if let Some(profile) = defs.get_mut("profile") {
            successor_profile(profile);
        }
        if let Some(metrics) = defs.get_mut("metrics") {
            let extended = ["sourceFilesReadLowerBound", "sourceMarkerBytes"];
            for name in extended {
                metrics["properties"][name] = metrics["properties"]["filesRead"].clone();
            }
            require(metrics, &extended);
            if let Some(source) = defs.get_mut("source") {
                source["properties"]["metric"]["enum"]
                    .as_array_mut()
                    .unwrap()
                    .extend(extended.map(|name| json!(name)));
            }
            if let Some(sources) = schema["properties"].get_mut("measurementSources") {
                sources["maxItems"] = json!(27);
            }
        }

        match family {
            "baseline" => {
                let revision = &mut schema["properties"]["revision"];
                *revision =
                    json!({"oneOf": [revision, object(json!({"state": {"const": "unknown"}}))]});
            }
            "campaign" => {
                schema["properties"]["provenance"] = provenance.clone();
                require(&mut schema, &["provenance"]);
                let seed = &mut schema["properties"]["randomizationSeed"];
                *seed = json!({"oneOf": [seed, unavailable()]});
                campaign = Some(schema.clone());
            }
            "result" => {
                // Reports carry the same policy needed to interpret cost and import status.
                let campaign = campaign.as_ref().expect("campaign precedes result");
                for name in ["component", "profile", "limits"] {
                    schema["$defs"][name] = campaign["$defs"][name].clone();
                }
                schema["properties"]["profile"] = reference("profile");
                require(&mut schema, &["profile"]);
                let properties = &mut schema["properties"];
                properties["campaignProvenance"] = provenance.clone();
                properties["measurementRecipe"] = json!({"enum": RECIPE});
                properties["pricing"] =
                    campaign["$defs"]["profile"]["properties"]["pricing"].clone();
                properties["profileCompleteness"] = json!({"enum": ["complete", "partial"]});
                require(
                    &mut schema,
                    &[
                        "campaignProvenance",
                        "measurementRecipe",
                        "pricing",
                        "profileCompleteness",
                    ],
                );
            }
            _ => {}
        }
        save(&path(family, SUCCESSOR), &schema, check)?;
    }
    Ok(json!({"ok": true, "families": FAMILIES.len(), "version": SUCCESSOR, "check": check}))
}
