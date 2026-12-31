//! Issue #208: Parallel loader and file fingerprinting benchmarks with exact
//! output determinism checks for each requested thread count.
mod perf_output;

use lekalo_ci::external_cache::physical;
use lekalo_ci::fixture_process::run_with_limit;
use lekalo_ci::{require, sha256, Result};
use perf_output::{fixed, round, write};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};
use std::{env, fs, io};

const TITLE: &str =
    "# Issue #208 Parallel Scaling Benchmark (1,000 & 10,000 files × 1/2/4/8 threads)";
const TIME: &str = "/usr/bin/time";
const NO_CACHE: &[&str] = &["--json", "--no-cache", "load"];
const LOAD: &[&str] = &["--json", "load"];
const OBSERVE: &[&str] = &["--json", "observe", "check"];
const INITIALIZE: &[&str] = &["--json", "observe", "update", "--scan", "scan.json"];
const PARSE: &[&str] = &[
    "fs.structure_validate",
    "fs.read_files",
    "parse.yaml",
    "loader.normalize",
];
const COLD_PHASES: &[&str] = &[
    "fs.read_files",
    "cache.hash",
    "parse.yaml",
    "cache.snapshot_encode",
    "cache.sqlite_write",
];
const WARM_PHASES: &[&str] = &[
    "fs.read_files",
    "cache.hash",
    "cache.sqlite_read",
    "cache.snapshot_decode",
    "loader.normalize",
];
const FINGERPRINT: &[&str] = &["observed.fingerprint"];
const MAX_OUTPUT: u64 = 128 * 1024 * 1024;

fn store(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    if let Some(directory) = path
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
    {
        fs::create_dir_all(directory)?;
    }
    fs::write(path, content)?;
    Ok(())
}

fn model(path: &Path, modules: usize) -> Result<usize> {
    store(
        &path.join("lekalo/project.yaml"),
        format!(
            r#"schema_version: "0.2.16"
definitions:
  - id: scale_par
    kind: project
    version: 1
    description: "Synthetic {modules}-module benchmark project"
"#
        ),
    )?;
    for index in 0..modules {
        let slug = format!("m_{index:04}");
        let directory = path.join("lekalo/modules").join(&slug);
        let mut imports = String::new();
        let mut parent = String::new();
        if index > 0 {
            let previous = format!("m_{:04}", index - 1);
            imports = format!("    imports:\n      - \"{previous}\"\n");
            parent = format!("      - name: prev_id\n        type: \"{previous}.id?\"\n");
        }
        let files = [
            (
                "module.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}
    kind: module
    version: 1
    description: "Module {slug}"
{imports}"#
                ),
            ),
            (
                "entities.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}.id
    kind: scalar
    version: 1
    description: "ID"
    base: uuid
    visibility: project
  - id: {slug}.name
    kind: scalar
    version: 1
    description: "Name"
    base: string
    visibility: project
  - id: {slug}.item
    kind: entity
    version: 1
    description: "Item"
    visibility: project
    fields:
      - name: id
        type: "{slug}.id"
        required: true
      - name: name
        type: "{slug}.name"
        required: true
{parent}    identity:
      - id
"#
                ),
            ),
            (
                "commands.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}.eff
    kind: effect
    version: 1
    description: "Eff"
    operation: create
    entity: "{slug}.item"
    emits:
      - "{slug}.evt"
  - id: {slug}.cmd
    kind: command
    version: 1
    description: "Cmd"
    input:
      - name: id
        type: "{slug}.id"
        required: true
    effects:
      - "{slug}.eff"
"#
                ),
            ),
            (
                "queries.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}.qry
    kind: query
    version: 1
    description: "Qry"
    reads:
      - "{slug}.item"
    returns:
      ref: "{slug}.item"
"#
                ),
            ),
            (
                "events.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}.evt
    kind: event
    version: 1
    description: "Evt"
    payload:
      - name: id
        type: "{slug}.id"
        required: true
"#
                ),
            ),
            (
                "policies.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}.pol
    kind: policy
    version: 1
    description: "Pol"
    applies_to:
      - "{slug}.cmd"
    decision: deny
"#
                ),
            ),
            (
                "scenarios.yaml",
                format!(
                    r#"schema_version: "0.2.16"
definitions:
  - id: {slug}.scn
    kind: scenario
    version: 1
    description: "Scn"
    summary: "Covers cmd"
    covers:
      - "{slug}.cmd"
      - "{slug}.evt"
"#
                ),
            ),
        ];
        for (name, contents) in files {
            store(&directory.join(name), contents)?;
        }
    }
    Ok(modules * 7 + 1)
}

