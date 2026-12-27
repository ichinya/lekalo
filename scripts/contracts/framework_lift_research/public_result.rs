use super::archive::{hex, Archive};
use lekalo_contract_gates::Result;
use regex::Regex;
use serde_json::{json, Map, Number, Value};
use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::LazyLock;

const MAX_WIRE_INTEGER: u64 = 9_007_199_254_740_991;
const COUNTS: &[&str] = &["input", "output", "total", "cachedInput", "uncachedInput"];
const MEANS: &[&str] = &[
    "total",
    "uncachedInput",
    "agentDurationMs",
    "sourceFilesLowerBound",
];
const ATTEMPTED: &str = "attempted";
const CAMPAIGN_FILE: &str = "campaign/campaign.json";
const SUMMARY_FILE: &str = "summary.public.json";
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,95}$").unwrap());
static SEMVER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+$").unwrap());

pub(super) fn count(value: &Value) -> Result<u64> {
    if let Some(number) = value.as_u64().filter(|value| *value <= MAX_WIRE_INTEGER) {
        return Ok(number);
    }
    let number = value
        .as_f64()
        .filter(|number| {
            *number >= 0.0 && *number <= MAX_WIRE_INTEGER as f64 && number.fract() == 0.0
        })
        .ok_or("invalid count")?;
    Ok(number as u64)
}

pub(super) fn array<'a>(document: &'a Value, key: &str) -> Result<&'a [Value]> {
    document[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing or invalid {key} list").into())
}

pub(super) fn text<'a>(document: &'a Value, key: &str) -> Result<&'a str> {
    document[key]
        .as_str()
        .ok_or_else(|| format!("missing or invalid {key} token").into())
}

fn token(value: &str) -> Result<&str> {
    if TOKEN.is_match(value) {
        Ok(value)
    } else {
        Err("invalid public token".into())
    }
}

fn pin<'a>(document: &'a Value, key: &str) -> Result<&'a str> {
    let value = text(document, key)?;
    if hex(value) {
        Ok(value)
    } else {
        Err("invalid public digest".into())
    }
}

pub(super) fn require(check: bool, label: impl Into<String>) -> Result<()> {
    if check {
        Ok(())
    } else {
        Err(label.into().into())
    }
}

fn sum<'a>(rows: impl IntoIterator<Item = &'a Value>, key: &str) -> Result<u64> {
    rows.into_iter().try_fold(0_u64, |total, row| {
        total
            .checked_add(count(&row[key])?)
            .filter(|total| *total <= MAX_WIRE_INTEGER)
            .ok_or_else(|| "invalid total".into())
    })
}

struct Usage {
    input: u64,
    output: u64,
    cached: u64,
    file: String,
}

fn usage(archive: &Archive, cli: &str, run: &str) -> Result<Usage> {
    let (input, output, cached, file) = if cli == "devin" {
        let file = format!("{run}/trajectory.json");
        let trajectory = archive.json(&file)?;
        let steps = array(&trajectory, "steps")?;
        let metrics = steps.iter().filter_map(|step| step.get("metrics"));
        let total = |key| {
            sum(
                metrics.clone().filter(|metrics| !metrics[key].is_null()),
                key,
            )
        };
        let input = total("prompt_tokens")?;
        let output = total("completion_tokens")?;
        let cached = total("cached_tokens")?;
        require(
            input == count(&trajectory["final_metrics"]["total_prompt_tokens"])?
                && output == count(&trajectory["final_metrics"]["total_completion_tokens"])?
                && cached == count(&trajectory["final_metrics"]["total_cached_tokens"])?,
            "provider step/final usage mismatch",
        )?;
        (input, output, cached, file)
    } else {
        require(cli == "codex", "unknown receipt provider")?;
        let file = format!("{run}/stdout.jsonl");
        let events = archive.json_lines(&file)?;
        let turns = events
            .iter()
            .filter(|event| event["type"] == "turn.completed")
            .map(|event| &event["usage"])
            .collect::<Vec<_>>();
        require(!turns.is_empty(), "missing completed provider turn")?;
        (
            sum(turns.iter().copied(), "input_tokens")?,
            sum(turns.iter().copied(), "output_tokens")?,
            sum(turns.iter().copied(), "cached_input_tokens")?,
            file,
        )
    };
    Ok(Usage {
        input,
        output,
        cached,
        file,
    })
}

