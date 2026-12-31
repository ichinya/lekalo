use lekalo_ci::workflow::{
    self, expression, field, Job, Jobs, RuntimeGate, Step, CONTRACTS_CLI, DOWNLOAD,
    PLATFORM_JOB_CONDITIONS, RUNTIME_ARTIFACTS, TOOLCHAIN,
};
use lekalo_ci::{require, sha256, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

mod source_policy;
mod temp_environment;

#[cfg(test)]
#[path = "platform_ci_test.rs"]
mod tests;

const INPUTS: &[&str] = &[
    "run_cli_core",
    "run_docs",
    "run_mcp",
    "run_rust",
    "run_native_execution",
];
const CONSUMERS: &[&str] = &["cli-core", "docs", "mcp", "native-execution"];
const RUN: &str = "cargo run --manifest-path scripts/ci/Cargo.toml --locked";
const TEST: &str = "cargo test --manifest-path scripts/ci/Cargo.toml --locked";
const CONTRACT: &str = "cargo run --manifest-path scripts/contracts/Cargo.toml --locked";
const PROVISION: &str = "cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --provision";
const BUILD_SERVICES: &str = "cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin lekalo-external-tool -- --build-services";
const OPT_IN: &str = "vars.LEKALO_USE_SELF_HOSTED == 'true' && ";
// Package-specific qualification now belongs to lekalo-typescript host tests.
const TYPESCRIPT_GATES: &[&str] = &[
    "build-test-017",
    "build-test-018",
    "build-test-019",
    "build-test-020",
    "build-test-080",
];
const TYPESCRIPT_SETUP: &[usize] = &[3, 8, 26];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Inventory {
    gates: Vec<Gate>,
    setup: Vec<Setup>,
    prerequisites: BTreeMap<String, Vec<usize>>,
    unchanged_jobs: BTreeMap<String, String>,
    caller_preamble_sha256: String,
    release_sha256: String,
}

#[derive(Deserialize)]
struct Setup {
    index: usize,
    raw: String,
}

#[derive(Deserialize)]
struct Gate {
    id: String,
    owner: String,
    name: String,
    raw: String,
    condition: Option<String>,
}

#[derive(Deserialize)]
struct Edit {
    before: String,
    after: String,
}

#[derive(Deserialize)]
struct Transitions {
    gates: BTreeMap<String, Vec<Edit>>,
    setup: BTreeMap<usize, Vec<Edit>>,
    jobs: BTreeMap<String, Vec<Edit>>,
    release: Vec<Edit>,
}

#[derive(Deserialize)]
struct LaneContract {
    jobs: Vec<String>,
    lanes: Vec<String>,
}

struct Workflows {
    caller: String,
    callee: String,
    release: String,
    inventory: Inventory,
    transitions: Transitions,
    lanes: LaneContract,
}

impl Workflows {
    fn load(root: &Path) -> Result<Self> {
        let read =
            |file| fs::read_to_string(root.join(file)).map(|source| source.replace("\r\n", "\n"));
        Ok(Self {
            caller: read(".github/workflows/ci.yml")?,
            callee: read(".github/workflows/ci-platform.yml")?,
            release: read(".github/workflows/release.yml")?,
            inventory: serde_json::from_str(&read(".github/ci/platform-gates.json")?)?,
            transitions: serde_json::from_str(&read(".github/ci/platform-transitions.json")?)?,
            lanes: serde_json::from_str(&read(".github/ci/lane-contract.json")?)?,
        })
    }

    fn verify(&self) -> Result<Value> {
        let parent = workflow::jobs(&self.caller)?;
        let graph = workflow::platform(&parent, &self.callee)?;
        require_no_node(&parent)?;
        require_no_node(&graph)?;
        validate_platform_header(&parent, &self.callee)?;
        validate_platform_jobs(&graph)?;
        validate_inventory(&graph, &self.inventory, &self.transitions)?;
        validate_caller(&parent, self)?;
        validate_release(
            &self.release,
            &self.inventory.release_sha256,
            &self.transitions.release,
        )?;
        Ok(
            json!({"ok":true,"gates":self.inventory.gates.len() - TYPESCRIPT_GATES.len(),
                "externalGates":TYPESCRIPT_GATES.len(),"platforms":3,"jobsPerPlatform":graph.len()}),
        )
    }
}

fn require_no_node(jobs: &Jobs) -> Result<()> {
    for (name, job) in jobs {
        for step in &job.steps {
            let setup = step.uses.as_deref().is_some_and(|action| {
                let action = action.split('@').next().unwrap_or_default();
                [
                    "actions/setup-node",
                    "oven-sh/setup-bun",
                    "denoland/setup-deno",
                    "pnpm/action-setup",
                ]
                .iter()
                .any(|setup| action.eq_ignore_ascii_case(setup))
            });
            let runtime = step.run.as_deref().is_some_and(|script| {
                script
                    .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '.' | '_' | '-'))
                    .any(|token| {
                        matches!(
                            token.to_ascii_lowercase().as_str(),
                            "node"
                                | "node.exe"
                                | "nodejs"
                                | "nodejs.exe"
                                | "npm"
                                | "npm.cmd"
                                | "npx"
                                | "npx.cmd"
                                | "pnpm"
                                | "pnpm.cmd"
                                | "yarn"
                                | "yarn.cmd"
                                | "yarnpkg"
                                | "corepack"
                                | "corepack.cmd"
                                | "bun"
                                | "bun.exe"
                                | "bunx"
                                | "deno"
                                | "deno.exe"
                        )
                    })
            });
            require(
                !setup && !runtime,
                format!("{name}: JavaScript checks belong in the owning language package"),
            )?;
        }
    }
    Ok(())
}