fn sources(path: &Path, count: usize) -> Result<()> {
    for (name, contents) in [
        (
            "lekalo/project.yaml",
            r#"schema_version: "0.2.16"
definitions:
  - id: obs_scale
    kind: project
    version: 1
    description: "Observed source fingerprinting benchmark"
"#,
        ),
        (
            "lekalo/modules/core/module.yaml",
            r#"schema_version: "0.2.16"
definitions:
  - id: core
    kind: module
    version: 1
    description: "Core module"
"#,
        ),
        (
            "lekalo/modules/core/entities.yaml",
            r#"schema_version: "0.2.16"
definitions:
  - id: core.id
    kind: scalar
    version: 1
    description: "ID"
    base: string
"#,
        ),
    ] {
        store(&path.join(name), contents)?;
    }
    let padding = format!("// {}\n", "x".repeat(72)).repeat(24);
    let mut symbols = Vec::with_capacity(count);
    for index in 0..count {
        let relative = format!("src/b{:02}/f{index:04}.ts", index / 250);
        let body = format!("export const v_{index} = {index};\n{padding}");
        store(&path.join(&relative), &body)?;
        symbols.push(json!({
            "id":format!("core.s_{index}"),"kind":"scalar","stableKey":format!("k{index}"),
            "location":{"path":relative,"line":1},"fingerprint":format!("sha256:{}",sha256(body.as_bytes())),
            "mappingConfidence":"high","evidence":{},
        }));
    }
    let scan = json!({
        "schemaVersion":"lekalo/observed-scan/v0.2.16",
        "adapter":{"id":"bench-scanner","version":"0.2.16","digest":null},
        "project":"obs_scale","revision":"sha256:0e260666954d4e626a2971a25ace7d87782aa13ec167995a2b0ce450254c6e61",
        "symbols":symbols,"endpoints":[],"schemas":[],
    });
    store(&path.join("scan.json"), serde_json::to_vec(&scan)?)
}

#[derive(Deserialize)]
struct Trace {
    total_ms: f64,
    phases: Vec<Phase>,
}

#[derive(Deserialize)]
struct Phase {
    phase: String,
    self_ms: f64,
}

struct Measurement {
    stdout: String,
    stderr: String,
    wall_ms: f64,
    trace: Option<Trace>,
    rss_kb: Option<f64>,
}

struct Case<'a> {
    label: &'a str,
    args: &'a [&'a str],
    phases: &'a [&'a str],
    cold: bool,
    iterations: usize,
}

struct Bench<'a> {
    binary: &'a Path,
    work: &'a Path,
    threads: &'a [usize],
    rss: bool,
}