fn attempted(
    archive: &Archive,
    row: &mut Value,
    result: &Value,
    summary: &Value,
    cli: &str,
) -> Result<()> {
    for key in ["profile", "arm", "repetition"] {
        require(
            result[key] == row[key],
            "collector result differs from the scheduled slot",
        )?;
    }
    let run = format!("campaign/runs/{}", text(row, "id")?);
    let usage = usage(archive, cli, &run)?;
    for (key, value) in [
        ("input", usage.input),
        ("output", usage.output),
        ("cachedInput", usage.cached),
    ] {
        require(
            count(&result["usage"][key])? == value,
            "provider/collector usage mismatch",
        )?;
        require(
            count(&summary[key])? == value,
            "provider/summary usage mismatch",
        )?;
    }
    let total = usage
        .input
        .checked_add(usage.output)
        .filter(|total| *total <= MAX_WIRE_INTEGER)
        .ok_or("invalid combined usage")?;
    require(
        usage.cached <= usage.input,
        "cached input exceeds all input",
    )?;
    let uncached = usage.input - usage.cached;
    require(
        count(&summary["total"])? == total && count(&summary["uncachedInput"])? == uncached,
        "summary usage partition mismatch",
    )?;
    let holdout_path = format!("{run}/holdout.stdout.txt");
    let holdout = archive.json(&holdout_path)?;
    require(
        holdout == result["grade"]["holdout"],
        "holdout and collector receipt mismatch",
    )?;
    let tests = array(&holdout, "results")?;
    let holdout_total = count(&holdout["total"])?;
    let holdout_passed = count(&holdout["passed"])?;
    require(
        holdout_total as usize == tests.len()
            && holdout_passed as usize == tests.iter().filter(|test| test["pass"] == true).count(),
        "holdout totals mismatch",
    )?;
    for (key, observed) in [
        ("success", &result["success"]),
        ("complete", &result["completion"]["complete"]),
        ("nativePass", &result["grade"]["accepted"]),
        ("durationMs", &result["durationMs"]),
    ] {
        require(
            &summary[key] == observed,
            "summary and collector status mismatch",
        )?;
    }
    let files = count(&summary["sourceFilesLowerBound"])?;
    require(
        files as usize == array(summary, "sourceFiles")?.len(),
        "source file lower bound mismatch",
    )?;
    let reasoning = if summary["reasoningOutput"].is_null() {
        json!({"state":"unknown"})
    } else {
        json!({"state":"known","value":count(&summary["reasoningOutput"])?})
    };
    let provider = archive.digest(&usage.file)?;
    let collector = archive.digest(&format!("{run}/result.json"))?;
    let candidate = archive.digest(&format!("{run}/candidate-tree.json"))?;
    let read_audit = archive.digest(&format!("{run}/read-policy-audit.json"))?;
    let values = json!({
        "state":ATTEMPTED,
        "complete":summary["complete"] == true,
        "success":summary["success"] == true,
        "confirmationRejected":summary["confirmationRejected"] == true,
        "nativePass":summary["nativePass"] == true,
        "holdoutPassed":holdout_passed,"holdoutTotal":holdout_total,
        "input":usage.input,"output":usage.output,"total":total,"cachedInput":usage.cached,"uncachedInput":uncached,
        "reasoningOutput":reasoning,"agentDurationMs":count(&summary["durationMs"])?,"sourceFilesLowerBound":files,
        "sourceMarkerBytes":count(&summary["sourceBytes"])?,"toolCalls":count(&summary["toolCalls"])?,
        "completionEvidence":{"collector":collector,"provider":provider,"holdout":archive.digest(&holdout_path)?,
            "candidateTree":candidate,"readAudit":read_audit},
    });
    row.as_object_mut()
        .unwrap()
        .extend(values.as_object().unwrap().clone());
    Ok(())
}

