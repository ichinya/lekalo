use super::archive::{fresh_output, raw_sha, write_new, Archive};
use super::canonical::{digest, document};
use super::public_result::{array, count, require, text};
use lekalo_contract_gates::{capture, capture_with_input, checkout_binary, sha256, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;

const LIMIT: u64 = 8 * 1024 * 1024;
const FIELDS: &[&str] = &[
    "durationMs",
    "filesRead",
    "filesChanged",
    "toolCalls",
    "retryCount",
    "replanCount",
];
const TOKENS: &[(&str, &str)] = &[
    ("inputTokens", "input"),
    ("outputTokens", "output"),
    ("totalTokens", "total"),
];

fn known(value: &Value) -> Value {
    json!({"state": "known", "value": value})
}

fn unknown() -> Value {
    json!({"state": "unknown"})
}

fn arm_assertions(arm: &Value, completed: bool) -> Result<Value> {
    let assertions = array(arm, "assertions")?;
    let mut rows = Vec::new();
    for assertion in assertions {
        let id = text(assertion, "id")?;
        require(
            id != "executor-completion",
            "arm already claims an executor completion assertion",
        )?;
        let outcome = match text(assertion, "outcome")? {
            "pass" => "pass",
            "infrastructure" => "infrastructure",
            "unsupported" => "unsupported",
            _ => "fail",
        };
        rows.push(json!({"assertionId": id, "subjectSemanticId": null, "kind": "gate", "outcome": outcome, "evidenceRef": null}));
    }
    let outcome = if completed { "pass" } else { "infrastructure" };
    rows.push(json!({"assertionId": "executor-completion", "subjectSemanticId": null, "kind": "gate", "outcome": outcome, "evidenceRef": null}));
    Ok(json!({"rows": rows}))
}

fn project(arm: &Value, row: &Value, campaign: &Value, timestamp: &str) -> Result<Value> {
    let arm_pin = digest(arm);
    let profile = &campaign["profile"];
    let profile_pin = json!(digest(profile));
    require(
        arm["schemaVersion"] == "lekalo/framework-lift-arm/v1.1.0"
            && row["armDigest"] == known(&json!(arm_pin))
            && arm["profileDigest"] == profile_pin
            && arm["campaignRef"]
                == json!({"id": campaign["campaignId"], "digest": digest(campaign)})
            && row["slot"] == arm["slot"]
            && row["metrics"] == arm["metrics"],
        "stale or contradictory arm, campaign, or comparison evidence",
    )?;
    let completed = match text(row, "status")? {
        "success" => true,
        "infrastructure" => false,
        _ => {
            return Err(
                "this read-once projection does not reinterpret other failure classes".into(),
            )
        }
    };
    require(
        row["verifiedSuccess"] == completed,
        "comparison success contradicts its status",
    )?;
    let mut sources = Vec::new();
    let mut measurement = |field: &str, path: &str| -> Result<Value> {
        let value = &arm["metrics"][field];
        let state = text(value, "state")?;
        require(
            matches!(state, "known" | "withheld" | "unknown" | "unsupported"),
            "invalid observed metric state",
        )?;
        if state == "known" {
            sources.push(json!({
                "field": format!("metrics.{path}"), "sourceKind": "derived",
                "sourceId": format!("admitted-arm-{}", &arm_pin[7..]),
                "sourceVersion": known(&json!("1.1.0")),
            }));
        }
        Ok(value.clone())
    };
    let mut metrics = Map::new();
    for field in FIELDS {
        metrics.insert((*field).into(), measurement(field, field)?);
    }
    let mut tokens = Map::new();
    for (field, name) in TOKENS {
        tokens.insert(
            (*name).into(),
            measurement(field, &format!("tokens.{name}"))?,
        );
    }
    // The historical contract makes reasoning disjoint from output. This campaign measured a subset.
    tokens.insert("reasoning".into(), json!({"state": "unsupported"}));
    metrics.insert("tokens".into(), Value::Object(tokens));
    let status = if completed {
        json!({"outcome": "pass", "coverageState": "complete"})
    } else {
        json!({"outcome": "infrastructure", "coverageState": "incomplete"})
    };
    Ok(json!({
        "schema_version": "lekalo/run-observation/v0.4.0", "identity": "dev.lekalo.run-observation@0.4.0",
        "runId": &arm_pin[7..39], "timestamp": timestamp,
        "pilot": {"mode": "brownfield", "scopeState": "observed"},
        "operation": {"kind": "evaluation", "affectedSemanticIds": []},
        "status": status,
        "provenance": {
            "git": {}, "model": {}, "lock": {}, "core": {}, "adapters": [],
            "profile": {"id": known(&campaign["campaignId"]), "version": unknown(), "digest": known(&profile_pin)},
            "harness": {
                "id": known(&profile["executor"]["id"]), "version": unknown(),
                "modelId": known(&profile["model"]["id"]), "modelRevision": unknown(),
            },
        },
        "dataSensitivity": "internal", "metrics": metrics, "measurementSources": sources,
        "testGateSummaries": [], "diagnostics": [], "assertions": arm_assertions(arm, completed)?,
        "repeatParentRunId": null,
    }))
}

struct Session {
    binary: PathBuf,
    output: PathBuf,
    receipts: Vec<Value>,
}

impl Session {
    fn write(&self, name: &str, value: &Value) -> Result<()> {
        write_new(&self.output.join(name), document(value).as_bytes())
    }

    fn call(
        &mut self,
        args: &[&str],
        input: Option<&Value>,
        rehearsal: bool,
        expected: i32,
    ) -> Result<Value> {
        let working = if rehearsal {
            self.output.join("invalidation-rehearsal")
        } else {
            self.output.clone()
        };
        let mut command = Command::new(&self.binary);
        command
            .arg("--json")
            .args(args)
            .args(["--project", "."])
            .current_dir(working);
        let result = if let Some(input) = input {
            capture_with_input(
                &mut command,
                document(input).as_bytes(),
                LIMIT,
                Duration::from_secs(30),
            )?
        } else {
            capture(&mut command, LIMIT)?
        };
        self.receipts.push(json!({
            "operation": &args[..2], "rehearsal": rehearsal, "exit": result.status.code(),
            "stdoutSha256": raw_sha(&result.stdout), "stderrSha256": raw_sha(&result.stderr),
        }));
        require(
            result.status.code() == Some(expected),
            format!(
                "unexpected exit for {} {}: {}{}",
                args[0],
                args[1],
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            ),
        )?;
        let bytes = if result.stdout.is_empty() {
            &result.stderr
        } else {
            &result.stdout
        };
        Ok(serde_json::from_slice(bytes)?)
    }
}

#[derive(Default)]
struct Observations {
    links: Vec<Value>,
    trials: Vec<Value>,
    input: u64,
    output: u64,
    completed: usize,
}

impl Observations {
    fn add(
        &mut self,
        session: &mut Session,
        scope: &str,
        observation: &Value,
        arm: &Value,
        row: &Value,
        profile_id: &str,
    ) -> Result<()> {
        let id = text(observation, "runId")?;
        let recorded = session.call(
            &["history", "record", "--input", "-", "--scope", scope],
            Some(observation),
            false,
            0,
        )?;
        let shown = session.call(&["history", "show", id, "--scope", scope], None, false, 0)?;
        let shown = &shown["result"]["record"];
        for key in FIELDS.iter().copied().chain(["tokens"]) {
            require(
                shown["metrics"][key] == observation["metrics"][key],
                "history metrics differ from admitted arm",
            )?;
        }
        require(
            shown["status"]["outcome"] == observation["status"]["outcome"]
                && shown["timestamp"] == observation["timestamp"],
            "history status or timestamp differs from admitted arm",
        )?;
        self.input = count(&json!(
            self.input + count(&shown["metrics"]["tokens"]["input"]["value"])?
        ))?;
        self.output = count(&json!(
            self.output + count(&shown["metrics"]["tokens"]["output"]["value"])?
        ))?;
        self.completed += usize::from(row["status"] == "success");
        let omitted = arm["metrics"]
            .as_object()
            .ok_or("invalid arm metrics")?
            .keys()
            .filter(|field| {
                !FIELDS.contains(&field.as_str())
                    && !TOKENS.iter().any(|(name, _)| *name == field.as_str())
            })
            .collect::<Vec<_>>();
        self.links.push(json!({
            "armDigest": row["armDigest"]["value"], "historyRunId": id,
            "historyRecordDigest": recorded["result"]["recordDigest"], "omittedMetrics": omitted,
        }));
        session.write(&format!("{id}.observation.json"), observation)?;
        let required = array(&observation["assertions"], "rows")?
            .iter()
            .map(|row| &row["assertionId"])
            .collect::<Vec<_>>();
        self.trials.push(json!({
            "unit": format!("{profile_id}-pair-{}", count(&arm["slot"]["repetition"])?),
            "arm": if arm["slot"]["arm"] == "A" { "baseline" } else { "lekalo-assisted" },
            "runId": id, "requiredAssertions": required,
        }));
        Ok(())
    }
}

fn read_observations(
    archive: &Archive,
    admission: &Value,
    results: &[Value],
    session: &mut Session,
    scope: &str,
) -> Result<Observations> {
    let mut observations = Observations::default();
    for profile in array(admission, "profiles")? {
        let id = text(profile, "profile")?;
        let campaign = archive.json(&format!("admitted/{id}-campaign.json"))?;
        let comparison = archive.json(&format!("admitted/{id}-result.json"))?;
        require(
            profile["resultDigest"] == digest(&comparison)
                && comparison["evidenceStatus"] == "recorded-unverified",
            "admitted comparison differs from its approval",
        )?;
        for row in array(&comparison, "rows")? {
            let pin = text(&row["armDigest"], "value")?;
            let path = archive
                .find_arm(pin)
                .ok_or("missing digest-bound admitted arm")?;
            let arm = archive.json(path)?;
            require(pin == digest(&arm), "admitted arm digest drift")?;
            let result = results
                .iter()
                .find(|result| result["id"] == arm["runId"])
                .ok_or("no original timestamp receipt")?;
            let observation = project(&arm, row, &campaign, text(result, "startedAt")?)?;
            observations.add(session, scope, &observation, &arm, row, id)?;
        }
    }
    let total = observations.input + observations.output;
    require(
        admission["parity"]["totalTokens"] == total
            && admission["recordedArms"] == observations.links.len()
            && admission["parity"]["strictSuccesses"] == observations.completed,
        "history projection differs from admitted usage or outcome",
    )?;
    Ok(observations)
}

fn copy_history(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir(destination)?;
    for item in fs::read_dir(source)? {
        let item = item?;
        let path = destination.join(item.file_name());
        let kind = item.file_type()?;
        if kind.is_dir() {
            copy_history(&item.path(), &path)?;
        } else {
            require(
                kind.is_file(),
                "history rehearsal source contains a linked or special file",
            )?;
            write_new(&path, &fs::read(item.path())?)?;
        }
    }
    Ok(())
}

fn preview(
    session: &mut Session,
    scope: &str,
    observations: &Observations,
) -> Result<(Value, usize)> {
    let selection = json!({
        "schema_version": "lekalo/evaluation-export-input/v0.6.4",
        "identity": "dev.lekalo.evaluation-export-input@0.6.4",
        "protocol": "framework-lift-paired-trials/1", "approved": true, "trials": observations.trials,
    });
    session.write("evaluation.json", &selection)?;
    let database = session.output.join(".lekalo/history/store.sqlite");
    let before = raw_sha(fs::read(&database)?);
    let args = [
        "metrics",
        "export",
        "--evaluation",
        "evaluation.json",
        "--scope",
        scope,
        "--dry-run",
    ];
    let result = session.call(&args, None, false, 0)?;
    let repeated = session.call(&args, None, false, 0)?;
    require(
        repeated["payload"] == result["payload"]
            && repeated["previewDigest"] == result["previewDigest"],
        "repeated dry runs disagree",
    )?;
    require(
        raw_sha(fs::read(&database)?) == before,
        "privacy dry-run mutated history",
    )?;
    require(
        result["written"] == false
            && result["status"] == "blocked"
            && !session.output.join(".lekalo/privacy").exists(),
        "dry-run produced publication state",
    )?;
    let payload = text(&result, "payload")?;
    let parsed: Value = serde_json::from_str(payload)?;
    let cohorts = array(&parsed, "cohorts")?;
    require(cohorts.len() == 4, "expected four small cohorts")?;
    for cohort in cohorts {
        require(
            cohort["sample"]["state"] == "withheld"
                && cohort["verifiedSuccess"]["state"] == "withheld",
            "small cohort exposed its sample or success count",
        )?;
        let metrics = cohort["metrics"]
            .as_object()
            .ok_or("missing cohort metrics")?;
        for metric in metrics.values() {
            require(
                metric["sum"]["state"] == "withheld" && metric["mean"]["state"] == "withheld",
                "small cohort exposed a measurement",
            )?;
        }
    }
    require(
        result["decisionTemplate"]["derivedArtifact"]["aggregationDecision"].get("decisionRef")
            == Some(&Value::Null),
        "dry-run minted an authorization reference",
    )?;
    for word in [
        "runId",
        "tenantScopeId",
        "admitted-arm-",
        "recorded-unverified",
        "devin",
        "codex",
        "gpt-6",
        "swe-2",
        "sourceRef",
        "prompt",
        r"C:\",
    ] {
        require(
            !payload.contains(word),
            "source identity entered public payload",
        )?;
    }

    let rehearsal = session.output.join("invalidation-rehearsal");
    fs::create_dir(&rehearsal)?;
    copy_history(&session.output.join(".lekalo"), &rehearsal.join(".lekalo"))?;
    write_new(
        &rehearsal.join("evaluation.json"),
        document(&selection).as_bytes(),
    )?;
    let id = text(&observations.trials[0], "runId")?;
    session.call(
        &["history", "delete", id, "--scope", scope, "--apply"],
        None,
        true,
        0,
    )?;
    let refused = session.call(&args, None, true, 3)?;
    require(
        array(&refused, "diagnostics")?
            .iter()
            .any(|diagnostic| diagnostic["id"] == "metrics-export.source-invalidated"),
        "missing source did not invalidate its preview",
    )?;
    require(
        raw_sha(fs::read(&database)?) == before,
        "rehearsal mutated original history",
    )?;
    require(
        !rehearsal.join(".lekalo/privacy").exists(),
        "rehearsal produced publication state",
    )?;
    Ok((result, cohorts.len()))
}

pub(super) fn run(
    admission_root: &Path,
    pin: &str,
    original_root: &Path,
    output: &Path,
) -> Result<Value> {
    let output = fresh_output(output, &[admission_root, original_root])?;
    let archive = Archive::open(admission_root, pin)?;
    let admitted = archive.json("admitted/admission.json")?;
    require(
        admitted["format"] == "lekalo-167-post-run-admission/1",
        "unknown admission archive format",
    )?;
    let original = Archive::open(original_root, text(&admitted, "archiveManifestSha256")?)?;
    require(
        original.digest("campaign/campaign.json")? == text(&admitted, "sourceCampaignSha256")?,
        "admission source campaign digest drift",
    )?;
    let verification = archive.json("verification.json")?;
    let source_commit = text(&verification, "sourceCommit")?;
    let original_results = original.json("campaign/results.json")?;
    let binary = checkout_binary()?;
    fs::create_dir_all(output.parent().ok_or("invalid preview output parent")?)?;
    let directory = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(&output)?;
    let mut session = Session {
        binary,
        output,
        receipts: Vec::new(),
    };
    session.call(&["history", "init"], None, false, 0)?;
    let scope = session.call(&["history", "scope", "create"], None, false, 0)?;
    let scope = text(&scope["result"], "tenantScopeId")?;
    session.write("scope.local.json", &json!({"tenantScopeId": scope}))?;

    let observations = read_observations(
        &archive,
        &admitted,
        array(&original_results, "results")?,
        &mut session,
        scope,
    )?;
    require(
        observations.links.len() == 8,
        "read-once preview requires the eight original runs",
    )?;
    let (preview, cohorts) = preview(&mut session, scope, &observations)?;
    session.write("privacy-preview.local.json", &preview)?;
    session.write("source-links.local.json", &json!(observations.links))?;
    session.write("cli-receipts.local.json", &json!(session.receipts))?;
    let projection = concat!(
        include_str!("history.rs"),
        "\0",
        include_str!("canonical.rs")
    );
    let report = json!({
        "format": "lekalo-167-history-privacy-preview/1",
        "sourceAdmissionManifest": pin, "sourceOriginalManifest": original.pin(),
        "sourceAdmissionCommit": source_commit, "projectionSha256": sha256(projection),
        "binarySha256": sha256(fs::read(&session.binary)?),
        "recordedRuns": observations.links.len(), "completed": observations.completed,
        "historyTokenParity": {"input": observations.input, "output": observations.output, "total": observations.input + observations.output},
        "publicPayloadSha256": preview["payloadDigest"], "previewSha256": preview["previewDigest"],
        "status": preview["status"], "written": preview["written"], "minimumSamples": 5,
        "cohorts": cohorts, "samplesPerArmProfile": 2, "numericPublication": "withheld",
        "sourceInvalidation": {"disposableCopy": true, "missingSourceRefused": true, "originalEightPreserved": true},
        "authorization": "not supplied; non-authorizing decision template only",
        "sourceSensitivity": "internal; never silently declassified",
        "limits": [
            "This is a bounded compatibility projection, not full 1.1.0 record ingestion.",
            "Original admitted arms retain cached input, subset reasoning, fix cycles, source lower bounds and evidence refs; legacy reasoning is unsupported because its contract is additive.",
            "Two trials per arm/profile are below the unchanged minimum five; no cohort pooling, duplicated samples or threshold reduction.",
            "Aggregation/declassification approval is not minted; no confirmation, publication or network upload occurred.",
        ],
    });
    session.write("privacy-preview-report.json", &report)?;
    Ok(report)
}
