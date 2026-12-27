//! Measure the checkout CLI on independent cold and warmed project workspaces.
mod perf_output;
mod perf_project;

use lekalo_ci::external_cache::physical;
use lekalo_ci::{fixture_process, platform_arch, Result};
use perf_output::{fixed, round, write};
use perf_project::{copy_tree, stage, Project, ORCHESTRATION_ENTRY};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::time::{Duration, Instant};
use std::{env, fs};
use tempfile::TempDir;

const PROJECTS: &[&str] = &["small", "medium", "large"];
const COMMANDS: &[&str] = &[
    "load", "validate", "inspect", "impact", "context", "scan", "verify",
];
const CACHED: &[&str] = &["load", "validate"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Cold,
    Warm,
    NoCache,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Warm => "warm",
            Self::NoCache => "no_cache",
        }
    }
}

#[derive(Default, Serialize)]
struct Stats {
    count: usize,
    min: f64,
    median: f64,
    mean: f64,
    p95: f64,
    max: f64,
}

fn statistics(samples: &[f64]) -> Stats {
    if samples.is_empty() {
        return Stats::default();
    }
    let count = samples.len();
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = count / 2;
    let median = if count % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    };
    let p95 = (count as f64 * 0.95).ceil() as usize - 1;
    Stats {
        count,
        min: round(sorted[0], 1000.0),
        median: round(median, 1000.0),
        mean: round(sorted.iter().sum::<f64>() / count as f64, 1000.0),
        p95: round(sorted[p95], 1000.0),
        max: round(sorted[count - 1], 1000.0),
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Phase {
    phase: String,
    calls: u64,
    self_ms: f64,
    total_ms: f64,
    pct_self: f64,
    pct_total: f64,
}

#[derive(Deserialize)]
struct Trace {
    schema: String,
    total_ms: f64,
    unaccounted_ms: f64,
    #[serde(default)]
    phases: Vec<Phase>,
}

#[derive(Serialize)]
struct Measurement {
    project: String,
    command: String,
    mode: &'static str,
    iterations: usize,
    wall_ms: Stats,
    cli_total_ms: Stats,
    startup_overhead_ms: f64,
    unaccounted_ms: f64,
    phases: Vec<Phase>,
    top_phases: Vec<Phase>,
}

struct TimingSample {
    wall: f64,
    trace: Trace,
}

fn phases(samples: &[TimingSample]) -> Vec<Phase> {
    let mut buckets: BTreeMap<&str, Vec<&Phase>> = BTreeMap::new();
    for sample in samples {
        for phase in &sample.trace.phases {
            buckets.entry(&phase.phase).or_default().push(phase);
        }
    }
    let mut phases: Vec<_> = buckets
        .into_iter()
        .map(|(name, rows)| {
            let median = |field: fn(&Phase) -> f64| {
                statistics(&rows.iter().map(|row| field(row)).collect::<Vec<_>>()).median
            };
            Phase {
                phase: name.into(),
                calls: round(median(|row| row.calls as f64), 1.0) as u64,
                self_ms: median(|row| row.self_ms),
                total_ms: median(|row| row.total_ms),
                pct_self: round(median(|row| row.pct_self), 100.0),
                pct_total: round(median(|row| row.pct_total), 100.0),
            }
        })
        .collect();
    phases.sort_by(|a, b| {
        b.self_ms
            .total_cmp(&a.self_ms)
            .then_with(|| a.phase.cmp(&b.phase))
    });
    phases
}

fn global_phases(results: &[Measurement]) -> Value {
    let mut totals: BTreeMap<&str, f64> = BTreeMap::new();
    let cli = results
        .iter()
        .map(|row| row.cli_total_ms.median)
        .sum::<f64>();
    for row in results {
        for phase in &row.phases {
            *totals.entry(&phase.phase).or_default() += phase.self_ms;
        }
    }
    let mut ranks: Vec<_> = totals
        .into_iter()
        .map(|(name, ms)| {
            let share = if cli > 0.0 {
                round(ms / cli * 100.0, 100.0)
            } else {
                0.0
            };
            (name, round(ms, 1000.0), share)
        })
        .collect();
    ranks.sort_by(|(left, a, _), (right, b, _)| b.total_cmp(a).then_with(|| left.cmp(right)));
    let phases: Vec<_> = ranks
        .into_iter()
        .take(10)
        .map(|(name, ms, share)| json!({"phase":name,"sum_self_ms":ms,"share_pct":share}))
        .collect();
    json!({"grand_cli_total_ms":round(cli, 1000.0),"phases":phases})
}

struct Executor {
    cli: PathBuf,
    scanner: PathBuf,
    orchestration: PathBuf,
}

impl Executor {
    fn new(root: &Path, binary: Option<PathBuf>) -> Result<Self> {
        let exe = env::consts::EXE_SUFFIX;
        let release = root.join(format!("target/release/lekalo{exe}"));
        let cli = binary.unwrap_or_else(|| {
            if release.is_file() {
                release
            } else {
                root.join(format!("target/debug/lekalo{exe}"))
            }
        });
        if !cli.is_file() {
            return Err(format!(
                "lekalo binary not found at {} (set --bin or LEKALO_BIN)",
                cli.display()
            )
            .into());
        }
        let fixture = |name, variable| -> Result<PathBuf> {
            Ok(match env::var_os(variable) {
                Some(path) => std::path::absolute(path)?,
                None => root.join(format!("target/test-fixtures/debug/{name}{exe}")),
            })
        };
        Ok(Self {
            cli: physical(&cli)?,
            scanner: fixture("typescript-scan-adapter", "LEKALO_TYPESCRIPT_SCAN_FIXTURE")?,
            orchestration: fixture("orchestration-adapter", "LEKALO_ORCHESTRATION_FIXTURE")?,
        })
    }

    fn orchestration_args(&self, args: &mut Vec<OsString>) {
        args.extend([
            "--".into(),
            self.orchestration.as_os_str().into(),
            ORCHESTRATION_ENTRY.into(),
        ]);
    }

    fn command_args(&self, command: &str, project: &Project, mode: Mode) -> Result<Vec<OsString>> {
        let mut args = vec![OsString::from("--json")];
        if mode == Mode::NoCache {
            args.push("--no-cache".into());
        }
        args.push(command.into());
        match command {
            "load" | "validate" => {}
            "inspect" | "impact" => args.push(project.symbol.into()),
            "context" => args.extend([project.symbol, "--budget", "2000"].map(OsString::from)),
            "scan" => {
                if !self.scanner.is_file() {
                    return Err(format!(
                        "Build the typescript-scan-adapter fixture first: {}",
                        self.scanner.display()
                    )
                    .into());
                }
                args.extend(
                    ["--target", "node-typescript", "--profile", "default"].map(OsString::from),
                );
                args.push(self.scanner.as_os_str().into());
            }
            "verify" => {
                args.extend(["--target", "node-typescript"].map(OsString::from));
                self.orchestration_args(&mut args);
            }
            _ => return Err(format!("Unsupported command: {command}").into()),
        }
        Ok(args)
    }

    fn run(&self, dir: &Path, args: &[OsString], timing: Option<&Path>) -> Result<(Output, f64)> {
        let mut command = Command::new(&self.cli);
        command.current_dir(dir).args(args);
        for variable in ["LEKALO_PROJECT", "LEKALO_TIMINGS", "LEKALO_TIMINGS_FILE"] {
            command.env_remove(variable);
        }
        if let Some(path) = timing {
            command.env("LEKALO_TIMINGS_FILE", path);
        }
        let start = Instant::now();
        let output = fixture_process::run_with_limit(
            &mut command,
            Duration::from_secs(25 * 60),
            64 * 1024 * 1024,
        )?;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        if !output.status.success() {
            return Err(format!(
                "lekalo {args:?} failed ({})\nstdout={}\nstderr={}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok((output, elapsed))
    }

    fn prepare_verify(&self, dir: &Path) -> Result<()> {
        if !self.orchestration.is_file() {
            return Err(format!(
                "Build the orchestration-adapter fixture first: {}",
                self.orchestration.display()
            )
            .into());
        }
        let mut lock = vec!["lock".into()];
        self.orchestration_args(&mut lock);
        self.run(dir, &lock, None)?;
        let mut generate = ["--json", "generate", "--target", "node-typescript"]
            .map(OsString::from)
            .to_vec();
        self.orchestration_args(&mut generate);
        self.run(dir, &generate, None)?;
        Ok(())
    }

    fn sample(
        &self,
        workspace: &Workspace,
        args: &[OsString],
        index: usize,
    ) -> Result<TimingSample> {
        let timing = workspace.path.join(format!("trace-{index}.json"));
        let (_, wall) = self.run(&workspace.project, args, Some(&timing))?;
        Ok(TimingSample {
            wall,
            trace: read_trace(&timing)?,
        })
    }
}

struct Workspace {
    _temp: TempDir,
    path: PathBuf,
    project: PathBuf,
}

impl Workspace {
    fn copy(work: &Path, project: &Project) -> Result<Self> {
        let temp = tempfile::Builder::new()
            .prefix("sample-")
            .tempdir_in(work)?;
        let path = physical(temp.path())?;
        let destination = path.join("project");
        fs::create_dir(&destination)?;
        copy_tree(&project.template, &destination)?;
        Ok(Self {
            _temp: temp,
            path,
            project: destination,
        })
    }
}

fn read_trace(path: &Path) -> Result<Trace> {
    let trace: Trace = serde_json::from_slice(
        &fs::read(path)
            .map_err(|error| format!("Expected timing file {}: {error}", path.display()))?,
    )?;
    if trace.schema != "lekalo.timings/v1" {
        return Err(format!("Unknown timing schema: {}", trace.schema).into());
    }
    Ok(trace)
}

fn invariance(executor: &Executor, project: &Project, work: &Path) -> Result<()> {
    let plain = Workspace::copy(work, project)?;
    let traced = Workspace::copy(work, project)?;
    let args = ["--json", "load"].map(OsString::from);
    let (a, _) = executor.run(&plain.project, &args, None)?;
    let path = traced.path.join("invariance.json");
    let (b, _) = executor.run(&traced.project, &args, Some(&path))?;
    read_trace(&path)?;
    if a.status != b.status || a.stdout != b.stdout || a.stderr != b.stderr {
        return Err(format!("Timing invariance check failed on {}", project.id).into());
    }
    Ok(())
}

fn measure(
    executor: &Executor,
    project: &Project,
    command: &str,
    mode: Mode,
    iterations: usize,
    work: &Path,
) -> Result<Measurement> {
    let args = executor.command_args(command, project, mode)?;
    let prepare = || -> Result<Workspace> {
        let workspace = Workspace::copy(work, project)?;
        if command == "verify" {
            executor.prepare_verify(&workspace.project)?;
        }
        Ok(workspace)
    };
    let mut samples = Vec::new();
    if mode == Mode::Cold {
        for index in 0..iterations {
            let workspace = prepare()?;
            samples.push(executor.sample(&workspace, &args, index)?);
        }
    } else {
        let workspace = prepare()?;
        executor.run(&workspace.project, &args, None)?;
        for index in 0..iterations {
            samples.push(executor.sample(&workspace, &args, index)?);
        }
    }
    let wall = statistics(&samples.iter().map(|sample| sample.wall).collect::<Vec<_>>());
    let cli = statistics(
        &samples
            .iter()
            .map(|sample| sample.trace.total_ms)
            .collect::<Vec<_>>(),
    );
    let unaccounted = statistics(
        &samples
            .iter()
            .map(|sample| sample.trace.unaccounted_ms)
            .collect::<Vec<_>>(),
    );
    let phases = phases(&samples);
    let top = phases.iter().take(3).cloned().collect();
    Ok(Measurement {
        project: project.id.clone(),
        command: command.into(),
        mode: mode.label(),
        iterations,
        startup_overhead_ms: round((wall.median - cli.median).max(0.0), 1000.0),
        wall_ms: wall,
        cli_total_ms: cli,
        unaccounted_ms: unaccounted.median,
        phases,
        top_phases: top,
    })
}

fn markdown(report: &Value) -> String {
    let env = &report["environment"];
    let show = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let mut text = format!(
        "# Lekalo CLI Performance Baseline ({})\n\n- **Schema**: `{}`\n- **Commit**: `{}`\n- **Platform**: `{}/{}` ({} CPUs)\n- **Invariance check (stdout/exit)**: {}\n\n## Projects\n\n| Project | Source | YAML files | YAML KiB | Target symbol |\n|---|---|---:|---:|---|\n",
        show(&env["os_label"]), show(&report["schema"]), show(&report["git_sha"]),
        show(&env["platform"]), show(&env["arch"]), env["cpu_count"],
        if report["invariance_verified"] == true { "PASS" } else { "FAIL" },
    );
    for row in report["projects"].as_array().unwrap() {
        writeln!(
            text,
            "| `{}` | `{}` | {} | {} | `{}` |",
            show(&row["id"]),
            show(&row["source"]),
            row["yamlFiles"],
            round(row["yamlBytes"].as_f64().unwrap() / 1024.0, 100.0),
            show(&row["symbol"]),
        )
        .unwrap();
    }
    text.push_str("\n## Command Latency (median ms)\n\n| Project | Command | Mode | Wall ms | CLI ms | Spawn overhead ms | Top phase (% self) |\n|---|---|---|---:|---:|---:|---|\n");
    for row in report["results"].as_array().unwrap() {
        let phase = &row["top_phases"][0];
        let top = if phase.is_object() {
            format!(
                "`{}` ({}%)",
                show(&phase["phase"]),
                phase["pct_self"].as_f64().unwrap()
            )
        } else {
            "-".to_owned()
        };
        writeln!(
            text,
            "| `{}` | `{}` | `{}` | {} | {} | {} | {top} |",
            show(&row["project"]),
            show(&row["command"]),
            show(&row["mode"]),
            fixed(row["wall_ms"]["median"].as_f64().unwrap(), 2),
            fixed(row["cli_total_ms"]["median"].as_f64().unwrap(), 2),
            fixed(row["startup_overhead_ms"].as_f64().unwrap(), 2),
        )
        .unwrap();
    }
    text.push_str("\n## Top Phases Across All Measured Runs (exclusive self time)\n\n| Rank | Phase | Sum median self ms | Share of CLI total |\n|---:|---|---:|---:|\n");
    for (index, phase) in report["global_top_phases"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        writeln!(
            text,
            "| {} | `{}` | {} | {}% |",
            index + 1,
            show(&phase["phase"]),
            fixed(phase["sum_self_ms"].as_f64().unwrap(), 2),
            fixed(phase["share_pct"].as_f64().unwrap(), 2)
        )
        .unwrap();
    }
    text
}

struct Options {
    binary: Option<PathBuf>,
    cold: usize,
    warm: usize,
    projects: Vec<String>,
    commands: Vec<String>,
    label: String,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut options = Options {
        binary: env::var_os("LEKALO_BIN").map(PathBuf::from),
        cold: 3,
        warm: 5,
        projects: PROJECTS.iter().map(|value| (*value).to_owned()).collect(),
        commands: COMMANDS.iter().map(|value| (*value).to_owned()).collect(),
        label: env::var("PERF_OS_LABEL")
            .or_else(|_| env::var("RUNNER_OS"))
            .unwrap_or_else(|_| platform_arch().0.into()),
        json: None,
        markdown: None,
    };
    while let Some(flag) = args.next() {
        let label = flag.to_string_lossy();
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("Missing value for {label}"))
        };
        match label.as_ref() {
            "--bin" => options.binary = Some(std::path::absolute(value()?)?),
            "--out-json" => options.json = Some(PathBuf::from(value()?)),
            "--out-md" => options.markdown = Some(PathBuf::from(value()?)),
            "--cold-iterations" => options.cold = value()?.to_string_lossy().parse()?,
            "--warm-iterations" => options.warm = value()?.to_string_lossy().parse()?,
            "--projects" => {
                options.projects = value()?
                    .to_string_lossy()
                    .split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            "--commands" => {
                options.commands = value()?
                    .to_string_lossy()
                    .split(',')
                    .filter(|v| !v.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            "--label" => options.label = value()?.to_string_lossy().into_owned(),
            _ => return Err(format!("Unknown argument: {label}").into()),
        }
    }
    Ok(options)
}

fn checkout_sha(root: &Path) -> String {
    if let Ok(sha) = env::var("GITHUB_SHA") {
        if !sha.is_empty() {
            return sha;
        }
    }
    fixture_process::git(root, &["rev-parse", "HEAD"], "perf-revision")
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .unwrap_or_else(|_| "unknown".to_owned())
}

fn run() -> Result<()> {
    let options = options(env::args_os().skip(1))?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let executor = Executor::new(root, options.binary)?;
    let work = tempfile::Builder::new()
        .prefix("lekalo-bench-203-")
        .tempdir()?;
    let mut projects = Vec::new();
    for (index, id) in options.projects.iter().enumerate() {
        let template_root = work.path().join(format!("case-{index}"));
        fs::create_dir(&template_root)?;
        let project = stage(root, &template_root, id)?;
        invariance(&executor, &project, work.path())?;
        projects.push(project);
    }
    let mut results = Vec::new();
    for project in &projects {
        for command in &options.commands {
            let modes = if CACHED.contains(&command.as_str()) {
                &[Mode::Cold, Mode::Warm, Mode::NoCache][..]
            } else {
                &[Mode::Cold, Mode::Warm][..]
            };
            for &mode in modes {
                let iterations = if mode == Mode::Cold {
                    options.cold
                } else {
                    options.warm
                };
                results.push(measure(
                    &executor,
                    project,
                    command,
                    mode,
                    iterations,
                    work.path(),
                )?);
            }
        }
    }
    let (platform, arch) = platform_arch();
    let report = json!({
        "schema": "lekalo.perf-baseline/v1", "generated_at": format!("{:.3}", jiff::Timestamp::now()),
        "git_sha": checkout_sha(root),
        "environment": {
            "os_label": options.label, "platform": platform, "arch": arch,
            "cpu_count": std::thread::available_parallelism().map_or(1, usize::from),
            "scan_adapter": "typescript-scan-adapter",
        },
        "invariance_verified": true, "projects": projects,
        "results": results, "global_top_phases": global_phases(&results),
    });
    if let Some(path) = &options.json {
        write(
            path,
            &format!("{}\n", serde_json::to_string_pretty(&report)?),
        )?;
    }
    if let Some(path) = &options.markdown {
        write(path, &markdown(&report))?;
    } else if options.json.is_none() {
        print!("{}", markdown(&report));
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
#[path = "perf_benchmark_test.rs"]
mod tests;