impl Bench<'_> {
    fn run(
        &self,
        project: &Path,
        args: &[&str],
        jobs: usize,
        capture: bool,
    ) -> Result<Measurement> {
        let trace_file = self.work.join("trace.json");
        let rss_file = self.work.join("peak-rss.txt");
        let mut command = if capture && self.rss {
            let mut measure = Command::new(TIME);
            measure
                .args(["-f", "%M", "-o"])
                .arg(&rss_file)
                .arg(self.binary);
            measure
        } else {
            Command::new(self.binary)
        };
        command
            .current_dir(project)
            .args(args)
            .env("LEKALO_JOBS", jobs.to_string())
            .env_remove("LEKALO_PROJECT")
            .env_remove("LEKALO_TIMINGS")
            .env_remove("LEKALO_THREADS")
            .env_remove("LEKALO_TIMINGS_FILE");
        if capture {
            command.env("LEKALO_TIMINGS_FILE", &trace_file);
        }
        let start = Instant::now();
        let result = run_with_limit(&mut command, Duration::from_secs(180), MAX_OUTPUT)?;
        let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
        require(
            result.status.success(),
            format!(
                "lekalo {} failed with {} (jobs={jobs}): {}",
                args.join(" "),
                result.status,
                String::from_utf8_lossy(&result.stderr)
                    .chars()
                    .take(600)
                    .collect::<String>()
            ),
        )?;
        let trace = if capture {
            let trace = serde_json::from_slice(&fs::read(&trace_file)?)?;
            fs::remove_file(trace_file)?;
            Some(trace)
        } else {
            None
        };
        let rss_kb = if capture && self.rss && rss_file.is_file() {
            let size = fs::read_to_string(&rss_file)?
                .trim()
                .parse::<u64>()
                .ok()
                .map(|size| size as f64);
            fs::remove_file(rss_file)?;
            size
        } else {
            None
        };
        Ok(Measurement {
            stdout: sha256(&result.stdout),
            stderr: sha256(&result.stderr),
            wall_ms,
            trace,
            rss_kb,
        })
    }

    fn measure(&self, project: &Path, case: Case<'_>) -> Result<Value> {
        let mut rows = Vec::new();
        let mut digests = None;
        let mut baseline = None;
        for &jobs in self.threads {
            let mut walls = Vec::new();
            let mut times = Vec::new();
            let mut rss = Vec::new();
            let mut phase_times: Vec<Vec<f64>> = case.phases.iter().map(|_| Vec::new()).collect();
            for _ in 0..case.iterations {
                if case.cold {
                    match fs::remove_dir_all(project.join(".lekalo/cache")) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                let Measurement {
                    stdout,
                    stderr,
                    wall_ms,
                    trace,
                    rss_kb,
                } = self.run(project, case.args, jobs, true)?;
                let signatures = (stdout, stderr);
                let initial = digests.get_or_insert_with(|| signatures.clone());
                require(
                    initial == &signatures,
                    format!(
                        "Determinism violation on {} at LEKALO_JOBS={jobs}",
                        case.label
                    ),
                )?;
                let trace = trace.expect("Measured run has CLI timing");
                walls.push(wall_ms);
                times.push(trace.total_ms);
                rss.extend(rss_kb);
                for (phase, bucket) in case.phases.iter().zip(&mut phase_times) {
                    let duration = trace
                        .phases
                        .iter()
                        .find(|row| row.phase == *phase)
                        .map_or(0.0, |phase| phase.self_ms);
                    bucket.push(duration);
                }
            }
            let wall = round(median(&mut walls), 100.0);
            let cli = round(median(&mut times), 100.0);
            let (base_wall, base_cli) = *baseline.get_or_insert((wall, cli));
            let phases: Map<_, _> = case
                .phases
                .iter()
                .zip(&mut phase_times)
                .map(|(&phase, values)| (phase.to_owned(), number(round(median(values), 100.0))))
                .collect();
            let peak = if rss.is_empty() {
                Value::Null
            } else {
                number(round(median(&mut rss) / 1024.0, 100.0))
            };
            rows.push(json!({
                "jobs":jobs,"wall_ms":number(wall),"cli_ms":number(cli),
                "speedup_wall":number(speedup(base_wall,wall)),"speedup_cli":number(speedup(base_cli,cli)),
                "peak_rss_mb":peak,"phases":phases,
            }));
        }
        Ok(json!({"label":case.label,"deterministic":true,"trackedPhases":case.phases,"rows":rows}))
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.0
    }
}

fn speedup(baseline: f64, measured: f64) -> f64 {
    if baseline > 0.0 {
        round(baseline / measured, 100.0)
    } else {
        1.0
    }
}

fn number(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value <= (1_u64 << 53) as f64 {
        json!(value as u64)
    } else {
        json!(value)
    }
}

