use crate::golden_catalog::{rows, word};
use crate::golden_run::{binary, copy};
use lekalo_contract_gates::{capture_for, check_status, sha256, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const NAME: &str = "golden-planner-e2e";
const MODEL: &str = "tests/fixtures/orchestration/project";
const TRACE: &str = "tests/fixtures/trace/golden/planner.trace.json";

struct Reply {
    envelope: Value,
    digest: String,
}

fn call(binary: &Path, work: &Path, args: &[&str], timeout: u64) -> Result<Reply> {
    let output = capture_for(
        Command::new(binary)
            .arg("--no-cache")
            .args(args)
            .current_dir(work),
        16 * 1024 * 1024,
        Duration::from_secs(timeout),
    )?;
    check_status(&output, args, 0)?;
    let mut bytes = output.stdout;
    bytes.extend(output.stderr);
    let text = std::str::from_utf8(&bytes)?.trim();
    Ok(Reply {
        envelope: serde_json::from_str(text)?,
        digest: sha256(text),
    })
}

fn require(condition: bool, message: &str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.to_owned().into())
    }
}

fn stage(
    stages: &mut Vec<Value>,
    name: &str,
    run: impl FnOnce() -> Result<Value>,
) -> std::result::Result<Value, Value> {
    match run() {
        Ok(detail) => {
            let mut row = json!({"stage": name, "ok": true});
            if !detail.is_null() {
                row["detail"] = detail.clone();
            }
            stages.push(row);
            println!("ok - {name}");
            Ok(detail)
        }
        Err(error) => {
            println!("FAIL - {name}");
            Err(json!({"stage": name, "ok": false, "detail": error.to_string()}))
        }
    }
}