fn job<'a>(jobs: &'a Jobs, id: &str) -> Result<&'a Job> {
    jobs.get(id)
        .ok_or_else(|| format!("Missing workflow job {id}").into())
}

fn digest(text: &str) -> String {
    sha256(text.as_bytes())
}

fn hash_matches(text: &str, hash: &str, label: &str) -> Result<()> {
    require(digest(text) == hash, label)
}

fn apply(mut text: String, edits: &[Edit], label: &str) -> Result<String> {
    for edit in edits {
        require(
            !edit.before.is_empty() && text.matches(&edit.before).count() == 1,
            format!("{label}: Reviewed workflow edit has no unique match"),
        )?;
        text = text.replacen(&edit.before, &edit.after, 1);
    }
    Ok(text)
}

fn expected_field(block: &str, key: &str, indent: usize, value: &str, owner: &str) -> Result<()> {
    require(
        field(block, key, indent)?.as_deref() == Some(value),
        format!("{owner}: unexpected {key}"),
    )
}

fn position(job: &Job, matcher: impl Fn(&Step) -> bool, label: &str) -> Result<usize> {
    job.steps
        .iter()
        .position(matcher)
        .ok_or_else(|| format!("Missing {label}").into())
}

fn mandatory(job: &Job, id: &str) -> Result<()> {
    require(
        field(&job.raw, "continue-on-error", 4)?.is_none(),
        format!("{id}: mandatory job"),
    )
}