struct Options {
    binary: PathBuf,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
    iterations: usize,
    threads: Vec<usize>,
    sizes: Vec<String>,
}

impl Options {
    fn parse() -> Result<Self> {
        let suffix = env::consts::EXE_SUFFIX;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let default = root.join("target/release").join(format!("lekalo{suffix}"));
        let mut options = Self {
            binary: env::var_os("LEKALO_BIN")
                .map(PathBuf::from)
                .unwrap_or(default),
            json: None,
            markdown: None,
            iterations: 3,
            threads: vec![1, 2, 4, 8],
            sizes: vec!["1k".into(), "10k".into()],
        };
        let mut args = env::args_os().skip(1);
        while let Some(flag) = args.next() {
            let name = flag.to_str().ok_or("Invalid benchmark option")?;
            let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
            match name {
                "--bin" => options.binary = value.into(),
                "--out-json" => options.json = Some(value.into()),
                "--out-md" => options.markdown = Some(value.into()),
                "--iterations" => {
                    options.iterations = value.to_str().ok_or("Invalid iteration count")?.parse()?
                }
                "--threads" => {
                    options.threads = value
                        .to_str()
                        .ok_or("Invalid thread counts")?
                        .split(',')
                        .map(str::parse)
                        .collect::<std::result::Result<_, _>>()?
                }
                "--sizes" => {
                    options.sizes = value
                        .to_str()
                        .ok_or("Invalid sizes")?
                        .split(',')
                        .filter(|size| !size.is_empty())
                        .map(str::to_owned)
                        .collect()
                }
                _ => return Err(format!("Unknown argument: {name}").into()),
            }
        }
        require(
            options.iterations > 0
                && !options.threads.is_empty()
                && options.threads.iter().all(|&count| count > 0),
            "Positive iteration and thread counts required",
        )?;
        require(
            !options.sizes.is_empty()
                && options
                    .sizes
                    .iter()
                    .all(|size| matches!(size.as_str(), "1k" | "10k")),
            "Sizes must be 1k and/or 10k",
        )?;
        options.binary = std::path::absolute(options.binary)?;
        require(
            options.binary.is_file(),
            format!("Binary not found: {}", options.binary.display()),
        )?;
        Ok(options)
    }
}

fn workloads(bench: &Bench<'_>, options: &Options) -> Result<Vec<Value>> {
    let mut outputs = Vec::new();
    if options.sizes.iter().any(|size| size == "1k") {
        let model_root = bench.work.join("model-1k");
        let files = model(&model_root, 143)?;
        let project = physical(&model_root)?;
        for (operation, args, phases, cold) in [
            ("load --no-cache", NO_CACHE, PARSE, false),
            ("load (cold cache)", LOAD, COLD_PHASES, true),
            ("load (warm cache)", LOAD, WARM_PHASES, false),
        ] {
            if operation == "load (warm cache)" {
                bench.run(&project, LOAD, 1, false)?;
            }
            outputs.push(bench.measure(
                &project,
                Case {
                    label: &format!("model-1k ({files} YAML) — {operation}"),
                    args,
                    phases,
                    cold,
                    iterations: options.iterations,
                },
            )?);
        }
        let path = bench.work.join("sources-1k");
        sources(&path, 1000)?;
        let project = physical(&path)?;
        bench.run(&project, INITIALIZE, 4, false)?;
        outputs.push(bench.measure(
            &project,
            Case {
                label: "sources-1k (1000 TS files) — observe check",
                args: OBSERVE,
                phases: FINGERPRINT,
                cold: false,
                iterations: options.iterations,
            },
        )?);
    }
    if options.sizes.iter().any(|size| size == "10k") {
        let path = bench.work.join("model-8k");
        let files = model(&path, 1140)?;
        let project = physical(&path)?;
        let iterations = options.iterations.min(3);
        outputs.push(bench.measure(
            &project,
            Case {
                label: &format!(
                    "model-8k ({files} YAML, max under 10k walk cap) — load --no-cache"
                ),
                args: NO_CACHE,
                phases: PARSE,
                cold: false,
                iterations,
            },
        )?);
        let path = bench.work.join("sources-10k");
        sources(&path, 10000)?;
        let project = physical(&path)?;
        bench.run(&project, INITIALIZE, 4, false)?;
        outputs.push(bench.measure(
            &project,
            Case {
                label: "sources-10k (10000 TS files) — observe check",
                args: OBSERVE,
                phases: FINGERPRINT,
                cold: false,
                iterations,
            },
        )?);
    }
    Ok(outputs)
}

