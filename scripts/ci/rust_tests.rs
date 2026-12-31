//! Cargo test ownership and coverage for the core and process CI jobs.
use lekalo_ci::{platform_arch, require, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;
use std::process::{self, Command, Stdio};
use std::time::Instant;

mod managed_replay;

#[cfg(test)]
#[path = "rust_tests_test.rs"]
mod tests;

const UNIX_CONFINED: &str = "unix_confined_";
const WINDOWS_WATCH: &str = "watch::targets::tests::";
const WINDOWS_VERIFIER: &str =
    "target_protocol::verification_host::tests::native_verifier_children_execute_inside_the_private_stage";
const BOUNDARIES: &str = "target_protocol_boundaries";
const CONTAINMENT: &str = "target_protocol_security";
const UNIX_TRANSPORT: &str = "target_transport_unix";
const METRICS_BIN: &str = "metrics-export-gate";
const METRICS_FEATURE: &str = "contract-test-tools";
const PACKAGES: &[&str] = &[
    "lekalo-analysis",
    "lekalo-cli",
    "lekalo-core",
    "lekalo-kernel",
    "lekalo-workflows",
];

#[derive(Deserialize)]
struct Metadata {
    workspace_members: Vec<String>,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    test: bool,
    doctest: bool,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

impl Package {
    fn kind(&self, kind: &'static str) -> impl Iterator<Item = &Target> {
        self.targets
            .iter()
            .filter(move |target| target.kind[0] == kind)
    }

    fn validate_targets(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        for target in &self.targets {
            require(
                target.kind.len() == 1,
                format!("unclassified target {}/{}", self.name, target.name),
            )?;
            let kind = target.kind[0].as_str();
            require(
                matches!(kind, "lib" | "bin" | "test" | "example" | "custom-build"),
                format!("unclassified target kind {kind}"),
            )?;
            let key = format!("{kind}/{}", target.name);
            require(
                seen.insert(key.clone()),
                format!("duplicate target {}/{key}", self.name),
            )?;
            let metrics = self.name == "lekalo-cli" && kind == "bin" && target.name == METRICS_BIN;
            require(
                if metrics {
                    target.test && target.required_features == [METRICS_FEATURE]
                } else {
                    target.required_features.is_empty()
                },
                format!(
                    "conditional target needs an explicit policy: {}/{key}",
                    self.name
                ),
            )?;
        }
        Ok(())
    }

    fn require_library(&self, label: &str) -> Result<()> {
        let libs: Vec<_> = self.kind("lib").collect();
        let eligible = self
            .targets
            .iter()
            .filter(|target| target.kind[0] != "custom-build")
            .count();
        if label == "core" {
            require(libs.len() == 1, "core must have one library")?;
        } else {
            require(
                libs.len() == 1 && eligible == 1,
                format!("unclassified {label} targets"),
            )?;
        }
        require(
            libs[0].test && libs[0].doctest,
            format!("{label} unit and documentation tests must remain enabled"),
        )
    }
}

#[derive(Clone, Debug, Serialize)]
struct Group {
    id: &'static str,
    args: Vec<String>,
    targets: Vec<String>,
    delegated: bool,
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).into()).collect()
}

impl Group {
    fn command(id: &'static str, args: &[&str], targets: &[&str], delegated: bool) -> Self {
        Self {
            id,
            args: strings(args),
            targets: strings(targets),
            delegated,
        }
    }

    fn tests(id: &'static str, package: &Package, args: &[&str], targets: &[&str]) -> Self {
        let mut command = Self::command(
            id,
            &["test", "--locked", "-p", &package.name, "--no-fail-fast"],
            targets,
            false,
        );
        command.args.extend(strings(args));
        command
    }

    fn append_targets(&mut self, kind: &str, targets: impl IntoIterator<Item = impl AsRef<str>>) {
        for name in targets {
            let name = name.as_ref();
            self.args.extend([format!("--{kind}"), name.into()]);
            self.targets.push(format!("core/{kind}/{name}"));
        }
    }

    fn is_process(&self) -> bool {
        matches!(
            self.id,
            "cli" | "metrics" | "windows-watch" | "windows-verifier" | "windows-boundaries"
        )
    }
}