fn validate_platform_header(parent: &Jobs, callee: &str) -> Result<()> {
    let dispatch = job(parent, "platform")?;
    require(
        dispatch.needs == ["changes"] && field(&dispatch.raw, "secrets", 4)?.is_none(),
        "Platform dispatch must consume the lane selector without passing secrets",
    )?;
    expected_field(
        &dispatch.raw,
        "if",
        4,
        "needs.changes.outputs.platform == 'true'",
        "platform",
    )?;
    require(
        dispatch.raw.contains("fail-fast: false\n")
            && dispatch
                .raw
                .contains("os: [ubuntu-26.04, windows-latest, macos-latest]"),
        "Platform OS matrix changed",
    )?;
    expected_field(&dispatch.raw, "os", 6, &expression("matrix.os"), "platform")?;
    require(
        !callee.contains("\nconcurrency:") && callee.contains("permissions:\n  contents: read\n"),
        "Reusable workflow scope changed",
    )?;
    let (header, _) = callee
        .split_once("\njobs:")
        .ok_or("Missing platform jobs")?;
    for input in INPUTS {
        expected_field(
            &dispatch.raw,
            input,
            6,
            &expression(&format!("needs.changes.outputs.{input} == 'true'")),
            "platform must forward selected lane",
        )?;
        require(header.contains(&format!("      {input}:\n        required: false\n        type: boolean\n        default: true\n")), format!("ci-platform input {input} must default true (fail-closed)"))?;
    }
    let profiles = [
        ("CARGO_PROFILE_DEV_DEBUG", "0"),
        ("CARGO_PROFILE_TEST_DEBUG", "0"),
        ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "true"),
        ("CARGO_PROFILE_TEST_DEBUG_ASSERTIONS", "true"),
        ("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "true"),
        ("CARGO_PROFILE_TEST_OVERFLOW_CHECKS", "true"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect();
    require(
        workflow::environment(header, 0)? == profiles,
        "Cargo profile settings changed",
    )
}

fn validate_platform_jobs(graph: &Jobs) -> Result<()> {
    let names: BTreeSet<_> = PLATFORM_JOB_CONDITIONS
        .iter()
        .map(|(name, _)| *name)
        .collect();
    require(
        graph.keys().map(String::as_str).collect::<BTreeSet<_>>() == names,
        "Unexpected platform jobs",
    )?;
    for (id, condition) in PLATFORM_JOB_CONDITIONS {
        let job = job(graph, id)?;
        require(
            job.runner.as_deref() == Some(expression("inputs.os").as_str()),
            format!("{id}: OS isolation"),
        )?;
        expected_field(&job.raw, "if", 4, condition, id)?;
        mandatory(job, id)?;
        require(
            job.raw
                .contains("defaults:\n      run:\n        shell: bash"),
            format!("{id}: expected bash defaults"),
        )?;
        require(
            job.steps
                .first()
                .is_some_and(|step| step.uses.as_deref() == Some("actions/checkout@v7")),
            format!("{id}: checkout must be first"),
        )?;
        require(
            job.steps
                .iter()
                .all(|step| !step.raw.contains("continue-on-error")),
            format!("{id}: optional step"),
        )?;
        let provision = position(
            job,
            |step| step.command(PROVISION) && step.condition.is_none(),
            "pinned external package provisioning",
        )?;
        require(
            job.steps[..provision]
                .iter()
                .any(|step| step.uses.as_deref() == Some(TOOLCHAIN) && step.condition.is_none()),
            format!("{id}: Rust must provision external integrations"),
        )?;
    }
    for id in ["build-debug", "build-release", "rust", "rust-process"] {
        let job = job(graph, id)?;
        let provision = position(
            job,
            |step| step.command(PROVISION),
            "external tool provision",
        )?;
        let builders: Vec<_> = job
            .steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.command(BUILD_SERVICES))
            .collect();
        require(
            builders.len() == 1,
            format!("{id}: exactly one pinned service build"),
        )?;
        let (build, step) = builders[0];
        let go = position(
            job,
            |step| step.uses.as_deref() == Some("actions/setup-go@v6") && step.condition.is_none(),
            "SQL provider toolchain",
        )?;
        require(
            go < build,
            format!("{id}: provision Go before building SQL"),
        )?;
        expected_field(&job.steps[go].raw, "go-version", 10, "1.24.x", id)?;
        let consume = position(
            job,
            |step| {
                step.run
                    .as_deref()
                    .is_some_and(|run| run.contains("cargo build"))
            },
            "host consumer compilation",
        )?;
        require(
            provision < build && build < consume && step.condition.is_none(),
            format!("{id}: services before host consumers"),
        )?;
    }
    for profile in ["debug", "release"] {
        validate_producer(job(graph, &format!("build-{profile}"))?, profile)?;
    }
    validate_rust_jobs(graph)?;
    for owner in CONSUMERS {
        validate_runtime_job(graph, owner)?;
    }
    Ok(())
}

fn validate_producer(job: &Job, profile: &str) -> Result<()> {
    require(
        job.needs.is_empty(),
        format!("{profile}: compiler job must be independent"),
    )?;
    require(
        job.env
            .get("RUNTIME_PROFILE")
            .is_some_and(|value| value == profile)
            && job.env.get("RUNTIME_IMAGE") == Some(&expression("inputs.os")),
        format!("{profile}: runtime provenance"),
    )?;
    for (key, value) in [
        ("artifact-id", "steps.upload.outputs.artifact-id"),
        ("manifest-sha256", "steps.package.outputs.manifest-sha256"),
        ("producer-attempt", "steps.package.outputs.producer-attempt"),
    ] {
        expected_field(&job.raw, key, 6, &expression(value), profile)?;
    }
    let build = position(
        job,
        |step| {
            step.run
                .as_deref()
                .is_some_and(|run| run.contains("cargo build"))
        },
        "checkout CLI build",
    )?;
    let command = if profile == "debug" {
        concat!(
            "cargo build -p lekalo-cli --bin lekalo --locked\n",
            "cargo build -p lekalo-cli --features contract-test-tools --bin metrics-export-gate --locked"
        )
    } else {
        "cargo build --release -p lekalo-cli --bin lekalo --locked"
    };
    require(job.steps[build].command(command), "Missing producer binary")?;
    let pack = position(
        job,
        |step| {
            step.command(&format!(
                "{RUNTIME_ARTIFACTS} prepare \"$RUNNER_TEMP/runtime-{profile}\""
            ))
        },
        "runtime artifact preparation",
    )?;
    let manifest = "tests/fixtures/target-protocol/fake-adapter/Cargo.toml";
    let target = "--target-dir target/test-fixtures --locked";
    let fixture_command=[
        format!("cargo test --manifest-path {manifest} --bin watch-cli-probe {target}"),
        format!("cargo build --manifest-path {manifest} --bin watch-adapter --bin watch-selective-adapter --bin orchestration-adapter --bin typescript-scan-adapter {target}"),
        format!("cargo build --manifest-path {manifest} --bin watch-cli-probe --features watch-contract-probes {target}"),
    ].join("\n");
    let fixtures = job
        .steps
        .iter()
        .position(|step| step.command(&fixture_command));
    if profile == "debug" {
        require(
            fixtures.is_some_and(|index| build < index && index < pack),
            "Native test fixtures must be built and packaged with the debug CLI",
        )?;
    } else {
        require(
            fixtures.is_none(),
            "Release artifact must exclude native test fixtures",
        )?;
    }
    let tests: Vec<_> = job
        .steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.command(TEST))
        .collect();
    require(
        tests.len() == usize::from(profile == "debug"),
        "Only the debug producer tests native helpers",
    )?;
    if let Some((index, step)) = tests.first() {
        require(
            *index < pack && step.condition.is_none(),
            "Native helper tests must precede packaging",
        )?;
    }
    let upload = position(
        job,
        |step| step.uses.as_deref() == Some("actions/upload-artifact@v7"),
        "runtime artifact upload",
    )?;
    require(
        build < pack && pack < upload,
        "Build and package must precede upload",
    )?;
    expected_field(&job.steps[pack].raw, "id", 8, "package", profile)?;
    let uploader = &job.steps[upload].raw;
    expected_field(uploader, "id", 8, "upload", profile)?;
    expected_field(
        uploader,
        "name",
        10,
        &format!(
            "runtime-{profile}-{}-{}",
            expression("inputs.os"),
            expression("github.run_attempt")
        ),
        profile,
    )?;
    for (key, value) in [
        ("retention-days", "3"),
        ("compression-level", "6"),
        ("if-no-files-found", "error"),
    ] {
        expected_field(uploader, key, 10, value, profile)?;
    }
    require(
        job.steps.iter().all(|step| step.condition.is_none()),
        "Artifact production cannot be conditional",
    )
}