fn decimal(value: &Value, precision: usize) -> String {
    value
        .as_f64()
        .map_or_else(|| "Infinity".to_owned(), |value| fixed(value, precision))
}

fn markdown(summary: &Value) -> String {
    let host = &summary["host"];
    let mut output=format!("{TITLE}\n\n- **Host**: `{}/{}`, {} logical CPUs\n- **Determinism (`stdout`/`stderr` byte-identical across 1/2/4/8 threads)**: PASS\n",
        host["platform"].as_str().unwrap(),host["arch"].as_str().unwrap(),host["cpus"]);
    for bench in summary["benchmarks"].as_array().unwrap() {
        let phases: Vec<_> = bench["trackedPhases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|phase| phase.as_str().unwrap())
            .collect();
        let headings = phases
            .iter()
            .map(|phase| format!("`{phase}` (ms)"))
            .collect::<Vec<_>>()
            .join(" | ");
        writeln!(output,"\n## {}\n\n| Threads | Wall ms | CLI ms | Speedup (CLI) | Peak RSS MiB | {headings} |\n|---:|---:|---:|---:|---:|{}",
            bench["label"].as_str().unwrap(),"---:|".repeat(phases.len())).unwrap();
        for row in bench["rows"].as_array().unwrap() {
            let peak = if row["peak_rss_mb"].is_null() {
                "n/a".to_owned()
            } else {
                decimal(&row["peak_rss_mb"], 1)
            };
            let values = phases
                .iter()
                .map(|&phase| decimal(&row["phases"][phase], 2))
                .collect::<Vec<_>>()
                .join(" | ");
            writeln!(
                output,
                "| {} | {} | {} | **{}×** | {peak} | {values} |",
                row["jobs"],
                decimal(&row["wall_ms"], 2),
                decimal(&row["cli_ms"], 2),
                decimal(&row["speedup_cli"], 2)
            )
            .unwrap();
        }
    }
    output
}

fn cpu_count() -> usize {
    if cfg!(target_os = "linux") {
        if let Ok(stat) = fs::read_to_string("/proc/stat") {
            let count = stat
                .lines()
                .filter(|line| {
                    line.strip_prefix("cpu").is_some_and(|tail| {
                        tail.starts_with(|character: char| character.is_ascii_digit())
                    })
                })
                .count();
            if count > 0 {
                return count;
            }
        }
    }
    std::thread::available_parallelism().map_or(1, usize::from)
}

fn run() -> Result<()> {
    let options = Options::parse()?;
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-par-208-")
        .tempdir()?;
    let work = physical(scratch.path())?;
    let bench = Bench {
        binary: &options.binary,
        work: &work,
        threads: &options.threads,
        rss: cfg!(target_os = "linux") && Path::new(TIME).is_file(),
    };
    let cases = workloads(&bench, &options)?;
    let (platform, arch) = lekalo_ci::platform_arch();
    let summary = json!({
        "schema":"lekalo.parallel-bench/v1","generated_at":format!("{:.3}",jiff::Timestamp::now()),
        "host":{"platform":platform,"arch":arch,"cpus":cpu_count()},"benchmarks":cases,
    });
    let text = markdown(&summary);
    if let Some(path) = &options.json {
        write(path, &(serde_json::to_string_pretty(&summary)? + "\n"))?;
    }
    if let Some(path) = &options.markdown {
        write(path, &text)?;
    }
    if options.json.is_none() && options.markdown.is_none() {
        print!("{text}");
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
