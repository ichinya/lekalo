//! Reproduce the pinned AI Workspace/CodeGraph context benchmark on isolated public files.
#[path = "benchmark_ai_workspace_context/retrieval.rs"]
mod retrieval;
#[path = "benchmark_ai_workspace_context/workspace.rs"]
mod workspace;

use lekalo_contract_gates::{repository, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use workspace::Workspace;

const CORE: &str = "lekalo-core";
const GROUP: &str = "benchmark-dev";
const PINNED_UPSTREAM: &str = "8fdf818fee757d24e723d657fc5d38614995e557";
const PINNED_BASE: &str = "1d1f14a79e99fba5c02a9ad75a1b9be6875cea27";
const PINNED_HEAD: &str = "3d7cfcfb87576147ec0b43dcc2380ddfeb677193";
const BASE_CHANGES: &[&str] = &[
    "crates/lekalo-core/src/run_history/store.rs",
    "crates/lekalo-core/src/run_history/tests.rs",
    "crates/lekalo-core/src/run_history/mod.rs",
];
const USAGE: &str = "Usage: benchmark-ai-workspace-context --upstream <path> [--reps 5] [--out <dir>] [--upstream-commit COMMIT] [--base-commit COMMIT] [--head-commit COMMIT]";

struct Options {
    binary: PathBuf,
    out: Option<PathBuf>,
    reps: usize,
    upstream: String,
    base: String,
    head: String,
}

fn require(condition: bool, reason: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(reason.into())
    }
}

impl Options {
    fn parse(args: Vec<OsString>) -> Result<Self> {
        require(args.len().is_multiple_of(2), "option-value-required")?;
        let mut options = BTreeMap::<String, OsString>::new();
        for pair in args.chunks_exact(2) {
            let name = pair[0].to_str().ok_or("unknown-option")?;
            require(
                matches!(
                    name,
                    "--upstream"
                        | "--reps"
                        | "--out"
                        | "--upstream-commit"
                        | "--base-commit"
                        | "--head-commit"
                ),
                "unknown-option",
            )?;
            require(
                options.insert(name.into(), pair[1].clone()).is_none(),
                "duplicate-option",
            )?;
        }
        let supplied = options
            .remove("--upstream")
            .or_else(|| env::var_os("AI_WORKSPACE_BIN"));
        let supplied = supplied.ok_or("upstream-required")?;
        let binary = PathBuf::from(supplied);
        require(binary.is_file(), "upstream-required")?;
        let binary = std::path::absolute(binary)?;
        let out = options.remove("--out").map(PathBuf::from);
        let reps = options
            .remove("--reps")
            .map_or(Ok(5), |value| {
                value
                    .to_str()
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or("invalid-repetitions")
            })?
            .max(1);
        let mut commit = |key: &str, default: &str| -> Result<String> {
            let value = options
                .remove(key)
                .map(|value| value.into_string().map_err(|_| "invalid-commit-pin"))
                .transpose()?
                .unwrap_or_else(|| default.to_owned());
            require(
                matches!(value.len(), 40 | 64)
                    && value
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
                "invalid-commit-pin",
            )?;
            Ok(value)
        };
        Ok(Self {
            binary,
            out,
            reps,
            upstream: commit("--upstream-commit", PINNED_UPSTREAM)?,
            base: commit("--base-commit", PINNED_BASE)?,
            head: commit("--head-commit", PINNED_HEAD)?,
        })
    }
}

fn distribution(values: &[u64]) -> Value {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    let median = if sorted.len().is_multiple_of(2) {
        (sorted[middle - 1] + sorted[middle]).div_ceil(2)
    } else {
        sorted[middle]
    };
    json!({"median": median, "range": [sorted[0], sorted[sorted.len() - 1]]})
}

fn write_private(out: &Path, report: &Value) -> Result<()> {
    fs::create_dir_all(out)?;
    let mut file = tempfile::NamedTempFile::new_in(out)?;
    writeln!(file, "{}", serde_json::to_string_pretty(report)?)?;
    file.persist(out.join("raw-runs.json"))?;
    Ok(())
}