fn validate_rust_jobs(graph: &Jobs) -> Result<()> {
    const ADAPTERS: &str = "cargo build --locked --bins --manifest-path tests/fixtures/target-protocol/fake-adapter/Cargo.toml --target-dir target/debug/adapter-fixture";
    for (owner, lane) in [("rust", "core"), ("rust-process", "process")] {
        let job = job(graph, owner)?;
        require(
            job.needs.is_empty()
                && job.steps.iter().all(|step| {
                    !step
                        .uses
                        .as_deref()
                        .is_some_and(|uses| uses.starts_with("actions/download-artifact"))
                }),
            format!("{owner}: Rust group must run independently"),
        )?;
        require(
            job.steps
                .iter()
                .any(|step| step.command("cargo build --workspace --locked")),
            format!("{owner}: missing workspace build"),
        )?;
        let prefix = format!("{RUN} --bin ci-rust-tests --");
        let adapters = position(
            job,
            |step| step.command(ADAPTERS) && step.condition.is_none(),
            "offline test adapter preparation",
        )?;
        let first_test = position(
            job,
            |step| {
                step.run
                    .as_deref()
                    .is_some_and(|run| run.starts_with("cargo test ") || run.starts_with(&prefix))
            },
            "first Rust test",
        )?;
        require(
            adapters < first_test,
            format!("{owner}: prebuild adapters before offline tests"),
        )?;
        let runners: Vec<_> = job
            .steps
            .iter()
            .filter(|step| {
                step.run
                    .as_deref()
                    .is_some_and(|run| run.starts_with(&prefix))
            })
            .collect();
        require(
            runners.len() == 1
                && runners[0].command(&format!("{prefix} --lane={lane}"))
                && runners[0].condition.is_none(),
            format!("{owner}: one mandatory Rust lane invocation"),
        )?;
    }
    let process = job(graph, "rust-process")?;
    require(
        process.steps.iter().all(|step| {
            !step
                .run
                .as_deref()
                .is_some_and(|run| run.contains("cargo test"))
        }),
        "Qualification must stay in core Rust lane",
    )?;
    let core = job(graph, "rust")?;
    let prebuild = position(
        core,
        |step| {
            step.command("cargo test -p lekalo-kernel --lib --no-run --locked")
                && step.condition.is_none()
        },
        "core qualification prebuild",
    )?;
    let qualification = position(
        core,
        |step| {
            step.run
                .as_deref()
                .is_some_and(|run| run.contains("--lib unix_confined_"))
        },
        "confined qualification",
    )?;
    require(
        prebuild < qualification,
        "Compile core tests before the bounded execution gate",
    )
}

fn validate_runtime_job(graph: &Jobs, owner: &str) -> Result<()> {
    let job = job(graph, owner)?;
    let profile = if owner == "native-execution" {
        "release"
    } else {
        "debug"
    };
    require(
        job.steps.iter().all(|step| {
            !step
                .run
                .as_deref()
                .is_some_and(|run| run.contains("--build-services"))
        }),
        format!("{owner}: services must use the verified artifact"),
    )?;
    let command = format!("{RUNTIME_ARTIFACTS} verify \"$RUNNER_TEMP/runtime-{profile}\"");
    let verify = position(
        job,
        |step| step.command(&command),
        "verified runtime installation",
    )?;
    let mut probe = job.clone();
    probe.steps.push(Step {
        raw: String::new(),
        name: None,
        uses: None,
        run: Some("ci-owner-probe".into()),
        condition: None,
        env: BTreeMap::new(),
    });
    let probe = Jobs::from([(owner.to_owned(), probe)]);
    workflow::runtime_gate(
        &probe,
        "ci-owner-probe",
        RuntimeGate {
            profile,
            ..RuntimeGate::default()
        },
    )?;
    let guard = [
        format!("{TEST} --bin ci-platform"),
        format!("{RUN} --bin ci-platform"),
        "cargo test --manifest-path scripts/contracts/Cargo.toml --locked --bin foundation-contract-gates foundation_privacy_runtime::tests".into(),
        "cargo test --manifest-path scripts/contracts/Cargo.toml --locked --bin framework-lift-research".into(),
    ].join("\n");
    if owner == "cli-core" {
        let step = position(
            job,
            |step| step.command(&guard) && step.condition.is_none(),
            "native platform policy guard",
        )?;
        require(
            verify < step,
            "Platform policy guard runs after runtime verification",
        )?;
    }
    for (index, step) in job.steps.iter().enumerate() {
        if step.uses.as_deref() == Some("Swatinem/rust-cache@v2") {
            require(
                index < verify,
                format!("{owner}: Rust cache must precede verified runtime"),
            )?;
        }
        let Some(run) = &step.run else {
            continue;
        };
        if run.contains("cargo build") || run.contains("cargo test") {
            let docs=format!("set -euo pipefail\n{CONTRACT} --bin docs-maintenance\n{TEST} --bin ci-fixture-provenance --test fixture_git\n{CONTRACT} --bin docs-maintenance -- examples");
            let fixtures=format!("{TEST} --bin ci-fixture-provenance --test fixture_git\n{RUN} --bin ci-fixture-provenance");
            let release = format!("{TEST} --bin lekalo-release --test release_version");
            require(
                (owner == "cli-core" && (run == &fixtures || run == &release || run == &guard))
                    || (owner == "docs" && run == &docs)
                    || step
                        .condition
                        .as_deref()
                        .is_some_and(|condition| condition.contains("failure()")),
                format!("Hidden Cargo in {owner}"),
            )?;
        }
    }
    let receiver = position(
        job,
        |step| step.uses.as_deref() == Some(DOWNLOAD),
        "runtime artifact download",
    )?;
    expected_field(
        &job.steps[receiver].raw,
        "path",
        10,
        &format!("{}/runtime-{profile}", expression("runner.temp")),
        owner,
    )
}