fn build_groups(metadata: &Metadata, platform: &str) -> Result<Vec<Group>> {
    require(
        matches!(platform, "linux" | "darwin" | "win32"),
        "unsupported CI platform",
    )?;
    let unix = platform != "win32";
    let mut members = BTreeMap::new();
    for id in &metadata.workspace_members {
        let package = metadata
            .packages
            .iter()
            .find(|package| &package.id == id)
            .ok_or_else(|| format!("missing workspace package {id}"))?;
        members.insert(package.name.as_str(), package);
    }
    require(
        metadata.workspace_members.len() == PACKAGES.len()
            && members.keys().copied().eq(PACKAGES.iter().copied()),
        "unclassified workspace members",
    )?;
    for package in members.values() {
        package.validate_targets()?;
    }

    let core = members["lekalo-core"];
    let cli = members["lekalo-cli"];
    let kernel = members["lekalo-kernel"];
    let analysis = members["lekalo-analysis"];
    let workflows = members["lekalo-workflows"];
    for (package, label) in [
        (kernel, "kernel"),
        (analysis, "analysis"),
        (workflows, "workflows"),
        (core, "core"),
    ] {
        package.require_library(label)?;
    }
    let integration: Vec<_> = core.kind("test").filter(|target| target.test).collect();
    for name in [CONTAINMENT, UNIX_TRANSPORT] {
        require(
            integration.iter().any(|target| target.name == name),
            format!("missing qualification target {name}"),
        )?;
    }

    let mut cli_group = Group::tests("cli", cli, &[], &[]);
    cli_group.targets = cli
        .targets
        .iter()
        .filter(|target| target.kind[0] != "custom-build" && target.required_features.is_empty())
        .map(|target| format!("cli/{}/{}", target.kind[0], target.name))
        .collect();
    let mut groups = vec![cli_group];
    // Keep the normal CLI suite on its production feature set.
    if cli.kind("bin").any(|target| target.name == METRICS_BIN) {
        groups.push(Group::tests(
            "metrics",
            cli,
            &["--features", METRICS_FEATURE, "--bin", METRICS_BIN],
            &[&format!("cli/bin/{METRICS_BIN}")],
        ));
    }
    if unix {
        groups.push(Group::command(
            "unix-confinement",
            &[
                "test",
                "-p",
                &kernel.name,
                "--lib",
                UNIX_CONFINED,
                "--locked",
                "--",
                "--nocapture",
            ],
            &["kernel/lib/unix_confined_"],
            true,
        ));
    } else {
        // These deadline-bound fixtures run on their own job with bounded concurrency.
        require(
            integration.iter().any(|target| target.name == BOUNDARIES),
            "missing Windows boundary target",
        )?;
        groups.extend([
            Group::tests(
                "windows-watch",
                workflows,
                &["--lib", WINDOWS_WATCH, "--", "--test-threads=2"],
                &["workflows/lib/watch-targets"],
            ),
            Group::tests(
                "windows-verifier",
                kernel,
                &["--lib", WINDOWS_VERIFIER, "--", "--exact"],
                &["kernel/lib/native-verifier"],
            ),
            Group::tests(
                "windows-boundaries",
                core,
                &["--test", BOUNDARIES, "--", "--test-threads=2"],
                &["core/test/target_protocol_boundaries"],
            ),
        ]);
    }

    let skip = if unix {
        UNIX_CONFINED
    } else {
        WINDOWS_VERIFIER
    };
    let (workflow_args, workflow_targets): (&[&str], &[&str]) = if unix {
        (&["--lib"], &["workflows/lib"])
    } else {
        (
            &["--lib", "--", "--skip", WINDOWS_WATCH],
            &["workflows/lib/rest"],
        )
    };
    groups.extend([
        Group::tests(
            "core-lib",
            kernel,
            &["--lib", "--", "--skip", skip],
            &["kernel/lib/rest"],
        ),
        Group::tests("kernel-doc", kernel, &["--doc"], &["kernel/doc"]),
        Group::tests("analysis-lib", analysis, &["--lib"], &["analysis/lib"]),
        Group::tests("analysis-doc", analysis, &["--doc"], &["analysis/doc"]),
        Group::tests("workflows-lib", workflows, workflow_args, workflow_targets),
        Group::tests("workflows-doc", workflows, &["--doc"], &["workflows/doc"]),
        Group::tests("services-lib", core, &["--lib"], &["core/lib"]),
        Group::command(
            "containment",
            &[
                "test",
                "-p",
                &core.name,
                "--test",
                CONTAINMENT,
                "--locked",
                "--",
                "--test-threads=1",
            ],
            &["core/test/target_protocol_security"],
            true,
        ),
    ]);
    if unix {
        groups.push(Group::command(
            "unix-transport",
            &[
                "test",
                "-p",
                &core.name,
                "--test",
                UNIX_TRANSPORT,
                "--locked",
                "--",
                "--test-threads=1",
            ],
            &["core/test/target_transport_unix"],
            true,
        ));
    }

    let mut remaining: Vec<_> = integration
        .iter()
        .map(|target| target.name.as_str())
        .filter(|name| {
            *name != CONTAINMENT && *name != if unix { UNIX_TRANSPORT } else { BOUNDARIES }
        })
        .collect();
    remaining.sort_unstable();
    let mut others = Group::tests("core-integration", core, &[], &[]);
    others.append_targets("test", remaining);
    let mut bins = Group::tests("core-bins", core, &[], &[]);
    bins.append_targets(
        "bin",
        core.kind("bin")
            .filter(|target| target.test)
            .map(|target| &target.name),
    );
    groups.extend(
        [others, bins]
            .into_iter()
            .filter(|group| !group.targets.is_empty()),
    );
    groups.push(Group::tests("core-doc", core, &["--doc"], &["core/doc"]));
    let mut examples = Group::tests("core-example-tests", core, &[], &[]);
    examples.append_targets(
        "example",
        core.kind("example")
            .filter(|target| target.test)
            .map(|target| &target.name),
    );
    let mut builds = Group::command(
        "core-examples",
        &["build", "--locked", "-p", &core.name],
        &[],
        false,
    );
    builds.append_targets(
        "example",
        core.kind("example")
            .filter(|target| !target.test)
            .map(|target| &target.name),
    );
    groups.extend(
        [examples, builds]
            .into_iter()
            .filter(|group| !group.targets.is_empty()),
    );

    let targets: Vec<_> = groups.iter().flat_map(|group| &group.targets).collect();
    let unique: BTreeSet<_> = targets.iter().collect();
    require(
        unique.len() == targets.len(),
        "overlapping target ownership",
    )?;
    require(
        targets
            .iter()
            .filter(|target| target.starts_with("core/test/"))
            .count()
            == integration.len(),
        "uncovered core integration target",
    )?;
    Ok(groups)
}