fn rows(
    archive: &Archive,
    campaign: &Value,
    summary: &Value,
    results: &Value,
) -> Result<Vec<Value>> {
    let slots = array(campaign, "slots")?;
    let profiles = array(campaign, "profiles")?;
    let originals = array(results, "results")?;
    let summaries = array(summary, "rows")?;
    require(
        summaries.len() == originals.len() && count(&summary["scheduled"])? as usize == slots.len(),
        "scheduled or recorded row count mismatch",
    )?;
    let mut ids = BTreeSet::new();
    let mut rows = Vec::new();
    for slot in slots {
        let id = token(text(slot, "id")?)?;
        require(ids.insert(id), "duplicate slot")?;
        let profile_id = token(text(slot, "profile")?)?;
        let arm = text(slot, "arm")?;
        require(matches!(arm, "A" | "B"), "invalid comparison arm")?;
        let mut row = json!({"id":id,"profile":profile_id,"arm":arm,"repetition":count(&slot["repetition"])?});
        let result = originals.iter().find(|row| row["id"] == id);
        let summary = summaries.iter().find(|row| row["id"] == id);
        match (result, summary) {
            (None, None) => row["state"] = json!("not-run"),
            (Some(result), Some(summary)) => {
                let profile = profiles
                    .iter()
                    .find(|profile| profile["id"] == profile_id)
                    .ok_or("unknown scheduled profile")?;
                attempted(archive, &mut row, result, summary, text(profile, "cli")?)?;
            }
            _ => return Err("summary and result rows do not agree".into()),
        }
        rows.push(row);
    }
    require(
        originals.len() == rows.iter().filter(|row| row["state"] == ATTEMPTED).count(),
        "unscheduled result",
    )?;
    Ok(rows)
}

fn groups(rows: &[Value], profiles: &[Value]) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    for profile in profiles {
        let profile = token(text(profile, "id")?)?;
        for arm in ["A", "B"] {
            let slots = rows
                .iter()
                .filter(|row| row["profile"] == profile && row["arm"] == arm)
                .collect::<Vec<_>>();
            let attempts = slots
                .iter()
                .copied()
                .filter(|row| row["state"] == ATTEMPTED)
                .collect::<Vec<_>>();
            let mut means = Map::new();
            for key in MEANS {
                let value = if attempts.is_empty() {
                    Value::Null
                } else {
                    let mean = sum(attempts.iter().copied(), key)? as f64 / attempts.len() as f64;
                    Value::Number(Number::from_str(ryu_js::Buffer::new().format_finite(mean))?)
                };
                means.insert((*key).into(), value);
            }
            result.push(json!({"profile":profile,"arm":arm,"scheduled":slots.len(),"attempted":attempts.len(),
                "successes":attempts.iter().filter(|row| row["success"] == true).count(),
                "nativePasses":attempts.iter().filter(|row| row["nativePass"] == true).count(),"means":means}));
        }
    }
    Ok(result)
}

fn profiles(campaign: &Value) -> Result<Vec<Value>> {
    array(campaign, "profiles")?
        .iter()
        .map(|profile| {
            let version = text(profile, "version")?;
            require(SEMVER.is_match(version), "invalid profile CLI version")?;
            let reasoning = token(profile["reasoning"].as_str().unwrap_or("provider-default"))?;
            Ok(
                json!({"id":token(text(profile,"id")?)?,"cli":token(text(profile,"cli")?)?,
            "model":token(text(profile,"model")?)?,"cliVersion":version,"reasoning":reasoning}),
            )
        })
        .collect()
}