fn externalize(text: &str) -> String {
    text.replace(&expression("matrix.os"), &expression("inputs.os"))
        .replace("adapters/python/", "tests/external/lekalo-python/")
        .replace(
            "tests/external/lekalo-python/tests/observed-host.test.mjs",
            "tests/python-observed-host.test.mjs",
        )
        .replace(
            "adapters/node-typescript",
            "tests/external/lekalo-typescript/adapters/node-typescript",
        )
        .replace(
            "tests/fixtures/node-typescript-scanner/",
            "tests/external/lekalo-typescript/tests/fixtures/node-typescript-scanner/",
        )
        .replace(
            "tests/fixtures/node-typescript-transport/",
            "tests/external/lekalo-typescript/tests/fixtures/node-typescript-transport/",
        )
        .replace(
            "npm ci --prefix tests/external/lekalo-typescript/adapters/node-typescript",
            "npm ci --prefix \"$LEKALO_TYPESCRIPT_ROOT/adapters/node-typescript\"",
        )
        .replace(
            "working-directory: sdk/",
            "working-directory: tests/external/lekalo-adapter-sdk/sdk/",
        )
}

fn validate_inventory(
    graph: &Jobs,
    inventory: &Inventory,
    transitions: &Transitions,
) -> Result<()> {
    require(
        inventory.gates.len() == 46,
        "Unexpected historical gate inventory size",
    )?;
    for (owner, prerequisites) in &inventory.prerequisites {
        let lane = job(graph, owner)?;
        let mut positions = Vec::new();
        for gate in inventory
            .gates
            .iter()
            .filter(|gate| gate.owner == *owner && !TYPESCRIPT_GATES.contains(&gate.id.as_str()))
        {
            positions.push(position(
                lane,
                |step| step.name.as_deref() == Some(&gate.name),
                &gate.name,
            )?);
        }
        if owner == "rust-process" {
            positions.push(position(
                lane,
                |step| step.command(&format!("{RUN} --bin ci-rust-tests -- --lane=process")),
                "process Rust gate",
            )?);
        }
        for index in prerequisites {
            if TYPESCRIPT_SETUP.contains(index) {
                continue;
            }
            let setup = inventory
                .setup
                .iter()
                .find(|setup| setup.index == *index)
                .ok_or_else(|| format!("Unknown setup {index}"))?;
            let expected = apply(
                externalize(&setup.raw),
                transitions.setup.get(index).map_or(&[], Vec::as_slice),
                &format!("setup {index}"),
            )?;
            let actual = position(
                lane,
                |step| step.raw == expected,
                &format!("{owner}: prerequisite {index}"),
            )?;
            require(
                !positions.is_empty()
                    && positions.iter().all(|&gate| {
                        if *index == 104 {
                            actual > gate
                        } else {
                            actual < gate
                        }
                    }),
                format!("{owner}: wrong prerequisite order {index}"),
            )?;
        }
    }

    let mut caches = BTreeSet::new();
    for step in graph
        .values()
        .flat_map(|job| &job.steps)
        .filter(|step| step.uses.as_deref() == Some("Swatinem/rust-cache@v2"))
    {
        require(
            caches.insert(field(&step.raw, "shared-key", 10)?),
            "Cargo cache keys overlap between lanes",
        )?;
    }
    let mut seen = BTreeSet::new();
    let mut commands = BTreeMap::<&str, usize>::new();
    for gate in &inventory.gates {
        require(seen.insert(gate.id.as_str()), "Duplicate inventory entry")?;
        let mut matches = graph
            .iter()
            .flat_map(|(id, job)| {
                job.steps
                    .iter()
                    .enumerate()
                    .map(move |(index, step)| (id, job, index, step))
            })
            .filter(|(_, _, _, step)| step.name.as_deref() == Some(&gate.name));
        if TYPESCRIPT_GATES.contains(&gate.id.as_str()) {
            require(
                matches.next().is_none(),
                format!("{}: owned by lekalo-typescript", gate.id),
            )?;
            continue;
        }
        let (owner, job, index, step) = matches
            .next()
            .ok_or_else(|| format!("{}: Missing gate", gate.id))?;
        require(
            matches.next().is_none() && owner == &gate.owner,
            format!("{}: one owner", gate.id),
        )?;
        let expected = apply(
            externalize(&gate.raw),
            transitions.gates.get(&gate.id).map_or(&[], Vec::as_slice),
            &gate.id,
        )?;
        require(
            step.raw == expected,
            format!("{}: gate arguments/env/conditions/timeout changed", gate.id),
        )?;
        if let Some(command) = step.run.as_deref() {
            *commands.entry(command).or_default() += 1;
        }
        if ["build-test-015", "build-test-028"].contains(&gate.id.as_str()) {
            require(
                index > 0
                    && job.steps[index - 1].uses.as_deref() == Some(TOOLCHAIN)
                    && job.steps[index - 1].condition == gate.condition,
                "Diagnostic toolchain must be failure-only",
            )?;
        }
    }
    require(
        transitions
            .gates
            .keys()
            .all(|id| seen.contains(id.as_str())),
        "Review references an unknown gate",
    )?;
    for (command, count) in commands {
        let actual = graph
            .values()
            .flat_map(|job| &job.steps)
            .filter(|step| step.command(command))
            .count();
        require(actual == count, "Unexpected repeated gate command")?;
    }
    for (owner, tool, cases) in [
        (
            "cli-core",
            "foundation-contract-gates",
            &[
                "ci-report-smoke \"$REPORTS\"",
                "context-budget",
                "run-history-cli",
                "search-cli",
                "search-benchmark",
                "provider --require-binary",
                "explain",
                "privacy-evaluator-parity",
                "privacy-runtime",
                "privacy-leak-corpus",
            ][..],
        ),
        (
            "cli-core",
            "protocol-schema-tool",
            &[
                "coupling-gate --check",
                "ai-lint-gate report --check",
                "ai-lint-gate evidence --check",
                "ai-lint-gate config --check",
                "ai-lint-gate waivers --check",
                "ai-lint-gate comparison --check",
                "waiver-gate ai-lint-waivers --check",
                "waiver-gate waiver-input --check",
                "waiver-gate waiver-audit --check",
            ][..],
        ),
        (
            "cli-core",
            "structure-contract-gates",
            &["install-prompt"][..],
        ),
        (
            "mcp",
            "protocol-schema-tool",
            &["mcp-stdio --check", "mcp-notifications --check"][..],
        ),
    ] {
        for case in cases {
            let command = format!("{CONTRACT} --bin {tool} -- {case}");
            require(
                workflow::runtime_gate(graph, &command, RuntimeGate::default())? == owner,
                format!("Wrong runtime owner for {command}"),
            )?;
        }
    }
    let command =
        format!("{CONTRACT} --bin foundation-contract-gates -- external-runtime --windows-launch");
    let options = RuntimeGate {
        condition: Some("runner.os == 'Windows'"),
        ..RuntimeGate::default()
    };
    require(
        workflow::runtime_gate(graph, &command, options)? == "cli-core",
        "Wrong Windows launch owner",
    )
}

