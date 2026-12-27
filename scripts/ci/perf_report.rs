//! Combine CI timing artifacts and compare them with the previous main baseline.
use lekalo_ci::Result;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs, io, process::ExitCode};

const BASELINE: &str = "lekalo.perf-baseline/v1";
const COMBINED: &str = "lekalo.perf-report/v1";
const CORE: &[&str] = &["load", "validate", "inspect", "impact", "context"];

type Reports = Map<String, Value>;

fn collect_json(directory: &Path) -> Result<Vec<PathBuf>> {
    fn walk(directory: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                walk(&path, paths)?;
            } else if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".json"))
            {
                paths.push(path);
            }
        }
        Ok(())
    }
    let mut paths = Vec::new();
    if directory.try_exists()? {
        walk(directory, &mut paths)?;
    }
    paths.sort_unstable();
    Ok(paths)
}

fn load_reports(paths: &[PathBuf]) -> Result<Reports> {
    let mut reports = Reports::new();
    for path in paths {
        let document: Value = serde_json::from_slice(&fs::read(path)?)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        match document["schema"].as_str() {
            Some(BASELINE) => {
                let environment = &document["environment"];
                let label = ["os_label", "platform"]
                    .into_iter()
                    .find_map(|field| {
                        environment[field]
                            .as_str()
                            .filter(|value| !value.is_empty())
                    })
                    .unwrap_or("unknown")
                    .to_owned();
                reports.insert(label, document);
            }
            Some(COMBINED) => {
                if let Some(per_os) = document["os_reports"].as_object() {
                    reports.extend(per_os.clone());
                }
            }
            _ => {}
        }
    }
    Ok(reports)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn rank_os(label: &str) -> u8 {
    let lower = label.to_ascii_lowercase();
    if lower.contains("ubuntu") || lower.contains("linux") {
        0
    } else if lower.contains("macos") || lower.contains("darwin") {
        1
    } else if lower.contains("windows") || lower.contains("win") {
        2
    } else {
        3
    }
}

fn round(value: f64, scale: f64) -> f64 {
    let scaled = value * scale;
    let floor = scaled.floor();
    let rounded = if scaled - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    rounded / scale
}

fn fixed(value: f64, places: usize) -> String {
    if value == 0.0 {
        return format!("{:.places$}", 0.0);
    }
    // JavaScript toFixed rounds exact decimal half ties away from zero.
    // Fused multiplication detects exact ties without treating a nearby
    // representable value as a tie when ordinary multiplication rounds.
    let magnitude = value.abs();
    let scale = 10_f64.powi(places as i32);
    let scaled = magnitude * scale;
    let exact_tie = scaled.fract() == 0.5 && magnitude.mul_add(scale, -scaled) == 0.0;
    let adjusted = if exact_tie {
        magnitude.next_up().copysign(value)
    } else {
        value
    };
    format!("{adjusted:.places$}")
}

fn delta(current: f64, baseline: Option<f64>) -> Value {
    let Some(baseline) = baseline.filter(|value| *value > 0.0) else {
        return json!({"delta_ms": null, "delta_pct": null, "display": "n/a"});
    };
    let ms = round(current - baseline, 1000.0);
    let pct = round((current - baseline) / baseline * 100.0, 100.0);
    let sign = if ms > 0.0 { "+" } else { "" };
    json!({
        "delta_ms": ms, "delta_pct": pct,
        "display": format!("{sign}{}% ({sign}{} ms)", fixed(pct, 1), fixed(ms, 1)),
    })
}

fn phase_rank(reports: &Reports, filter: impl Fn(&Value) -> bool, limit: usize) -> Vec<Value> {
    let mut totals: BTreeMap<_, f64> = BTreeMap::new();
    let mut cli = 0.0;
    for report in reports.values() {
        for row in rows(&report["results"]).iter().filter(|row| filter(row)) {
            cli += row["cli_total_ms"]["median"].as_f64().unwrap_or_default();
            for phase in rows(&row["phases"]) {
                *totals.entry(text(&phase["phase"])).or_default() +=
                    phase["self_ms"].as_f64().unwrap_or_default();
            }
        }
    }
    let mut phases: Vec<_> = totals
        .into_iter()
        .map(|(phase, ms)| (phase, round(ms, 1000.0), ms))
        .collect();
    phases.sort_by(|(left, a, _), (right, b, _)| b.total_cmp(a).then_with(|| left.cmp(right)));
    phases
        .into_iter()
        .take(limit)
        .map(|(phase, rounded, ms)| {
            let share = if cli > 0.0 {
                round(ms / cli * 100.0, 100.0)
            } else {
                0.0
            };
            json!({"phase": phase, "sum_self_ms": rounded, "share_pct": share})
        })
        .collect()
}

fn row_key(row: &Value) -> [&str; 3] {
    [
        text(&row["project"]),
        text(&row["command"]),
        text(&row["mode"]),
    ]
}

fn index_reports(reports: &Reports) -> BTreeMap<&str, BTreeMap<[&str; 3], &Value>> {
    reports
        .iter()
        .map(|(label, report)| {
            (
                label.as_str(),
                rows(&report["results"])
                    .iter()
                    .map(|row| (row_key(row), row))
                    .collect(),
            )
        })
        .collect()
}

fn matrix_row(
    key: [&str; 3],
    labels: &[&str],
    current: &BTreeMap<&str, BTreeMap<[&str; 3], &Value>>,
    baseline: &BTreeMap<&str, BTreeMap<[&str; 3], &Value>>,
) -> Result<Value> {
    let [project, command, mode] = key;
    let mut cells = Map::new();
    for &label in labels {
        let Some(row) = current[label].get(&key) else {
            continue;
        };
        let wall = row["wall_ms"]["median"]
            .as_f64()
            .ok_or("missing benchmark wall median")?;
        let cli = row["cli_total_ms"]["median"]
            .as_f64()
            .ok_or("missing benchmark CLI median")?;
        let before = baseline
            .get(label)
            .and_then(|report| report.get(&key))
            .copied()
            .unwrap_or(&Value::Null);
        let mut cell = json!({"wall_ms": wall, "cli_total_ms": cli});
        if let Some(overhead) = row.get("startup_overhead_ms") {
            cell["startup_overhead_ms"] = overhead.clone();
        }
        cell["wall_vs_main"] = delta(wall, before["wall_ms"]["median"].as_f64());
        cell["cli_vs_main"] = delta(cli, before["cli_total_ms"]["median"].as_f64());
        if let Some(phases) = row.get("top_phases") {
            cell["top_phases"] = phases.clone();
        }
        cells.insert(label.to_owned(), cell);
    }
    Ok(json!({"project": project, "command": command, "mode": mode, "cells": cells}))
}

fn combine(current: &Reports, baseline: &Reports, generated_at: &str) -> Result<Value> {
    let mut labels: Vec<_> = current.keys().map(String::as_str).collect();
    labels.sort_by(|a, b| rank_os(a).cmp(&rank_os(b)).then_with(|| a.cmp(b)));
    let current_index = index_reports(current);
    let baseline_index = index_reports(baseline);
    let mut matrix = Vec::new();
    let mut seen = BTreeSet::new();
    let mut per_command = Map::new();
    for label in &labels {
        for row in rows(&current[*label]["results"]) {
            let key = row_key(row);
            if seen.insert(key) {
                matrix.push(matrix_row(key, &labels, &current_index, &baseline_index)?);
                let name = key[1];
                if !per_command.contains_key(name) {
                    per_command.insert(
                        name.to_owned(),
                        json!(phase_rank(current, |row| row["command"] == name, 3)),
                    );
                }
            }
        }
    }
    let first = &current[labels[0]];
    let baseline_sha = baseline
        .values()
        .next()
        .map(|report| report["git_sha"].as_str().unwrap_or("unknown"));
    let os_reports: Reports = labels
        .iter()
        .map(|&label| (label.to_owned(), current[label].clone()))
        .collect();
    Ok(json!({
        "schema": COMBINED, "generated_at": generated_at,
        "git_sha": first["git_sha"].as_str().unwrap_or("unknown"),
        "baseline_git_sha": baseline_sha, "os_labels": labels, "projects": rows(&first["projects"]),
        "matrix": matrix, "top_phases_all_commands": phase_rank(current, |_| true, 10),
        "top_phases_core_commands": phase_rank(current, |row| CORE.contains(&text(&row["command"])), 10),
        "per_command_top_phases": per_command, "os_reports": os_reports,
    }))
}

fn markdown(report: &Value) -> String {
    let baseline = report["baseline_git_sha"]
        .as_str()
        .filter(|sha| !sha.is_empty());
    let labels: Vec<_> = rows(&report["os_labels"]).iter().map(text).collect();
    let mut out = format!(
        "# Lekalo CLI Performance Report (Issue #203)\n\n- **Commit**: `{}`\n- **Baseline (`main`)**: {}\n- **OS runners**: {}\n\n## Command × Project × OS Matrix (median wall / CLI ms)\n\n",
        text(&report["git_sha"]), baseline.map_or_else(|| "_none yet (first baseline run)_".to_owned(), |sha| format!("`{sha}`")),
        labels.iter().map(|label| format!("`{label}`")).collect::<Vec<_>>().join(", "),
    );
    let mut headings = Vec::new();
    for label in &labels {
        headings.push(format!("{label} wall / cli (ms)"));
        if baseline.is_some() {
            headings.push(format!("{label} vs main"));
        }
    }
    writeln!(
        out,
        "| Project | Command | Mode | {} |",
        headings.join(" | ")
    )
    .unwrap();
    writeln!(
        out,
        "|---|---|---|{}|",
        vec!["---:"; headings.len()].join("|")
    )
    .unwrap();
    for row in rows(&report["matrix"]) {
        let mut columns = Vec::new();
        for label in &labels {
            let cell = &row["cells"][*label];
            columns.push(if cell.is_null() {
                "-".to_owned()
            } else {
                format!(
                    "{} / {}",
                    fixed(cell["wall_ms"].as_f64().unwrap(), 1),
                    fixed(cell["cli_total_ms"].as_f64().unwrap(), 1)
                )
            });
            if baseline.is_some() {
                columns.push(
                    cell["wall_vs_main"]["display"]
                        .as_str()
                        .unwrap_or("-")
                        .to_owned(),
                );
            }
        }
        let [project, command, mode] = row_key(row);
        writeln!(
            out,
            "| `{project}` | `{command}` | `{mode}` | {} |",
            columns.join(" | ")
        )
        .unwrap();
    }

    for (heading, field, share) in [
        (
            "All Commands (exclusive self time)",
            "top_phases_all_commands",
            "Share of CLI total",
        ),
        (
            "Core Commands (`load`, `validate`, `inspect`, `impact`, `context`)",
            "top_phases_core_commands",
            "Share of core CLI total",
        ),
    ] {
        writeln!(out, "\n## Top-3 Most Expensive Phases — {heading}\n\n| Rank | Phase | Sum median self ms (all OS) | {share} |\n|---:|---|---:|---:|").unwrap();
        for (index, phase) in rows(&report[field]).iter().take(5).enumerate() {
            writeln!(
                out,
                "| {} | `{}` | {} | {}% |",
                index + 1,
                text(&phase["phase"]),
                fixed(phase["sum_self_ms"].as_f64().unwrap(), 2),
                fixed(phase["share_pct"].as_f64().unwrap(), 2),
            )
            .unwrap();
        }
    }

    out.push_str("\n## Per-Command Top-3 Phases\n\n| Command | #1 phase | #2 phase | #3 phase |\n|---|---|---|---|\n");
    for (command, phases) in report["per_command_top_phases"].as_object().unwrap() {
        let columns = (0..3)
            .map(|index| {
                rows(phases).get(index).map_or_else(
                    || "-".to_owned(),
                    |phase| {
                        format!(
                            "`{}` ({}%)",
                            text(&phase["phase"]),
                            fixed(phase["share_pct"].as_f64().unwrap(), 1)
                        )
                    },
                )
            })
            .collect::<Vec<_>>();
        writeln!(out, "| `{command}` | {} |", columns.join(" | ")).unwrap();
    }
    out
}

#[derive(Default)]
struct Options {
    inputs: Vec<PathBuf>,
    input_dir: Option<PathBuf>,
    baseline: Vec<PathBuf>,
    baseline_dir: Option<PathBuf>,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
}

fn options(args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        let label = flag.to_string_lossy();
        let mut value = || -> Result<PathBuf> {
            Ok(PathBuf::from(
                args.next()
                    .ok_or_else(|| format!("Missing value for {label}"))?,
            ))
        };
        match label.as_ref() {
            "--input" => options.inputs.push(value()?),
            "--input-dir" => options.input_dir = Some(value()?),
            "--baseline" => options.baseline.push(value()?),
            "--baseline-dir" => options.baseline_dir = Some(value()?),
            "--out-json" => options.json = Some(value()?),
            "--out-md" => options.markdown = Some(value()?),
            _ => return Err(format!("Unknown argument: {label}").into()),
        }
    }
    Ok(options)
}