fn select_groups(groups: Vec<Group>, lane: &str) -> Result<Vec<Group>> {
    require(
        matches!(lane, "all" | "core" | "process"),
        "unknown Rust lane",
    )?;
    if lane == "all" {
        return Ok(groups);
    }
    let groups: Vec<_> = groups
        .into_iter()
        .filter(|group| group.is_process() == (lane == "process"))
        .collect();
    require(!groups.is_empty(), format!("empty Rust lane: {lane}"))?;
    Ok(groups)
}

#[derive(Debug, PartialEq)]
struct Options {
    mode: Option<String>,
    lane: String,
}

fn options(args: impl IntoIterator<Item = String>) -> Result<Options> {
    let mut mode = None;
    let mut lane = None;
    for arg in args {
        if matches!(arg.as_str(), "--plan" | "--check-coverage") {
            require(mode.replace(arg).is_none(), "duplicate Rust mode")?;
        } else if let Some(value @ ("all" | "core" | "process")) = arg.strip_prefix("--lane=") {
            require(
                lane.replace(value.to_owned()).is_none(),
                "duplicate Rust lane",
            )?;
        } else {
            return Err(
                "Usage: ci-rust-tests [--plan|--check-coverage] [--lane=all|core|process]".into(),
            );
        }
    }
    let lane = lane.unwrap_or_else(|| "all".into());
    require(
        mode.as_deref() != Some("--check-coverage") || lane == "all",
        "coverage must include all Rust lanes",
    )?;
    Ok(Options { mode, lane })
}

fn run_groups(
    groups: &[Group],
    mut run: impl FnMut(&Group) -> io::Result<i32>,
    mut report: impl FnMut(Value),
) -> i32 {
    let mut first_failure = 0;
    for group in groups.iter().filter(|group| !group.delegated) {
        let start = Instant::now();
        let command = std::iter::once("cargo").chain(group.args.iter().map(String::as_str));
        report(json!({"group": group.id, "command": command.collect::<Vec<_>>()}));
        let result = run(group);
        let status = result.as_ref().copied().unwrap_or(1);
        if first_failure == 0 && status != 0 {
            first_failure = status;
        }
        let mut receipt = json!({"group": group.id, "status": status, "milliseconds": start.elapsed().as_millis()});
        if let Err(error) = result {
            receipt["error"] = json!(error.to_string());
        }
        report(receipt);
    }
    first_failure
}