fn validate_caller(parent: &Jobs, input: &Workflows) -> Result<()> {
    let changes = job(parent, "changes")?;
    require(
        changes.needs.is_empty() && field(&changes.raw, "if", 4)?.is_none(),
        "changes must run unconditionally",
    )?;
    mandatory(changes, "changes")?;
    require_opt_in(changes, "changes")?;
    for key in ["mode", "reason", "areas"]
        .into_iter()
        .chain(input.lanes.lanes.iter().map(String::as_str))
    {
        expected_field(
            &changes.raw,
            key,
            6,
            &expression(&format!("steps.select.outputs.{key}")),
            "changes output",
        )?;
    }
    let checkout = changes.steps.first().ok_or("Missing changes checkout")?;
    expected_field(
        &checkout.raw,
        "fetch-depth",
        10,
        "2",
        "changes checkout must fetch merge parents",
    )?;
    let toolchain = position(
        changes,
        |step| step.uses.as_deref() == Some(TOOLCHAIN) && step.condition.is_none(),
        "lane selector toolchain",
    )?;
    let tests = position(
        changes,
        |step| step.command(&format!("{TEST} --bin ci-select-lanes")) && step.condition.is_none(),
        "lane selector tests",
    )?;
    let sources = position(
        changes,
        |step| {
            step.command(&format!("{RUN} --bin ci-platform -- sources")) && step.condition.is_none()
        },
        "tracked source policy",
    )?;
    let selector = position(
        changes,
        |step| {
            step.command(&format!("{RUN} -- --github-output \"$GITHUB_OUTPUT\""))
                && step.condition.is_none()
        },
        "lane selector",
    )?;
    require(
        toolchain > 0 && toolchain < tests && tests < sources && sources < selector,
        "changes must set up Rust, test the policy and run the selector",
    )?;
    expected_field(
        &changes.steps[selector].raw,
        "id",
        8,
        "select",
        "changes selector",
    )?;

    let gate = job(parent, "ci-gate")?;
    expected_field(&gate.raw, "if", 4, "always()", "required aggregator")?;
    mandatory(gate, "ci-gate")?;
    require_opt_in(gate, "ci-gate")?;
    let needs: BTreeSet<_> = gate.needs.iter().map(String::as_str).collect();
    require(
        needs == input.lanes.jobs.iter().map(String::as_str).collect()
            && needs
                == parent
                    .keys()
                    .filter(|id| id.as_str() != "ci-gate")
                    .map(String::as_str)
                    .collect()
            && needs.len() == gate.needs.len(),
        "ci-gate needs must match the lane contract and all other jobs",
    )?;
    let verifier = position(
        gate,
        |step| step.command(&format!("{RUN} -- --verify-gate")) && step.condition.is_none(),
        "native CI verifier",
    )?;
    let toolchain = position(
        gate,
        |step| step.uses.as_deref() == Some(TOOLCHAIN) && step.condition.is_none(),
        "CI verifier toolchain",
    )?;
    require(
        toolchain > 0 && toolchain < verifier,
        "Set up Rust before CI verification",
    )?;
    let environment = &gate.steps[verifier].env;
    require(
        environment.get("NEEDS_JSON") == Some(&expression("toJSON(needs)"))
            && environment.get("GITHUB_REF") == Some(&expression("github.ref")),
        "ci-gate must pass toJSON(needs) and github.ref",
    )?;

    for (id, output, dependencies) in [
        ("contracts-rust", "contracts_rust", &["changes"][..]),
        ("contracts", "contracts", &["changes", "contracts-rust"][..]),
        ("fmt", "rust_checks", &["changes"][..]),
        ("clippy", "rust_checks", &["changes"][..]),
        ("msrv", "rust_checks", &["changes"][..]),
        (
            "runtime-packages",
            "runtime_packages",
            &["changes", "contracts-rust"][..],
        ),
    ] {
        let job = job(parent, id)?;
        require(
            job.needs == dependencies,
            format!("{id}: unexpected needs routing"),
        )?;
        expected_field(
            &job.raw,
            "if",
            4,
            &format!("needs.changes.outputs.{output} == 'true'"),
            id,
        )?;
        mandatory(job, id)?;
        require_opt_in(job, id)?;
    }

    let producer = job(parent, "contracts-rust")?;
    let target = position(
        producer,
        |step| {
            step.name.as_deref()
                == Some("Keep the trusted worker's Cargo target outside checkout cleanup")
        },
        "trusted Cargo target selection",
    )?;
    let target = &producer.steps[target];
    let expected = r#"set -euo pipefail
target=$(realpath -ms -- "$RUNNER_TEMP/../.lekalo-contracts-target")
mkdir -p -- "$target"
printf 'CARGO_TARGET_DIR=%s\n' "$target" >> "$GITHUB_ENV""#;
    require(
        target.condition.as_deref() == Some("runner.environment == 'self-hosted'")
            && target.command(expected),
        "Only the trusted worker selects the existing Cargo target",
    )?;
    position(
        producer,
        |step| {
            step.command(&format!(
                "{CONTRACTS_CLI} prepare \"$RUNNER_TEMP/contracts-cli\" --strip"
            ))
        },
        "contracts CLI preparation outside the Cargo cache",
    )?;
    let upload = position(
        producer,
        |step| step.uses.as_deref() == Some("actions/upload-artifact@v7"),
        "contracts CLI upload",
    )?;
    expected_field(
        &producer.steps[upload].raw,
        "path",
        10,
        &format!("{}/contracts-cli/", expression("runner.temp")),
        "contracts Rust handoff",
    )?;

    let tag = job(parent, "release-version")?;
    let verify = position(
        tag,
        |step| {
            step.command(&format!("{RUN} --bin lekalo-release -- check-version"))
                && step.condition.is_none()
        },
        "native tag gate",
    )?;
    require(
        verify > 0
            && tag.steps[..verify]
                .iter()
                .any(|step| step.uses.as_deref() == Some(TOOLCHAIN) && step.condition.is_none()),
        "Tag gate must run the native version check",
    )?;
    for id in ["contracts", "runtime-packages"] {
        validate_contract_handoff(job(parent, id)?, id)?;
    }

    let owner_keys: BTreeSet<_> = ["changes", "ci-gate", "platform"]
        .into_iter()
        .chain(input.inventory.unchanged_jobs.keys().map(String::as_str))
        .collect();
    require(
        parent.keys().map(String::as_str).collect::<BTreeSet<_>>() == owner_keys,
        "Caller job inventory changed",
    )?;
    for (id, hash) in &input.inventory.unchanged_jobs {
        let job = job(parent, id)?;
        let normalized = apply(
            job.raw.clone(),
            input.transitions.jobs.get(id).map_or(&[], Vec::as_slice),
            id,
        )?;
        hash_matches(&normalized, hash, &format!("Unrelated job {id} changed"))?;
    }
    require(
        input
            .transitions
            .jobs
            .keys()
            .all(|id| input.inventory.unchanged_jobs.contains_key(id)),
        "Review references an unknown caller job",
    )?;
    let (header, _) = input
        .caller
        .split_once("\njobs:")
        .ok_or("Missing caller jobs")?;
    hash_matches(
        header,
        &input.inventory.caller_preamble_sha256,
        "Event/env/permission policy changed",
    )
}