fn replay(root: &Path, work: &Path, binary: &Path) -> std::result::Result<Vec<Value>, Value> {
    let mut stages = Vec::new();
    let project = work.join("project");
    let run = |cwd: &Path, args: &[&str]| call(binary, cwd, args, 120);
    stage(&mut stages, "materialize-shared-planner-project", || {
        copy(&root.join(MODEL), &project)?;
        require(
            project.join("lekalo/project.yaml").is_file(),
            "project materialized",
        )?;
        Ok(Value::Null)
    })?;
    stage(&mut stages, "load-and-validate-project", || {
        let load = run(&project, &["load", "--json", "--project", "."])?;
        require(load.envelope["status"] == "valid", "load valid")?;
        run(&project, &["validate", "--json", "--project", "."])?;
        let ir = run(&project, &["load", "--ir", "--json", "--project", "."])?;
        require(
            ir.envelope["ir"]["contract"] == "dev.lekalo.ir@0.2.16",
            "ir contract",
        )?;
        Ok(json!({
            "loadDigest": load.digest, "irDefinitions": rows(&ir.envelope["ir"], "definitions").len(),
        }))
    })?;

    let projections = stage(&mut stages, "graph-and-query-projections", || {
        let graph = run(&project, &["--json", "graph", "export", "--project", "."])?;
        require(
            graph.envelope["graph"]["identity"] == "dev.lekalo.graph@0.2.16",
            "graph identity",
        )?;
        let nodes = graph.envelope["graph"]["metadata"]["nodeCount"]
            .as_u64()
            .unwrap_or_default();
        require(nodes > 0, "graph non-empty")?;
        let ir = run(&project, &["load", "--ir", "--json", "--project", "."])?;
        let entity = rows(&ir.envelope["ir"], "definitions")
            .iter()
            .find(|def| def["kind"] == "entity")
            .and_then(|entity| entity["id"].as_str())
            .ok_or("the chain project has an entity")?;
        let inspect = run(&project, &["inspect", entity, "--project", ".", "--json"])?;
        require(
            inspect.envelope["inspect"]["symbol"]["id"] == entity,
            "inspect resolves the chain symbol",
        )?;
        let impact = run(&project, &["impact", entity, "--project", ".", "--json"])?;
        require(
            impact.envelope["impact"]["identity"] == "dev.lekalo.impact@0.2.16",
            "impact identity",
        )?;
        let context = run(
            &project,
            &[
                "context",
                entity,
                "--project",
                ".",
                "--budget",
                "4096",
                "--json",
            ],
        )?;
        require(
            context.envelope["context"]["coverage"]["included"]
                .as_u64()
                .unwrap_or_default()
                > 0,
            "context includes symbols",
        )?;
        Ok(json!({
            "nodes": nodes, "chainSymbol": entity, "graphDigest": graph.digest, "contextDigest": context.digest,
        }))
    })?;
    let symbol = word(&projections["chainSymbol"]);

    stage(&mut stages, "semantic-diff-mutation", || {
        let equal = run(
            &root.join("tests/fixtures/diff/cases"),
            &[
                "diff",
                "--base",
                "equal-formatting/base",
                "equal-formatting/candidate",
                "--json",
            ],
        )?;
        require(
            equal.envelope["diff"]["equal"] == true,
            "formatting-only input is semantically equal",
        )?;
        let candidate = work.join("candidate");
        copy(&project, &candidate)?;
        let commands = candidate.join("lekalo/modules/planner/commands.yaml");
        let text = fs::read_to_string(&commands)?;
        let mutated = text.replacen(r#"type: "planner.task_id""#, r#"type: "planner.text""#, 1);
        require(mutated != text, "the chain mutation applied")?;
        fs::write(commands, mutated)?;
        let diff = run(work, &["diff", "--base", "project", "candidate", "--json"])?;
        let report = &diff.envelope["diff"];
        require(report["equal"] == false, "the chain mutation is semantic")?;
        let classification = rows(report, "classification");
        require(
            classification
                .iter()
                .any(|entry| entry == "source-breaking"),
            "the type swap is source-breaking",
        )?;
        let seeds = rows(report, "affectedSeeds");
        require(!seeds.is_empty(), "affected seeds present")?;
        require(
            serde_json::to_string(seeds)?.contains("focus_task"),
            "the seed names the mutated command",
        )?;
        run(&project, &["impact", symbol, "--project", ".", "--json"])?;
        Ok(
            json!({"classification": classification, "seeds": seeds.len(), "diffDigest": diff.digest}),
        )
    })?;

    stage(&mut stages, "trace-manifest-chain", || {
        let trace_file = root.join(TRACE);
        let trace_path = trace_file.to_str().ok_or("trace path is not UTF-8")?;
        let output = capture_for(
            Command::new(binary)
                .args(["--no-cache", "trace", "export", trace_path, "--json"])
                .current_dir(root),
            16 * 1024 * 1024,
            Duration::from_secs(60),
        )?;
        check_status(&output, &["trace", "export", trace_path], 0)?;
        let doc: Value = serde_json::from_slice(&output.stdout)?;
        require(doc["status"] == "valid", "trace valid")?;
        require(doc["trace"]["completeness"] == "full", "trace complete")?;
        Ok(json!({"traceIdentity": doc["trace"]["identity"]}))
    })?;
    Ok(stages)
}

pub(super) fn verify(root: &Path) -> Result<(bool, Value)> {
    let binary = binary(root)?;
    if !binary.is_file() {
        return Ok((
            false,
            json!({"ok": false, "gate": NAME, "errors": [
                {"reason": "binary-missing", "hint": "cargo build -p lekalo-cli --locked"}
            ]}),
        ));
    }
    let stage = tempfile::Builder::new()
        .prefix("lekalo-golden-e2e-")
        .tempdir()?;
    let work = fs::canonicalize(stage.path())?;
    match replay(root, &work, &binary) {
        Ok(stages) => {
            let names: Vec<_> = stages.iter().map(|stage| &stage["stage"]).collect();
            Ok((
                true,
                json!({"ok": true, "gate": NAME, "stages": stages.len(),
                "stageNames": names, "stageDetails": stages}),
            ))
        }
        Err(error) => Ok((false, json!({"ok": false, "gate": NAME, "errors": [error]}))),
    }
}
