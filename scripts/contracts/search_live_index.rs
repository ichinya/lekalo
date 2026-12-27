use super::{fresh_project, keys, rows, Gate, Response, INPUTS};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

const FIELD: &str = "planner.user_task_planning.focused_at";
const SCALE_DEADLINE: Duration = Duration::from_secs(10);

fn invalid(output: &Response, label: &str, detail: Option<&str>) -> Result<bool> {
    let document = output.json()?;
    let diagnostic = &document["diagnostics"][0];
    Ok(output.code() == Some(1)
        && diagnostic["id"] == label
        && detail.is_none_or(|value| diagnostic["data"]["detail"] == value))
}

fn pages(gate: &mut Gate) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor = String::new();
    for page in 0..40 {
        let mut args = vec![
            "--json",
            "find",
            "--kind",
            "command",
            "--limit",
            "3",
            "--project",
            ".",
            "--inputs",
            INPUTS,
        ];
        if !cursor.is_empty() {
            args.extend(["--cursor", &cursor]);
        }
        let response = gate.run(&args)?;
        gate.check(&format!("ac6-page-{page}-exit"), response.code() == Some(0))?;
        let document = response.json()?;
        for key in keys(&document)? {
            gate.check(
                &format!("ac6-page-{page}-repeat"),
                seen.insert(key.to_owned()),
            )?;
        }
        match document["page"]["next"]
            .as_str()
            .filter(|next| !next.is_empty())
        {
            Some(next) => next.clone_into(&mut cursor),
            None => break,
        }
    }
    gate.check("ac6-paged-rows", seen.len() >= 4)?;
    let foreign = gate.run(&[
        "--json",
        "find",
        "--kind",
        "query",
        "--limit",
        "3",
        "--cursor",
        &cursor,
        "--project",
        ".",
        "--inputs",
        INPUTS,
    ])?;
    gate.check(
        "ac6-cursor-foreign",
        invalid(&foreign, "search.cursor-invalid", None)?,
    )?;
    let garbage = gate.run(&[
        "--json",
        "find",
        "--kind",
        "command",
        "--limit",
        "3",
        "--cursor",
        "AAAA:BBBB",
        "--project",
        ".",
        "--inputs",
        INPUTS,
    ])?;
    gate.check(
        "ac6-cursor-garbage",
        garbage.code() == Some(1)
            && garbage.json()?["diagnostics"][0]["data"]["detail"] == "malformed",
    )
}

fn lifecycle(gate: &mut Gate) -> Result<()> {
    let build = gate.run(&[
        "search-index",
        "build",
        "--project",
        ".",
        "--inputs",
        INPUTS,
    ])?;
    gate.check("ac6-build-exit", build.code() == Some(0))?;
    let receipt = std::str::from_utf8(&build.0.stdout)?;
    gate.check(
        "ac6-build-receipt",
        receipt.contains("search index built") || receipt.contains("search index current"),
    )?;
    let status = gate
        .run(&["--json", "search-index", "status", "--project", "."])?
        .json()?;
    gate.check(
        "ac6-status-ready",
        status["searchIndex"]["state"] == "ready",
    )?;
    gate.check(
        "ac6-status-cards",
        status["searchIndex"]["cards"]
            .as_u64()
            .is_some_and(|cards| cards >= 20),
    )?;
    let warm = gate.query(&["find", "--id", "planner.focus_task"], false)?;
    gate.check(
        "r11-registered-warm-result-schema",
        warm.code() == Some(0) && rows(&warm.json()?["coverage"]).len() == 9,
    )?;
    pages(gate)?;

    let warm = gate.query(&["find", "--writes", FIELD], true)?;
    let cold = gate.run(&[
        "--no-cache",
        "--json",
        "find",
        "--writes",
        FIELD,
        "--project",
        ".",
        "--inputs",
        INPUTS,
    ])?;
    gate.check("ac6-cold-equals-warm", cold.0.stdout == warm.0.stdout)?;
    let input_free = gate
        .run(&[
            "--no-cache",
            "--json",
            "find",
            "--kind",
            "command",
            "--project",
            ".",
        ])?
        .json()?;
    gate.check(
        "ac6-cold-coverage-unknown",
        rows(&input_free["coverage"])
            .iter()
            .any(|row| row["domain"] == "trace" && row["state"] == "unknown"),
    )?;

    let migrations = gate.project.join(".lekalo/cache/migrations");
    fs::create_dir_all(&migrations)?;
    let marker = migrations.join("keep.bin");
    fs::write(&marker, b"custody")?;
    let clear = gate.run(&["cache", "clear", "--yes", "--project", "."])?;
    gate.check("ac6-clear-exit", clear.code() == Some(0))?;
    gate.check("ac6-migration-custody", fs::read(&marker)? == b"custody")?;
    gate.check(
        "ac6-generation-cleared",
        !gate
            .project
            .join(".lekalo/cache/search/current.json")
            .exists(),
    )?;
    let bypass = gate.run(&[
        "--json",
        "--no-cache",
        "search-index",
        "build",
        "--project",
        ".",
    ])?;
    gate.check("ac6-bypass-refused", invalid(&bypass, "cli.usage", None)?)
}

