use super::archive::{fresh_output, raw_sha, write_new, Archive};
use super::canonical::{digest, document};
use super::public_result::{array, build, count, require, text};
use lekalo_contract_gates::{capture, checkout_binary, read_json, sha256, Result};
use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LIMIT: u64 = 8 * 1024 * 1024;
const CAMPAIGN_FILE: &str = "campaign/campaign.json";
const RESULTS_FILE: &str = "campaign/results.json";

fn known(value: &Value) -> Value {
    json!({"state": "known", "value": value})
}

fn unknown() -> Value {
    json!({"state": "unknown"})
}

fn envelope(family: &str, mut record: Value) -> Value {
    record["schemaVersion"] = json!(format!("lekalo/framework-lift-{family}/v1.1.0"));
    record["identity"] = json!(format!("dev.lekalo.framework-lift-{family}@1.1.0"));
    record
}

fn component(id: impl AsRef<str>, revision: impl AsRef<str>, digest: impl AsRef<str>) -> Value {
    json!({"id": id.as_ref(), "revision": revision.as_ref(), "digest": digest.as_ref()})
}

fn approve(mut record: Value) -> Value {
    record["approval"] = json!({
        "role": "post-run-importer", "revision": 1, "contentDigest": digest(&record),
    });
    record
}

fn reference(record: &Value, id: &str) -> Value {
    json!({"id": record[id], "digest": digest(record)})
}

fn translator() -> Value {
    let source = concat!(
        include_str!("import.rs"),
        "\0",
        include_str!("canonical.rs"),
        "\0",
        include_str!("archive.rs"),
        "\0",
        include_str!("public_result.rs"),
        "\0",
        include_str!("public-result-spec.json"),
    );
    component("read-once-post-run-import", "v-two", sha256(source))
}

struct Invocation<'a> {
    binary: &'a Path,
    output: &'a Path,
    receipts: Vec<Value>,
}