fn benchmark(options: &Options) -> Result<Value> {
    let workspace = Workspace::new(&options.binary, &options.head)?;
    let cold = workspace.cold(options.reps)?;
    let warm = workspace.sync(options.reps)?;
    let changed = workspace.change(options.reps)?;
    let retrieval = retrieval::run(&workspace, options.reps)?;
    let deleted = workspace.delete_and_revoke()?;
    let tasks = retrieval::tasks();
    let mut changed_summary = distribution(&changed);
    changed_summary["note"] =
        json!("first sample sees the edit; later samples are the unchanged path on synced bytes");
    let mut baseline_summary = distribution(&retrieval.baseline_ms);
    baseline_summary["samples"] = json!(retrieval.baseline_ms.len());
    let mut codegraph_summary = distribution(&retrieval.codegraph_ms);
    codegraph_summary["samples"] = json!(retrieval.codegraph_ms.len());
    let aggregate = json!({
        "schema": "lekalo/ai-workspace-context-benchmark/v0.6.3",
        "upstreamCommit": options.upstream, "upstreamPackage": "1.5.0",
        "baseCommit": options.base, "headCommit": options.head,
        "changeFiles": BASE_CHANGES, "changeScopeDigest": workspace.digest()?,
        "repetitions": options.reps, "retrievalRepetitions": {"perStrategyPerTask": options.reps, "tasks": tasks.len()},
        "coldReindexMs": distribution(&cold), "warmSyncMs": distribution(&warm), "changedFileSyncMs": changed_summary,
        "retrievalBaselineMs": baseline_summary, "retrievalCodegraphMs": codegraph_summary,
        "coverageBaseline": retrieval.coverage_baseline, "coverageCodegraph": retrieval.coverage_codegraph,
        "expectedSymbolHits": tasks, "returnedContextBytes": distribution(&retrieval.context_bytes),
        "tokenEstimate": "unknown", "unresolvedRefCount": retrieval.unresolved,
        "stalenessAfterEditSurfaced": true, "stalenessResolvesAfterSync": true,
        "deletedFileHandled": deleted, "revokedScopeDenied": {"codegraphSearch": true, "workspaceRead": true},
        "limitations": [
            "regex-parser-provenance", "snippet-free-aggregate", "one-machine-one-run",
            "scratch-copies-only", "process-spawn-dominated",
        ],
    });
    let public = json!({
        "ok": true, "benchmark": "ai-workspace-context", "aggregate": aggregate,
        "rawRowsPrivate": if options.out.is_some() { "private-out-directory" } else { "discarded" },
    });
    let printable = public.to_string().to_ascii_lowercase();
    for forbidden in [
        env::temp_dir().to_string_lossy().to_ascii_lowercase(),
        repository().to_string_lossy().to_ascii_lowercase(),
        r"users\".into(),
        "appdata".into(),
        "bench-consumer".into(),
        r"lekalo-core\".into(),
        "benchmark_private_sentinel".into(),
        "staleprobesym".into(),
    ] {
        require(
            !printable.contains(&forbidden),
            "public-benchmark-privacy-probe",
        )?;
    }
    if let Some(out) = &options.out {
        write_private(
            out,
            &json!({
                "aggregate": aggregate, "rawRows": retrieval.rows, "coldTimings": cold,
                "warmSyncTimings": warm, "changedSyncTimings": changed,
                "retrievalBaselineMs": retrieval.baseline_ms, "retrievalCodegraphMs": retrieval.codegraph_ms,
            }),
        )?;
    }
    Ok(public)
}

fn main() -> ExitCode {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    if args.len() == 1 && matches!(args[0].to_str(), Some("--help" | "-h")) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let report = Options::parse(args).and_then(|options| benchmark(&options));
    match report {
        Ok(report) => {
            println!("{report:#}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            // Keep stdout reserved for aggregate receipts. Operational errors belong on stderr.
            let reason = error.to_string().chars().take(600).collect::<String>();
            let report =
                json!({"ok": false, "benchmark": "ai-workspace-context", "reason": reason});
            eprintln!("{report:#}");
            ExitCode::FAILURE
        }
    }
}