fn require_opt_in(job: &Job, id: &str) -> Result<()> {
    require(
        job.runner
            .as_deref()
            .is_some_and(|runner| runner.contains(OPT_IN)),
        format!("{id}: private runners must be opt-in"),
    )
}

fn validate_contract_handoff(job: &Job, id: &str) -> Result<()> {
    let receive = position(
        job,
        |step| step.uses.as_deref() == Some(DOWNLOAD),
        "contracts artifact download",
    )?;
    let verify = position(
        job,
        |step| {
            step.command(&format!("{CONTRACTS_CLI} verify target/debug"))
                && step.condition.is_none()
        },
        "contracts handoff verification",
    )?;
    require(
        receive > 0 && verify > receive,
        format!("{id}: Rust verification must follow the download"),
    )?;
    let bootstrap = if id == "contracts" {
        let bootstrap = position(
            job,
            |step| step.uses.as_deref() == Some(TOOLCHAIN),
            "Contracts Rust toolchain",
        )?;
        let provision = position(
            job,
            |step| step.command(PROVISION),
            "Contracts package provision",
        )?;
        require(
            bootstrap < provision,
            "Contracts must set up Rust before provisioning",
        )?;
        bootstrap
    } else {
        receive - 1
    };
    require(
        job.steps[bootstrap].raw == "      - uses: dtolnay/rust-toolchain@stable",
        format!("{id}: prepare Rust before the handoff"),
    )?;
    let contract_commands = [
        format!("{TEST} --bin ci-contracts-cli --test contracts_handoff"),
        format!("{TEST} --bin ci-rust-tests"),
        format!("{CONTRACT} --bin protocol-schema-tool -- mcp-gate --check"),
        format!("{CONTRACT} --bin protocol-schema-tool -- mcp --check"),
        format!("{CONTRACT} --bin protocol-schema-tool -- mcp-boundaries --check"),
        format!("{CONTRACT} --bin foundation-contract-gates -- task-links-contracts --schema-only"),
        format!("{CONTRACT} --bin foundation-contract-gates -- native-gate-contracts"),
    ];
    let restricted = r#"PATH="$tools" "$CARGO_TARGET_DIR/debug/foundation-contract-gates""#;
    let runtime_commands = [
        format!("{TEST} --test external_tool"),
        format!("{restricted} external-runtime"),
        format!("{restricted} binding-assessment"),
        format!("{restricted} temporal-decisions"),
    ];
    let commands: &[String] = if id == "contracts" {
        &contract_commands
    } else {
        &runtime_commands
    };
    for command in commands {
        require(
            job.steps
                .iter()
                .filter(|step| step.has_command(command) && step.condition.is_none())
                .count()
                == 1,
            format!("{id}: missing or duplicate gate {command}"),
        )?;
    }
    Ok(())
}