impl Invocation<'_> {
    fn write(&self, name: &str, value: &Value) -> Result<PathBuf> {
        let path = self.output.join(format!("{name}.json"));
        write_new(&path, document(value).as_bytes())?;
        Ok(path)
    }

    fn call(&mut self, operation: &str, args: &[OsString]) -> Result<Value> {
        let output = capture(
            Command::new(self.binary)
                .args(["--json", "evaluation", operation])
                .args(args),
            LIMIT,
        )?;
        let inputs = args
            .iter()
            .map(Path::new)
            .filter(|path| path.is_file())
            .map(|path| {
                Ok(json!({
                    "file": path.strip_prefix(self.output)?.to_string_lossy().replace('\\', "/"),
                    "sha256": sha256(fs::read(path)?),
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        self.receipts.push(json!({
            "operation": operation, "inputs": inputs, "exit": output.status.code(),
            "stdoutSha256": raw_sha(&output.stdout), "stderrSha256": raw_sha(&output.stderr),
        }));
        require(
            output.status.success(),
            format!(
                "evaluation {operation} failed: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        )?;
        Ok(serde_json::from_slice(&output.stdout)?)
    }

    fn validate(&mut self, family: &str, input: &Path) -> Result<()> {
        self.call(
            "validate",
            &[
                "--family".into(),
                family.into(),
                "--input".into(),
                input.into(),
            ],
        )?;
        Ok(())
    }
}

fn baseline_and_task(
    archive: &Archive,
    frozen: &Value,
    recorded: &[Value],
    workspace: &Path,
) -> Result<(Value, Value)> {
    let prep = archive.json("campaign/preparation.json")?;
    let files = array(&prep, "nativeFiles")?
        .iter()
        .map(|file| {
            let path = text(file, "path")?;
            let receipt = format!("campaign/baseline/{path}");
            let bytes = archive.bytes(&receipt)?;
            let digest = raw_sha(&bytes);
            require(
                digest == file["sha256"],
                "baseline and preparation file digest drift",
            )?;
            let destination = workspace.join(path);
            fs::create_dir_all(destination.parent().ok_or("invalid baseline path")?)?;
            write_new(&destination, &bytes)?;
            Ok(json!({"path": path, "digest": format!("sha256:{digest}")}))
        })
        .collect::<Result<Vec<_>>>()?;
    let baseline = approve(envelope(
        "baseline",
        json!({
            "baselineId": "public-priority-planner", "pilot": "public-synthetic-observed",
            "revision": unknown(), "files": files,
            "dataSeedDigest": format!("sha256:{}", text(frozen, "oracleDigest")?),
            "semanticBundleDigest": format!("sha256:{}", text(frozen, "modelDigest")?),
            "oracleDigest": format!("sha256:{}", text(frozen, "oracleDigest")?),
        }),
    ));
    let first = recorded
        .first()
        .ok_or("admission requires a recorded attempt")?;
    let names = array(&first["grade"]["holdout"], "results")?
        .iter()
        .map(|row| text(row, "name"))
        .collect::<Result<Vec<_>>>()?;
    require(
        names.contains(&"existing-fields-errors"),
        "missing native regression control",
    )?;
    let limits = json!({
        "maxTokens": {"state": "unbounded"}, "maxToolCalls": {"state": "unbounded"},
        "deadlineMs": frozen["budget"]["perRunMs"], "maxFixCycles": {"state": "unbounded"},
        "maxProviderRetries": frozen["budget"]["maxAutomaticReruns"],
    });
    let task = envelope(
        "task",
        json!({
            "taskId": "public-priority-change", "taskVersion": 1, "taskClass": "priority",
            "pilot": baseline["pilot"], "baselineRef": reference(&baseline, "baselineId"),
            "requestDigest": format!("sha256:{}", text(frozen, "taskDigest")?),
            "oracleDigest": baseline["oracleDigest"], "requiredAssertions": ["public-tests", "typecheck"],
            "regressionAssertions": ["existing-fields-errors"],
            "holdoutAssertions": names.into_iter().filter(|name| *name != "existing-fields-errors").collect::<Vec<_>>(),
            "limits": limits,
        }),
    );
    Ok((baseline, task))
}

fn campaign(
    frozen: &Value,
    provider: &Value,
    task: &Value,
    archive: &Archive,
    source: &Value,
    translator: &Value,
) -> Result<Value> {
    let cli = text(provider, "cli")?;
    let runtime = &frozen["runtime"];
    let executor_digest = format!("sha256:{}", text(&frozen["executables"], cli)?);
    let id = text(provider, "id")?;
    let profile = json!({
        "executor": component(format!("{cli}-cli"), format!("{cli}-{}", text(provider, "version")?.replace('.', "-")), &executor_digest),
        "provider": component(format!("{cli}-hosted"), "requested-alias", &executor_digest),
        "model": component(text(provider, "model")?, "requested-alias", digest(provider)),
        "harness": component("read-once-runner", "v-two", format!("sha256:{}", text(frozen, "runnerDigest")?)),
        "runtime": component(
            format!("node-{}-{}", text(runtime, "platform")?, text(runtime, "architecture")?),
            format!("node-{}", text(runtime, "node")?.trim_start_matches('v').replace('.', "-")),
            format!("sha256:{}", text(&frozen["executables"], "node")?),
        ),
        "sampling": {
            "temperatureMicros": unknown(), "topPMicros": unknown(),
            "reasoning": provider["reasoning"].as_str().unwrap_or("provider-default"),
            "seed": {"state": "unsupported"}, "maxOutputTokens": unknown(),
        },
        "network": "public-synthetic", "telemetry": "unknown",
        "architectureProfile": {"state": "unsupported"}, "pricing": unknown(), "limits": task["limits"],
        "measurementRecipe": "framework-lift-agent-window-1", "serverModelRevision": unknown(),
    });
    let slots = array(frozen, "slots")?
        .iter()
        .filter(|slot| slot["profile"] == id)
        .map(slot)
        .collect::<Result<Vec<_>>>()?;
    Ok(approve(envelope(
        "campaign",
        json!({
            "campaignId": format!("read-once-{id}"), "taskRef": reference(task, "taskId"),
            "baselineRef": task["baselineRef"], "profile": profile, "slots": slots,
            "randomizationSeed": {"state": "unsupported"}, "analysis": "intent-to-run-wilson-95-paired-counts-1",
            "provenance": {
                "kind": "post-run-import",
                "sourceCampaignDigest": format!("sha256:{}", text(&source["archive"], "campaignSha256")?),
                "archiveManifestDigest": format!("sha256:{}", archive.pin()),
                "translator": translator,
            },
        }),
    )))
}

fn slot(row: &Value) -> Result<Value> {
    Ok(json!({
        "arm": row["arm"], "pairId": format!("pair-{}", count(&row["repetition"])?),
        "repetition": row["repetition"],
    }))
}

struct Attempt<'a> {
    archive: &'a Archive,
    row: &'a Value,
    source: &'a Value,
    directory: String,
}

impl Attempt<'_> {
    fn raw(&self, file: &str) -> Result<String> {
        Ok(format!(
            "sha256:{}",
            self.archive.digest(&format!("{}/{file}", self.directory))?
        ))
    }

    fn calls(&self, cli: &str) -> Result<(&'static str, Vec<Value>)> {
        if cli == "devin" {
            let file = "trajectory.json";
            let trajectory = self.archive.json(&format!("{}/{file}", self.directory))?;
            let calls = array(&trajectory, "steps")?
                .iter()
                .flat_map(|step| step["tool_calls"].as_array().into_iter().flatten())
                .cloned()
                .collect();
            Ok((file, calls))
        } else {
            require(cli == "codex", "unknown receipt provider")?;
            let file = "stdout.jsonl";
            let events = self
                .archive
                .json_lines(&format!("{}/{file}", self.directory))?;
            let calls = events
                .into_iter()
                .filter(|event| {
                    event["type"] == "item.completed"
                        && matches!(
                            event["item"]["type"].as_str(),
                            Some(
                                "command_execution"
                                    | "file_change"
                                    | "mcp_tool_call"
                                    | "web_search"
                            )
                        )
                })
                .collect();
            Ok((file, calls))
        }
    }

    fn assertions(&self, candidate: &str, oracle: &Value) -> Result<Vec<Value>> {
        let grade = &self.row["grade"];
        let holdout = self.raw("holdout.stdout.txt")?;
        let assertion = |id: &Value, pass: bool, receipt: &str| json!({"id": id, "outcome": if pass { "pass" } else { "fail" }, "candidateDigest": candidate, "oracleDigest": oracle, "receiptDigest": receipt});
        let mut assertions = array(&grade["holdout"], "results")?
            .iter()
            .map(|row| assertion(&row["name"], row["pass"] == true, &holdout))
            .collect::<Vec<_>>();
        for (id, exit) in [
            ("public-tests", "publicExit"),
            ("typecheck", "typecheckExit"),
        ] {
            assertions.push(assertion(
                &json!(id),
                grade[exit] == 0,
                &self.raw(&format!("{id}.stdout.txt"))?,
            ));
        }
        Ok(assertions)
    }

    fn measurements(
        &self,
        names: &[Value],
        provider_file: &str,
        translator: &Value,
    ) -> Result<(Value, Vec<Value>)> {
        let mut metrics = names
            .iter()
            .map(|name| {
                Ok((
                    name.as_str().ok_or("invalid metric name")?.to_owned(),
                    unknown(),
                ))
            })
            .collect::<Result<Map<String, Value>>>()?;
        let mut sources = Vec::new();
        let mut measure = |key: &str, value: &Value, receipt: &str| -> Result<()> {
            let target = metrics.get_mut(key).ok_or("unexpected arm metric")?;
            *target = known(value);
            sources.push(json!({"metric": key, "component": translator, "evidenceDigest": self.raw(receipt)?}));
            Ok(())
        };
        for (key, field) in [
            ("inputTokens", "input"),
            ("outputTokens", "output"),
            ("totalTokens", "total"),
            ("cachedInputTokens", "cachedInput"),
            ("toolCalls", "toolCalls"),
        ] {
            measure(key, &self.source[field], provider_file)?;
        }
        if self.source["reasoningOutput"]["state"] == "known" {
            measure(
                "reasoningTokens",
                &self.source["reasoningOutput"]["value"],
                provider_file,
            )?;
        }
        for (key, input) in [
            ("durationMs", &self.source["agentDurationMs"]),
            ("humanInterventions", &self.row["humanInterventions"]),
        ] {
            measure(key, input, "result.json")?;
        }
        if !self.row["postSubmissionFixCycles"].is_null() {
            measure(
                "fixCycles",
                &self.row["postSubmissionFixCycles"],
                "result.json",
            )?;
        }
        let escaped = count(&self.source["holdoutTotal"])? - count(&self.source["holdoutPassed"])?;
        measure("escapedRegressions", &json!(escaped), "holdout.stdout.txt")?;
        for (key, field) in [
            ("sourceFilesReadLowerBound", "sourceFilesLowerBound"),
            ("sourceMarkerBytes", "sourceMarkerBytes"),
        ] {
            measure(key, &self.source[field], "marker-interpretation-audit.json")?;
        }
        Ok((Value::Object(metrics), sources))
    }

    fn record(
        &self,
        campaign: &Value,
        baseline: &Value,
        names: &[Value],
        cli: &str,
    ) -> Result<Value> {
        let (provider_file, calls) = self.calls(cli)?;
        require(
            count(&self.source["toolCalls"])? == calls.len() as u64,
            "raw tool count drift",
        )?;
        let mut events = calls.iter().enumerate().map(|(sequence, call)| json!({
            "sequence": sequence, "kind": "tool-call",
            "tool": if call.to_string().contains("tools/semantic.mjs") { "lekalo" } else { "native" },
            "evidenceDigest": digest(call),
        })).collect::<Vec<_>>();
        let finished = self.source["complete"] == true;
        let collector_digest = self.raw("result.json")?;
        if finished {
            events.push(json!({"sequence": events.len(), "kind": "submit", "tool": "none", "evidenceDigest": collector_digest}));
        }
        let failures = if finished {
            json!([])
        } else {
            let reason = if self.source["confirmationRejected"] == true {
                "confirmation-refused"
            } else {
                "incomplete-response"
            };
            json!([{"stage": "agent", "class": "infrastructure", "reason": reason, "evidenceDigest": collector_digest}])
        };
        let candidate = self.raw("candidate-tree.json")?;
        let assertions = self.assertions(&candidate, &baseline["oracleDigest"])?;
        let assisted = self.row["arm"] == "B";
        let translator = &campaign["provenance"]["translator"];
        let (metrics, sources) = self.measurements(names, provider_file, translator)?;
        Ok(envelope(
            "arm",
            json!({
                "runId": self.row["id"], "campaignRef": reference(campaign, "campaignId"),
                "taskRef": campaign["taskRef"], "baselineRef": campaign["baselineRef"],
                "slot": slot(self.row)?, "attempt": 0, "origin": "recorded-external",
                "profileDigest": digest(&campaign["profile"]), "applicationDigest": baseline["approval"]["contentDigest"],
                "policy": {"lekalo": assisted, "semanticExposure": assisted, "network": campaign["profile"]["network"]},
                "candidateDigest": candidate, "coverage": "complete", "assertions": assertions,
                "failures": failures, "events": events, "metrics": metrics, "measurementSources": sources,
                "optionalJudge": {"state": "unsupported"},
            }),
        ))
    }
}

fn import_profile(
    session: &mut Invocation<'_>,
    provider: &Value,
    campaign: &Value,
    batch: &Batch<'_>,
    base_path: &Path,
    task_path: &Path,
) -> Result<Value> {
    let id = text(provider, "id")?;
    let campaign_path = session.write(&format!("{id}-campaign"), campaign)?;
    let common = [
        "--baseline".into(),
        base_path.into(),
        "--task".into(),
        task_path.into(),
        "--campaign".into(),
        campaign_path.into_os_string(),
    ];
    let mut preflight = common.to_vec();
    preflight.extend(["--workspace".into(), batch.workspace.into()]);
    session.call("preflight", &preflight)?;

    let rows = array(batch.source, "rows")?;
    let mut compare = common.to_vec();
    for row in batch.recorded.iter().filter(|row| row["profile"] == id) {
        let run = text(row, "id")?;
        let source = rows
            .iter()
            .find(|row| row["id"] == run)
            .ok_or("missing audited attempt")?;
        let attempt = Attempt {
            archive: batch.archive,
            row,
            source,
            directory: format!("campaign/runs/{run}"),
        };
        let arm = attempt.record(
            campaign,
            batch.baseline,
            batch.metrics,
            text(provider, "cli")?,
        )?;
        let path = session.write(&format!("{run}-arm"), &arm)?;
        let mut args = common.to_vec();
        args.extend(["--input".into(), path.as_os_str().into()]);
        require(
            session.call("record-arm", &args)? == arm,
            "record-arm changed the admitted attempt",
        )?;
        compare.extend(["--arm".into(), path.into_os_string()]);
    }
    compare.extend(["--consumer-alias".into(), "public-synthetic-planner".into()]);
    let result = session.call("compare", &compare)?;
    session.write(&format!("{id}-result"), &result)?;
    require(
        session.call("compare", &compare)? == result,
        "repeated comparison changed",
    )?;
    require(
        result["evidenceStatus"] == "recorded-unverified"
            && result["profileCompleteness"] == "partial",
        "comparison changed evidence status or profile completeness",
    )?;
    require(
        array(&result, "summaries")?
            .iter()
            .all(|summary| summary["totalCostMicros"]["state"] == "unknown"),
        "comparison purported to determine provider costs",
    )?;
    let comparison_rows = array(&result, "rows")?;
    require(
        comparison_rows.len() == array(campaign, "slots")?.len(),
        "comparison lost scheduled slots",
    )?;
    let (mut input, mut output, mut total, mut successes) = (0_u64, 0_u64, 0_u64, 0_usize);
    for row in comparison_rows {
        let source = rows
            .iter()
            .filter(|row| row["profile"] == id)
            .find(|expected| {
                row["slot"]["arm"] == expected["arm"]
                    && row["slot"]["repetition"] == expected["repetition"]
            })
            .ok_or("comparison included an unknown slot")?;
        require(
            row["verifiedSuccess"] == source["success"],
            "comparison success differs from source",
        )?;
        let metrics = &row["metrics"];
        for (metric, key) in [
            ("inputTokens", "input"),
            ("outputTokens", "output"),
            ("totalTokens", "total"),
            ("cachedInputTokens", "cachedInput"),
        ] {
            require(
                metrics[metric]["value"] == source[key],
                "comparison usage differs from source",
            )?;
        }
        input = count(&json!(input + count(&metrics["inputTokens"]["value"])?))?;
        output = count(&json!(output + count(&metrics["outputTokens"]["value"])?))?;
        total = count(&json!(total + count(&metrics["totalTokens"]["value"])?))?;
        successes += usize::from(row["verifiedSuccess"] == true);
    }
    Ok(json!({
        "profile": id, "resultDigest": digest(&result), "scheduled": comparison_rows.len(),
        "successes": successes, "input": input, "output": output, "total": total,
        "evidenceStatus": result["evidenceStatus"],
    }))
}

struct Batch<'a> {
    archive: &'a Archive,
    workspace: &'a Path,
    source: &'a Value,
    recorded: &'a [Value],
    baseline: &'a Value,
    metrics: &'a [Value],
}

fn publish(staging: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination.parent().ok_or("invalid import parent")?)?;
    let directory = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(destination)?;
    // The admission receipt marks a complete import, so publish it last.
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_name() != "admission.json" {
            write_new(
                &destination.join(entry.file_name()),
                &fs::read(entry.path())?,
            )?;
        }
    }
    write_new(
        &destination.join("admission.json"),
        &fs::read(staging.join("admission.json"))?,
    )
}

pub(super) fn run(root: &Path, manifest_pin: &str, output: &Path) -> Result<Value> {
    let output = fresh_output(output, &[root])?;
    let archive = Archive::open(root, manifest_pin)?;
    let source = build(&archive)?;
    let frozen = archive.json(CAMPAIGN_FILE)?;
    let result = archive.json(RESULTS_FILE)?;
    let recorded = array(&result, "results")?;
    let binary = checkout_binary()?;
    let staging = tempfile::tempdir()?;
    let workspace = tempfile::tempdir()?;
    let (baseline, task) = baseline_and_task(&archive, &frozen, recorded, workspace.path())?;
    let schema = read_json("contracts/framework-lift-arm.schema.v1.1.0.json")?;
    let batch = Batch {
        archive: &archive,
        workspace: workspace.path(),
        source: &source,
        recorded,
        baseline: &baseline,
        metrics: array(&schema["$defs"]["metrics"], "required")?,
    };
    let translator = translator();
    let mut session = Invocation {
        binary: &binary,
        output: staging.path(),
        receipts: Vec::new(),
    };
    let base_path = session.write("baseline", &baseline)?;
    session.validate("baseline", &base_path)?;
    let task_path = session.write("task", &task)?;
    session.validate("task", &task_path)?;
    let profiles = array(&frozen, "profiles")?
        .iter()
        .map(|provider| {
            let campaign = campaign(&frozen, provider, &task, &archive, &source, &translator)?;
            import_profile(
                &mut session,
                provider,
                &campaign,
                &batch,
                &base_path,
                &task_path,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    let total = profiles.iter().try_fold(0_u64, |total, profile| {
        count(&json!(total + count(&profile["total"])?))
    })?;
    let successes = profiles.iter().try_fold(0_u64, |total, profile| {
        count(&json!(total + count(&profile["successes"])?))
    })?;
    require(
        source["totals"]["total"] == total && source["totals"]["strictSuccesses"] == successes,
        "aggregate usage or outcome differs from the original disclosure",
    )?;
    let report = json!({
        "format": "lekalo-167-post-run-admission/1",
        "archiveManifestSha256": manifest_pin, "sourceCampaignSha256": source["archive"]["campaignSha256"],
        "translatorSha256": translator["digest"], "binarySha256": sha256(fs::read(&binary)?),
        "status": "recorded-unverified-local-private", "recordedArms": recorded.len(), "profiles": profiles,
        "parity": {"totalTokens": total, "strictSuccesses": successes},
        "limits": [
            "Post-run translation, not preregistration of a new run.",
            "Source snapshot and CLI/model aliases pinned; server model revision, provider sampling, telemetry and prices unknown.",
            "Source filesRead remains unknown; verified src-only lower bounds have separate metrics.",
            "No provider authentication or product privacy-export qualification. Historical 0.6.4 records unchanged.",
        ],
    });
    session.write("cli-receipts", &json!(session.receipts))?;
    session.write("admission", &report)?;
    publish(staging.path(), &output)?;
    Ok(report)
}