fn write(path: &Path, input: &str) -> Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    Ok(fs::write(path, input)?)
}

fn run() -> Result<()> {
    let mut options = options(env::args_os().skip(1))?;
    if let Some(directory) = options.input_dir {
        options.inputs.extend(collect_json(&directory)?);
    }
    let current = load_reports(&options.inputs)?;
    if current.is_empty() {
        return Err("No lekalo.perf-baseline/v1 input reports found".into());
    }
    if let Some(directory) = options.baseline_dir {
        options.baseline.extend(collect_json(&directory)?);
    }
    let baseline = load_reports(&options.baseline)?;
    let timestamp = format!("{:.3}", jiff::Timestamp::now());
    let combined = combine(&current, &baseline, &timestamp)?;
    if let Some(path) = &options.json {
        write(
            path,
            &format!("{}\n", serde_json::to_string_pretty(&combined)?),
        )?;
    }
    if let Some(path) = &options.markdown {
        write(path, &markdown(&combined))?;
    } else if options.json.is_none() {
        print!("{}", markdown(&combined));
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(scale: f64, sha: &str) -> Value {
        let row = |command, wall, cli, overhead, phases| {
            json!({
                "project": "large", "command": command, "mode": "cold",
                "wall_ms": {"median": wall}, "cli_total_ms": {"median": cli},
                "startup_overhead_ms": overhead, "phases": phases, "top_phases": [],
            })
        };
        json!({
            "schema": BASELINE,
            "git_sha": sha,
            "projects": [{"id": "large", "source": "synthetic:20m-141f", "yamlFiles": 141, "yamlBytes": 180000, "symbol": "mod_10.item"}],
            "results": [
                row("validate", 100.0 * scale, 90.0 * scale, 10.0 * scale, json!([
                    {"phase": "parse.yaml", "self_ms": 50.0 * scale},
                    {"phase": "ir.compile", "self_ms": 25.0 * scale},
                    {"phase": "fs.read_files", "self_ms": 13.0 * scale},
                ])),
                row("scan", 300.0 * scale, 290.0 * scale, 10.0 * scale, json!([
                    {"phase": "scan.adapter_exchange", "self_ms": 220.0 * scale},
                    {"phase": "parse.yaml", "self_ms": 50.0 * scale},
                ])),
            ],
        })
    }

    #[test]
    fn aggregates_three_operating_systems_and_an_older_main_run() -> Result<()> {
        let current = Reports::from_iter([
            ("windows-latest".into(), artifact(2.0, "head111")),
            ("ubuntu-26.04".into(), artifact(1.0, "head111")),
            ("macos-latest".into(), artifact(1.2, "head111")),
        ]);
        let baseline = Reports::from_iter([
            ("ubuntu-26.04".into(), artifact(1.25, "main000")),
            ("macos-latest".into(), artifact(1.2, "main000")),
            ("windows-latest".into(), artifact(2.0, "main000")),
        ]);
        let report = combine(&current, &baseline, "2026-01-01T00:00:00.000Z")?;
        assert_eq!(
            report["os_labels"],
            json!(["ubuntu-26.04", "macos-latest", "windows-latest"])
        );
        assert_eq!(report["baseline_git_sha"], "main000");
        let validate = &report["matrix"][0];
        assert_eq!(validate["command"], "validate");
        assert_eq!(
            validate["cells"]["ubuntu-26.04"]["wall_vs_main"]["delta_pct"].as_f64(),
            Some(-20.0)
        );
        assert_eq!(
            report["top_phases_all_commands"][0]["phase"],
            "scan.adapter_exchange"
        );
        assert_eq!(report["top_phases_core_commands"][0]["phase"], "parse.yaml");

        let output = markdown(&report);
        for expected in [
            "Command × Project × OS Matrix",
            "-20.0%",
            "`scan.adapter_exchange`",
            "`parse.yaml`",
        ] {
            assert!(output.contains(expected), "missing {expected}");
        }
        Ok(())
    }

    #[test]
    fn preserves_legacy_decimal_rounding() {
        assert_eq!(fixed(10.25, 1), "10.3");
        assert_eq!(fixed(-10.25, 1), "-10.3");
        assert_eq!(fixed(1.15, 1), "1.1");
        assert_eq!(fixed(-0.0, 1), "0.0");
        assert_eq!(delta(3.0, Some(0.0))["display"], "n/a");
    }
}