fn validate_release(release: &str, hash: &str, edits: &[Edit]) -> Result<()> {
    let graph = workflow::jobs(release)?;
    const BINARY: &str = "./automation/scripts/ci/target/debug/lekalo-release";
    const BUILD:&str="cargo build --manifest-path automation/scripts/ci/Cargo.toml --locked --bin lekalo-release --target-dir automation/scripts/ci/target";
    const PACK:&str="cargo run --manifest-path automation/scripts/ci/Cargo.toml --locked --bin lekalo-release -- package";
    for (owner, modes) in [
        ("prepare", &["prepare"][..]),
        ("build", &["package"][..]),
        ("publish", &["collect", "publish"][..]),
    ] {
        let job = job(&graph, owner)?;
        let toolchain = position(
            job,
            |step| step.uses.as_deref() == Some(TOOLCHAIN) && step.condition.is_none(),
            "release toolchain",
        )?;
        let compiler = job.steps.iter().position(|step| step.command(BUILD));
        if owner != "build" {
            let compiler = compiler.ok_or("build the helper before passing the release token")?;
            let step = &job.steps[compiler];
            require(
                compiler > toolchain
                    && step.condition.is_none()
                    && !step.env.contains_key("GH_TOKEN"),
                "build the helper before passing the release token",
            )?;
            require(
                step.raw == format!("      - name: Build the release helper\n        run: {BUILD}"),
                "Release helper build custody",
            )?;
        }
        for mode in modes {
            let command = if owner == "build" {
                PACK.to_owned()
            } else {
                format!("{BINARY} {mode}")
            };
            let index = position(
                job,
                |step| step.command(&command),
                &format!("native release command {mode}"),
            )?;
            require(
                index > toolchain && compiler.is_none_or(|build| index > build),
                format!("{owner}: release command {mode} must run after the toolchain is ready"),
            )?;
        }
    }
    let normalized = apply(release.to_owned(), edits, "Release policy changed")?;
    hash_matches(&normalized, hash, "Release policy changed")
}

fn run() -> Result<Option<Value>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let root = match args.as_slice() {
        [mode] if mode == "sources" => {
            source_policy::check(&env::current_dir()?)?;
            return Ok(None);
        }
        [mode] if mode == "temp-env" => {
            temp_environment::write()?;
            return Ok(None);
        }
        [] => env::current_dir()?,
        [flag, root] if flag == "--root" => std::path::absolute(root)?,
        _ => return Err("Usage: ci-platform [--root DIRECTORY|temp-env|sources]".into()),
    };
    Workflows::load(&root)?.verify().map(Some)
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            if let Some(report) = report {
                println!("{report}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