const MAX_CAPTURE_BYTES: u64 = 64 * 1024 * 1024;
fn read_bounded(reader: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(MAX_CAPTURE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CAPTURE_BYTES {
        return Err(io::Error::other("Cargo output exceeds 64 MiB"));
    }
    Ok(bytes)
}

fn capture(root: &Path, args: &[String]) -> Result<String> {
    let mut child = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (stdout, stderr) = std::thread::scope(|scope| {
        let stdout = scope.spawn(|| read_bounded(stdout));
        let stderr = read_bounded(stderr);
        (stdout.join().expect("Cargo stdout reader"), stderr)
    });
    let status = child.wait()?;
    let stdout = stdout?;
    let stderr = stderr?;
    require(
        status.success(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )?;
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

fn listed_cases(output: &str) -> Vec<String> {
    let mut cases: Vec<_> = output
        .lines()
        .filter(|line| line.ends_with(": test") || line.ends_with(": benchmark"))
        .map(str::to_owned)
        .collect();
    cases.sort_unstable();
    cases
}

fn check_coverage(
    groups: &[Group],
    mut cargo: impl FnMut(&[String]) -> Result<String>,
) -> Result<Value> {
    let mut list = |args: &[String]| {
        let mut command = args.to_vec();
        if !args.iter().any(|arg| arg == "--") {
            command.push("--".into());
        }
        command.push("--list".into());
        cargo(&command)
            .map(|output| listed_cases(&output))
            .map_err(|error| format!("test listing failed: cargo {}\n{error}", args.join(" ")))
    };
    let baseline = list(&strings(&[
        "test",
        "--workspace",
        "--locked",
        "--no-fail-fast",
        "--features",
        &format!("lekalo-cli/{METRICS_FEATURE}"),
    ]))?;
    require(!baseline.is_empty(), "empty workspace test inventory")?;
    let cases_by_group = groups
        .iter()
        .filter(|group| group.args[0] == "test")
        .map(|group| Ok((group.id, list(&group.args)?)))
        .collect::<Result<Vec<_>>>()?;
    let mut selected = Vec::new();
    let mut combined = Vec::new();
    for (group, cases) in cases_by_group {
        match group {
            "unix-confinement" => require(
                !cases.is_empty(),
                "Unix qualification filter selects no tests",
            )?,
            "windows-watch" => require(!cases.is_empty(), "Windows watch filter selects no tests")?,
            "windows-boundaries" => require(
                !cases.is_empty(),
                "Windows boundary filter selects no tests",
            )?,
            "windows-verifier" => require(
                cases == [format!("{WINDOWS_VERIFIER}: test")],
                "Windows native verifier must select its single case",
            )?,
            _ => {}
        }
        selected.push(json!({"group": group, "cases": cases.len()}));
        combined.extend(cases);
    }
    combined.sort_unstable();
    require(
        combined == baseline,
        "test inventory differs: missing or repeated cases",
    )?;
    Ok(json!({"ok": true, "cases": baseline.len(), "groups": selected}))
}

fn run() -> Result<i32> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [file, flag] = args.as_slice() {
        if flag == managed_replay::ARG {
            return managed_replay::replay(Path::new(file));
        }
    }
    let options = options(args)?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root");
    let raw = capture(
        root,
        &strings(&["metadata", "--locked", "--no-deps", "--format-version", "1"]),
    )
    .map_err(|error| format!("cargo metadata failed: {error}"))?;
    let metadata = serde_json::from_str(&raw)?;
    let (platform, _) = platform_arch();
    let groups = select_groups(build_groups(&metadata, platform)?, &options.lane)?;
    match options.mode.as_deref() {
        Some("--plan") => {
            let plan = json!({"platform": platform, "lane": options.lane, "groups": groups});
            println!("{}", serde_json::to_string_pretty(&plan)?);
            Ok(0)
        }
        Some("--check-coverage") => {
            println!("{}", check_coverage(&groups, |args| capture(root, args))?);
            Ok(0)
        }
        _ => {
            let fixture = if options.lane == "process" {
                None
            } else {
                managed_replay::Fixture::install(root)?
            };
            Ok(run_groups(
                &groups,
                |group| {
                    let mut cargo = Command::new("cargo");
                    if matches!(group.id, "core-lib" | "core-integration") {
                        if let Some(fixture) = &fixture {
                            cargo.env("LEKALO_SERVICES", &fixture.services);
                        }
                    }
                    cargo
                        .args(&group.args)
                        .current_dir(root)
                        .status()
                        .map(|status| status.code().unwrap_or(1))
                },
                |receipt| println!("{receipt}"),
            ))
        }
    }
}

fn main() {
    match run() {
        Ok(status) => process::exit(status),
        Err(error) => {
            eprintln!("{error}");
            process::exit(1);
        }
    }
}
