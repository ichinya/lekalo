use super::workspace::{elapsed, search, Workspace};
use super::{require, CORE};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::Instant;

const BUDGET: u64 = 4000;
const FILES: usize = 10;
const BYTES: u64 = 64 * 1024;
const STORE: &str = "crates/lekalo-core/src/run_history/store.rs";
const TESTS: &str = "crates/lekalo-core/src/run_history/tests.rs";
const REGRESSION: &str = "recovery_quarantines_records_whose_column_and_body_ids_diverge";

struct Task {
    id: &'static str,
    question: &'static str,
    expected: &'static str,
    symbol: &'static str,
    needles: &'static [&'static str],
    query: &'static str,
    anchors: &'static [&'static str],
}

const TASKS: &[Task] = &[
    Task {
        id: "custody-read-verification",
        question: "where does the history store re-verify record custody at read time",
        expected: STORE,
        symbol: "check_frozen_refs",
        needles: &["record-digest", "record_digest"],
        query: "check_frozen_refs",
        anchors: &["record-digest", "custody"],
    },
    Task {
        id: "recovery-quarantine",
        question: "where does recovery quarantine records whose column and body ids diverge",
        expected: STORE,
        symbol: "quarantined_runs",
        needles: &["quarantined"],
        query: "quarantined",
        anchors: &["quarantin"],
    },
    Task {
        id: "quarantine-regression-test",
        question: "which test proves the column and body id divergence quarantine",
        expected: TESTS,
        symbol: REGRESSION,
        needles: &[REGRESSION],
        query: REGRESSION,
        anchors: &[REGRESSION],
    },
];

struct Search {
    hits: Vec<String>,
    files: usize,
    bytes: u64,
}

impl Search {
    fn visit(&mut self, root: &Path, directory: &Path, needle: &str) -> Result<()> {
        let mut entries = fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if self.files == FILES || self.bytes >= BYTES {
                break;
            }
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                self.visit(root, &path, needle)?;
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                self.files += 1;
                let mut bytes = Vec::new();
                fs::File::open(&path)?
                    .take(BYTES - self.bytes)
                    .read_to_end(&mut bytes)?;
                self.bytes += bytes.len() as u64;
                if String::from_utf8_lossy(&bytes).contains(needle) {
                    self.hits.push(
                        path.strip_prefix(root)?
                            .to_string_lossy()
                            .replace('\\', "/"),
                    );
                }
            }
        }
        Ok(())
    }
}

fn baseline(root: &Path, task: &Task) -> Result<Vec<String>> {
    let mut hits = Vec::new();
    let mut seen = BTreeSet::new();
    for needle in task.needles {
        let mut result = Search {
            hits: Vec::new(),
            files: 0,
            bytes: 0,
        };
        result.visit(root, &root.join("crates"), needle)?;
        hits.extend(
            result
                .hits
                .into_iter()
                .filter(|hit| seen.insert(hit.clone())),
        );
    }
    Ok(hits)
}

#[derive(Default)]
pub(super) struct Retrieval {
    pub(super) rows: Vec<Value>,
    pub(super) baseline_ms: Vec<u64>,
    pub(super) codegraph_ms: Vec<u64>,
    pub(super) coverage_baseline: Vec<bool>,
    pub(super) coverage_codegraph: Vec<bool>,
    pub(super) context_bytes: Vec<u64>,
    pub(super) unresolved: Option<u64>,
}

pub(super) fn tasks() -> Vec<&'static str> {
    TASKS.iter().map(|task| task.id).collect()
}

pub(super) fn run(workspace: &Workspace<'_>, repetitions: usize) -> Result<Retrieval> {
    let mut results = Retrieval::default();
    for rep in 0..repetitions {
        for task in TASKS {
            let started = Instant::now();
            let hits = baseline(&workspace.core, task)?;
            let baseline_ms = elapsed(started);
            let covered = hits.iter().any(|hit| hit == task.expected);
            results.baseline_ms.push(baseline_ms);

            let started = Instant::now();
            let response = workspace.mcp(&[
                ("workspace_context", json!({})),
                search(task.query, 10),
                (
                    "codegraph_context",
                    json!({"task": task.question, "project": CORE, "budget": BUDGET}),
                ),
                ("codegraph_status", json!({"project": CORE})),
            ])?;
            let codegraph_ms = elapsed(started);
            results.codegraph_ms.push(codegraph_ms);
            require(
                response[..3].iter().all(|result| !result.denied),
                "scoped-retrieval-denied",
            )?;
            let search = &response[1].value;
            let search_hits = search
                .as_array()
                .or_else(|| search["results"].as_array())
                .or_else(|| search["nodes"].as_array())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let serialized = serde_json::to_string(search_hits)?;
            let found_symbol = serialized.contains(task.symbol);
            let symbols = if found_symbol {
                vec![task.symbol]
            } else {
                Vec::new()
            };
            let context = &response[2].text;
            let anchors = task
                .anchors
                .iter()
                .copied()
                .filter(|anchor| context.contains(anchor) || serialized.contains(anchor))
                .collect::<Vec<_>>();
            let bytes = context.len();
            results.context_bytes.push(bytes as u64);
            let filename = task.expected.rsplit('/').next().expect("scope file");
            let graph_covered = found_symbol
                && (serialized.contains(task.expected) || serialized.contains(filename));
            let unresolved = response[3].value["unresolved_ref_count"].as_u64();
            if unresolved.is_some() {
                results.unresolved = unresolved;
            }
            if rep + 1 == repetitions {
                results.coverage_baseline.push(covered);
                results.coverage_codegraph.push(graph_covered);
            }
            results.rows.push(json!({
                "rep": rep, "task": task.id, "baseMs": baseline_ms, "baseHits": hits, "baseCovered": covered,
                "cgMs": codegraph_ms, "cgCovered": graph_covered, "searchSymbolsFound": symbols,
                "contextAnchorsFound": anchors, "contextBytes": bytes, "searchResultCount": search_hits.len(),
                "unresolvedRefCount": unresolved,
            }));
        }
    }
    Ok(results)
}
