use super::archive::{fresh_output, hex, raw_sha, write_new, Archive};
use super::canonical::digest;
use super::public_result::{array, build, count, require, text};
use lekalo_contract_gates::Result;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

const METRICS: &[&str] = &[
    "input",
    "output",
    "total",
    "cachedInput",
    "uncachedInput",
    "agentDurationMs",
    "sourceFilesLowerBound",
];
const VERIFIED_METRICS: &[(&str, &str)] = &[
    ("inputTokens", "input"),
    ("outputTokens", "output"),
    ("totalTokens", "total"),
    ("cachedInputTokens", "cachedInput"),
    ("durationMs", "agentDurationMs"),
    ("sourceFilesReadLowerBound", "sourceFilesLowerBound"),
];
const RECIPE_1: &str = include_str!("../../research/public-fixture-research.recipe.v1.json");
const RECIPE_2: &str = include_str!("../../research/public-fixture-research.recipe.v2.json");
const SPEC: &str = include_str!("report-spec.json");
static PREREGISTRATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://github\.com/ichinya/lekalo/issues/167#issuecomment-[0-9]+$").unwrap()
});
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^@@semantic-content ([^\r\n]+)\r?\n").unwrap());

fn recipe(version: &str) -> Result<&'static str> {
    match version {
        "1" => Ok(RECIPE_1),
        "2" => Ok(RECIPE_2),
        _ => Err("unsupported research recipe version".into()),
    }
}

fn allowed<'a>(recipe: &'a Value, original_pin: &str, admission_pin: &str) -> Result<&'a Value> {
    array(recipe, "campaigns")?
        .iter()
        .find(|campaign| {
            campaign["originalManifestSha256"] == original_pin
                && campaign["admissionManifestSha256"] == admission_pin
        })
        .ok_or_else(|| "campaign is not in the reviewed public-fixture allowlist".into())
}

fn rational(numerator: i64, denominator: u64) -> Value {
    if denominator == 0 {
        return json!({"state": "unknown"});
    }
    let (mut left, mut right) = (numerator.unsigned_abs(), denominator);
    while right != 0 {
        (left, right) = (right, left % right);
    }
    json!({
        "state": "known",
        "numerator": (numerator / left as i64).to_string(),
        "denominator": (denominator / left).to_string(),
    })
}

fn pairs<'a>(
    group: impl Iterator<Item = &'a Value>,
) -> Result<BTreeMap<u64, [Option<&'a Value>; 2]>> {
    let mut pairs = BTreeMap::<_, [Option<&Value>; 2]>::new();
    for row in group {
        let arm = match text(row, "arm")? {
            "A" => 0,
            "B" => 1,
            _ => return Err("unknown study arm".into()),
        };
        let pair = pairs.entry(count(&row["repetition"])?).or_default();
        require(
            pair[arm].replace(row).is_none(),
            format!(
                "one scheduled {} required",
                row["arm"].as_str().unwrap_or_default()
            ),
        )?;
    }
    Ok(pairs)
}