pub(super) fn verify(gate: &mut Gate) -> Result<()> {
    lifecycle(gate)?;
    for (name, args) in [
        ("refuse-bare-find", &["find"][..]),
        ("refuse-unknown-kind", &["find", "--kind", "who"][..]),
        (
            "refuse-limit",
            &["find", "--kind", "command", "--limit", "101"][..],
        ),
        (
            "refuse-orphan-scope",
            &["find", "--kind", "command", "--effect-scope", "overlapping"][..],
        ),
    ] {
        let refused = gate.query(args, false)?;
        gate.check(name, invalid(&refused, "search.query-invalid", None)?)?;
    }
    let canary = "planner-dotdot-canary";
    let hostile = format!("../{canary}.json");
    let refused = gate.run(&[
        "--json",
        "find",
        "--kind",
        "command",
        "--inputs",
        &hostile,
        "--project",
        ".",
    ])?;
    gate.check("refuse-traversal", refused.code() == Some(1))?;
    gate.check(
        "privacy-no-canary-echo",
        !String::from_utf8_lossy(&refused.0.stdout).contains(canary)
            && !String::from_utf8_lossy(&refused.0.stderr).contains(canary),
    )?;
    let page = gate
        .query(&["find", "--kind", "command", "--limit", "2"], true)?
        .json()?;
    gate.check(
        "privacy-cursor-opaque",
        page["page"]["next"].as_str().is_some_and(|cursor| {
            !cursor.is_empty() && !cursor.contains("planner") && !cursor.contains("focus")
        }),
    )
}

fn synthetic_scale(project: &Path) -> Result<()> {
    for module in 0..150 {
        let dir = project.join(format!("lekalo/modules/scale{module}"));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("module.yaml"), format!("schema_version: \"0.2.16\"\ndefinitions:\n  - id: scale{module}\n    kind: module\n    version: 1\n    description: \"Scale module {module}\"\n    imports:\n      - notify\n"))?;
        let mut yaml = String::from("schema_version: \"0.2.16\"\ndefinitions:\n");
        for entity in 0..10 {
            writeln!(yaml, "  - id: scale{module}.entity{entity}\n    kind: entity\n    version: 1\n    description: \"Scale entity {module} {entity} umlaut aeoeue\"\n    fields:\n      - name: label\n        type: \"notify.text\"\n        required: true\n    identity:\n      - label")?;
        }
        fs::write(dir.join("entities.yaml"), yaml)?;
    }
    Ok(())
}

fn timed_scale(
    gate: &mut Gate,
    project: &Path,
    label: &str,
    args: &[&str],
    predicate: impl FnOnce(&Value) -> bool,
) -> Result<f64> {
    let start = Instant::now();
    let output = gate.execute(project, args, SCALE_DEADLINE)?;
    let seconds = start.elapsed().as_secs_f64();
    gate.check(&format!("{label}-exit"), output.code() == Some(0))?;
    gate.check(label, predicate(&output.json()?))?;
    gate.check(
        &format!("{label}-deadline"),
        start.elapsed() < SCALE_DEADLINE,
    )?;
    Ok((seconds * 100.0).round() / 100.0)
}

pub(super) fn scale(gate: &mut Gate, fixture: &Path) -> Result<Value> {
    let (_temp, project) = fresh_project(fixture, "lekalo-search-cli-scale-")?;
    synthetic_scale(&project)?;
    let build = gate.execute(
        &project,
        &[
            "--json",
            "search-index",
            "build",
            "--project",
            ".",
            "--inputs",
            INPUTS,
        ],
        Duration::from_secs(120),
    )?;
    gate.check("r6-scale-build-exit", build.code() == Some(0))?;
    let cards = build.json()?["cards"]
        .as_u64()
        .ok_or("scale report lacks card count")?;
    gate.check("r6-scale-cards", cards > 1500)?;
    let warm = timed_scale(
        gate,
        &project,
        "r6-scale-warm-find",
        &[
            "--json",
            "find",
            "--id",
            "planner.focus_task",
            "--project",
            ".",
        ],
        |document| document["items"][0]["card"]["id"] == "planner.focus_task",
    )?;
    let status = timed_scale(
        gate,
        &project,
        "r6-scale-status",
        &["--json", "search-index", "status", "--project", "."],
        |document| document["searchIndex"]["state"] == "ready",
    )?;
    let update = timed_scale(
        gate,
        &project,
        "r6-scale-noop-update",
        &["--json", "search-index", "update", "--project", "."],
        |document| document["reused"] == true,
    )?;
    Ok(
        json!({"cards":cards, "warmFindSeconds":warm, "statusSeconds":status, "noopUpdateSeconds":update, "deadlineSeconds":SCALE_DEADLINE.as_secs()}),
    )
}