fn pins(archive: &Archive, campaign: &Value) -> Result<Value> {
    let mut pins = Map::new();
    for (name, key) in [
        ("task", "taskDigest"),
        ("oracle", "oracleDigest"),
        ("native", "nativeDigest"),
        ("model", "modelDigest"),
        ("ir", "irDigest"),
        ("builder", "builderDigest"),
        ("runner", "runnerDigest"),
        ("sourceReader", "sourceReaderDigest"),
        ("agentInstruction", "agentInstructionDigest"),
    ] {
        pins.insert(name.into(), json!(pin(campaign, key)?));
    }
    let mut executables = Map::new();
    for key in [
        "node", "binary", "tsc", "devin", "codex", "adapter", "manifest",
    ] {
        executables.insert(key.into(), json!(pin(&campaign["executables"], key)?));
    }
    let native = archive.json("campaign/executor-native-pin.json")?;
    executables.insert(
        "codexNative".into(),
        json!(pin(&native["nativeCodex"], "sha256")?),
    );
    pins.insert("executables".into(), Value::Object(executables));
    let runtime = &campaign["runtime"];
    let node = text(runtime, "node")?;
    require(
        node.strip_prefix('v')
            .is_some_and(|version| SEMVER.is_match(version)),
        "invalid pinned Node runtime version",
    )?;
    pins.insert(
        "runtime".into(),
        json!({"node":node,"platform":token(text(runtime,"platform")?)?,
        "architecture":token(text(runtime,"architecture")?)?}),
    );
    Ok(Value::Object(pins))
}

pub(super) fn build(archive: &Archive) -> Result<Value> {
    let campaign = archive.json(CAMPAIGN_FILE)?;
    let summary = archive.json(SUMMARY_FILE)?;
    let results = archive.json("campaign/results.json")?;
    let campaign_pin = archive.digest(CAMPAIGN_FILE)?;
    let recorded_pin = archive.bytes("campaign/campaign.sha256")?;
    require(
        summary["campaign"] == campaign_pin
            && results["campaignDigest"] == campaign_pin
            && std::str::from_utf8(&recorded_pin)?.trim() == campaign_pin,
        "campaign digest mismatch",
    )?;
    let rows = rows(archive, &campaign, &summary, &results)?;
    let groups = groups(&rows, array(&campaign, "profiles")?)?;
    let attempts = rows
        .iter()
        .filter(|row| row["state"] == ATTEMPTED)
        .collect::<Vec<_>>();
    let mut totals = json!({"scheduled":rows.len(),"attempted":attempts.len(),
        "completed":attempts.iter().filter(|row| row["complete"] == true).count(),
        "strictSuccesses":attempts.iter().filter(|row| row["success"] == true).count(),
        "nativePasses":attempts.iter().filter(|row| row["nativePass"] == true).count()});
    for key in COUNTS {
        totals[*key] = json!(sum(attempts.iter().copied(), key)?);
    }
    totals["cost"] = json!({"state":"unknown"});
    let spec: Value = serde_json::from_str(include_str!("public-result-spec.json"))?;
    Ok(json!({
        "format":spec["format"],"status":spec["status"],"task":spec["task"],
        "preregistration":spec["preregistration"],"publishedDiscussion":spec["publishedDiscussion"],
        "archive":{"manifestSha256":archive.pin(),"verifiedFiles":archive.len(),"campaignSha256":campaign_pin,
            "summarySha256":archive.digest(SUMMARY_FILE)?},
        "pins":pins(archive,&campaign)?,"profiles":profiles(&campaign)?,"rows":rows,"groups":groups,
        "totals":totals,"admission":spec["admission"],"limitations":spec["limitations"],
    }))
}

#[cfg(test)]
#[path = "public_result_tests.rs"]
mod tests;