fn paired_statistics(rows: &[Value], profiles: &[Value]) -> Result<Value> {
    let mut results = Vec::new();
    let mut used = 0;
    for profile in profiles {
        let id = text(profile, "id")?;
        let pairs = pairs(rows.iter().filter(|row| row["profile"] == id))?;
        let group = pairs
            .iter()
            .map(|(repetition, pair)| {
                let a = pair[0].ok_or("one scheduled A required")?;
                let b = pair[1].ok_or("one scheduled B required")?;
                require(
                    a["state"] == "attempted" && b["state"] == "attempted",
                    "unattempted pair requires a future recipe",
                )?;
                Ok((*repetition, a, b))
            })
            .collect::<Result<Vec<_>>>()?;
        require(!group.is_empty(), "profile has no paired attempts")?;
        used += group.len() * 2;
        let a_success = group
            .iter()
            .filter(|(_, row, _)| row["success"] == true)
            .count();
        let b_success = group
            .iter()
            .filter(|(_, _, row)| row["success"] == true)
            .count();
        let mut metrics = Map::new();
        for key in METRICS {
            let (mut a_sum, mut b_sum) = (0_u64, 0_u64);
            let mut deltas = Vec::new();
            for (repetition, a, b) in &group {
                let (a, b) = (count(&a[key])?, count(&b[key])?);
                a_sum = count(&json!(a_sum + a))?;
                b_sum = count(&json!(b_sum + b))?;
                deltas.push(json!({"repetition": repetition, "BminusA": b as i64 - a as i64}));
            }
            metrics.insert((*key).into(), json!({
                "sums": {"A": a_sum, "B": b_sum},
                "means": {"A": rational(a_sum as i64, group.len() as u64), "B": rational(b_sum as i64, group.len() as u64)},
                "relativeChangeBvsA": rational(b_sum as i64 - a_sum as i64, a_sum),
                "pairedDeltas": deltas,
            }));
        }
        results.push(json!({
            "profile": id, "pairs": group.len(),
            "successes": {"A": a_success, "B": b_success},
            "metrics": metrics,
        }));
    }
    require(used == rows.len(), "unknown profile")?;
    Ok(json!(results))
}

fn exposure_summary(observed: &[String], units: &[u64], kind: &str) -> Result<Value> {
    let mut semantic_bytes = 0_u64;
    let mut unverified = 0_u64;
    for content in observed {
        for marker in MARKER.captures_iter(content) {
            let receipt: Value = serde_json::from_str(&marker[1])?;
            let length = count(&receipt["bytes"])?;
            let digest = text(&receipt, "digest")?;
            require(hex(digest), "invalid semantic marker digest")?;
            let rest = &content[marker.get(0).expect("matched expression").end()..];
            let normalized = rest.replace("\r\n", "\n");
            let signed = |body: &str| {
                usize::try_from(length)
                    .ok()
                    .and_then(|length| body.as_bytes().get(..length))
                    .is_some_and(|body| raw_sha(body) == digest)
            };
            if signed(rest) || signed(&normalized) {
                semantic_bytes = count(&json!(semantic_bytes + length))?;
            } else {
                unverified += 1;
            }
        }
    }
    let largest = units.iter().max().map_or_else(
        || json!({"state": "unknown"}),
        |value| json!({"state": "known", "value": value}),
    );
    let instructions = observed.iter().any(|content| {
        content.contains("# Work with Lekalo in this project")
            && content.contains("Read source once per version and needed range")
    });
    let refusals = observed
        .iter()
        .filter(|content| content.contains("confined src/**/*.ts path required"))
        .count();
    Ok(json!({
        "usageUnitKind": kind, "usageUnitCount": units.len(), "largestUsageUnitOutputTokens": largest,
        "fullInstructionReadDetected": instructions, "confinedReaderRefusals": refusals,
        "semanticBytesLowerBound": semantic_bytes, "unverifiedSemanticMarkers": unverified,
    }))
}

fn provider_exposure(archive: &Archive, dir: &str, cli: &str) -> Result<Value> {
    if cli == "devin" {
        let trajectory = archive.json(&format!("{dir}/trajectory.json"))?;
        let mut observed = Vec::new();
        let mut units = Vec::new();
        for step in array(&trajectory, "steps")? {
            if step["metrics"].get("prompt_tokens").is_some() {
                units.push(count(&step["metrics"]["completion_tokens"])?);
            }
            let calls = step["tool_calls"].as_array().into_iter().flatten();
            let results = step["observation"]["results"]
                .as_array()
                .into_iter()
                .flatten();
            for call in calls {
                observed.push(
                    results
                        .clone()
                        .filter(|result| result.get("source_call_id") == call.get("tool_call_id"))
                        .map(|result| result["content"].as_str().unwrap_or_default())
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
        }
        exposure_summary(&observed, &units, "devin-agent-step")
    } else {
        require(cli == "codex", "unknown receipt provider")?;
        let events = archive.json_lines(&format!("{dir}/stdout.jsonl"))?;
        let observed = events
            .iter()
            .filter(|event| {
                event["type"] == "item.completed" && event["item"]["type"] == "command_execution"
            })
            .map(|event| {
                event["item"]["aggregated_output"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect::<Vec<_>>();
        let units = events
            .iter()
            .filter(|event| event["type"] == "turn.completed")
            .map(|event| count(&event["usage"]["output_tokens"]))
            .collect::<Result<Vec<_>>>()?;
        exposure_summary(&observed, &units, "codex-turn-completed-aggregate")
    }
}

fn workflow_observation(archive: &Archive, row: &Value, cli: &str) -> Result<Value> {
    let id = text(row, "id")?;
    let dir = format!("campaign/runs/{id}");
    let holdout = archive.json(&format!("{dir}/holdout.stdout.txt"))?;
    let failed = array(&holdout, "results")?
        .iter()
        .filter(|result| result["pass"] != true)
        .map(|result| {
            let name = text(result, "name")?;
            require(
                !name.is_empty()
                    && name.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    }),
                "invalid public holdout assertion name",
            )?;
            Ok(name)
        })
        .collect::<Result<Vec<_>>>()?;
    let audit = format!("{dir}/read-policy-audit.json");
    require(
        row["completionEvidence"]["readAudit"] == archive.digest(&audit)?,
        "read audit digest drift",
    )?;
    let audit = archive.json(&audit)?;
    let mut result = json!({
        "id": id, "providerReceiptSha256": row["completionEvidence"]["provider"],
        "failedHoldoutAssertions": failed,
        "unexplainedMarkedSourceRepeats": count(&audit["unexplainedMarkedRepeats"])?,
        "reasonedMarkedSourceReplays": count(&audit["markedReplays"])?,
    });
    result.as_object_mut().unwrap().extend(std::mem::take(
        provider_exposure(archive, &dir, cli)?
            .as_object_mut()
            .unwrap(),
    ));
    Ok(result)
}

fn verify_admission(source: &Value, original_pin: &str, admission: &Archive) -> Result<Vec<Value>> {
    let audit = admission.json("admitted/admission.json")?;
    let profiles = array(source, "profiles")?;
    let rows = array(source, "rows")?;
    let admitted_profiles = array(&audit, "profiles")?;
    require(
        audit["sourceCampaignSha256"] == source["archive"]["campaignSha256"]
            && audit["archiveManifestSha256"] == original_pin
            && audit["status"] == "recorded-unverified-local-private"
            && audit["recordedArms"] == rows.len()
            && audit["parity"]["totalTokens"] == source["totals"]["total"]
            && audit["parity"]["strictSuccesses"] == source["totals"]["strictSuccesses"]
            && admitted_profiles.len() == profiles.len(),
        "admission summary contradicts original campaign",
    )?;
    profiles.iter().map(|profile| {
        let id = text(profile, "id")?;
        let summary = admitted_profiles.iter().find(|row| row["profile"] == id).ok_or("missing admitted profile")?;
        let comparison = admission.json(&format!("admitted/{id}-result.json"))?;
        require(comparison["evidenceStatus"] == "recorded-unverified" && summary["resultDigest"] == digest(&comparison), "admitted comparison digest or status drift")?;
        let expected = rows.iter().filter(|row| row["profile"] == id).collect::<Vec<_>>();
        let actual = array(&comparison, "rows")?;
        require(actual.len() == expected.len(), "admitted comparison row count drift")?;
        let mut matched = BTreeSet::new();
        for row in expected {
            let id = text(row, "id")?;
            let arm = admission.json(&format!("admitted/{id}-arm.json"))?;
            let (index, record) = actual.iter().enumerate().find(|(_, record)| {
                record["slot"]["arm"] == row["arm"] && record["slot"]["repetition"] == row["repetition"]
            }).ok_or("missing admitted comparison row")?;
            require(matched.insert(index) && record["armDigest"]["value"] == digest(&arm)
                && record["metrics"] == arm["metrics"] && record["verifiedSuccess"] == row["success"],
                "admitted arm digest, metrics, or status drift")?;
            for (metric, key) in VERIFIED_METRICS {
                require(arm["metrics"][metric] == json!({"state": "known", "value": row[key]}), "admitted arm measurement drift")?;
            }
        }
        Ok(json!({"profile": id, "resultDigest": summary["resultDigest"], "evidenceStatus": comparison["evidenceStatus"]}))
    }).collect()
}

fn assemble(
    original: &Archive,
    admission: &Archive,
    recipe_bytes: &str,
    campaign: &Value,
    version: &str,
) -> Result<Value> {
    let source = build(original)?;
    require(
        source["archive"]["campaignSha256"] == campaign["campaignSha256"],
        "reviewed campaign digest drift",
    )?;
    for key in ["task", "oracle", "native"] {
        require(
            source["pins"][key] == campaign[format!("{key}Sha256")],
            "reviewed study input digest drift",
        )?;
    }
    let admission_results = verify_admission(&source, original.pin(), admission)?;
    let rows = array(&source, "rows")?;
    let profiles = array(&source, "profiles")?;
    let recipe: Value = serde_json::from_str(recipe_bytes)?;
    let spec: Value = serde_json::from_str(SPEC)?;
    let mut result = json!({
        "format": format!("lekalo-public-fixture-research/{version}"),
        "recipe": {"id": recipe["recipe"], "sha256": raw_sha(recipe_bytes)},
        "campaign": campaign["id"],
    });
    if version == "2" {
        result["preregistration"] = campaign["preregistration"].clone();
        result["pins"] = source["pins"].clone();
    }
    result["evidence"] = json!("empirical-local-receipts-recorded-unverified");
    result["sources"] = json!({
        "originalManifestSha256": original.pin(), "admissionManifestSha256": admission.pin(),
        "verifiedOriginalFiles": original.len(), "verifiedAdmissionFiles": admission.len(),
        "campaignSha256": source["archive"]["campaignSha256"], "admissionResults": admission_results,
    });
    for key in ["profiles", "rows", "totals"] {
        result[key] = source[key].clone();
    }
    result["comparisons"] = paired_statistics(rows, profiles)?;
    if version == "2" {
        let observations = rows
            .iter()
            .map(|row| {
                let profile = profiles
                    .iter()
                    .find(|profile| profile["id"] == row["profile"])
                    .ok_or("unknown profile")?;
                workflow_observation(original, row, text(profile, "cli")?)
            })
            .collect::<Result<Vec<_>>>()?;
        result["workflowObservations"] = json!(observations);
    }
    result["interpretation"] = spec[version]["interpretation"].clone();
    result["limitations"] = if version == "1" {
        source["limitations"].clone()
    } else {
        spec[version]["limitations"].clone()
    };
    Ok(result)
}

pub(super) fn publish(
    original: &Path,
    original_pin: &str,
    admission: &Path,
    admission_pin: &str,
    output: &Path,
    version: &str,
) -> Result<Value> {
    let recipe_bytes = recipe(version)?;
    let recipe: Value = serde_json::from_str(recipe_bytes)?;
    let campaign = allowed(&recipe, original_pin, admission_pin)?;
    if version == "2" {
        require(
            PREREGISTRATION.is_match(text(campaign, "preregistration")?),
            "invalid preregistration reference",
        )?;
    }
    let path = fresh_output(output, &[original, admission])?;
    let original = Archive::open(original, original_pin)?;
    let admission = Archive::open(admission, admission_pin)?;
    let report = assemble(&original, &admission, recipe_bytes, campaign, version)?;
    let bytes = serde_json::to_string_pretty(&report)? + "\n";
    write_new(&path, bytes.as_bytes())?;
    Ok(json!({"ok": true, "sha256": raw_sha(bytes), "attempts": report["totals"]["attempted"]}))
}

#[cfg(test)]
#[path = "report_tests.rs"]
mod tests;
