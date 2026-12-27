//! Exercise live registry admission against every landed contract gate.
use lekalo_contract_gates::diagnostic_registry::live_union_base;
use lekalo_contract_gates::{
    capture_for, check_status, physical_project_path, read_json_at, Result,
};
use serde_json::{json, Value};
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const REGISTRY: &str = "contracts/diagnostic-registry.v0.8.0.json";
const FAMILIES: &[&str] = &[
    "format.",
    "adoption.",
    "managed.",
    "portability.",
    "tasklink.",
    "worklog-changelog.",
    "module-api.",
    "mcp.",
];
const NODE_GATES: &[&str] = &["test-mcp-host.mjs", "test-portability-contracts.mjs"];
const GUARD: &str = "LEKALO_REGISTRY_UNION_BIN";
const PIN: &str = "LEKALO_UNION_BASE";
const LIMIT: u64 = 8 * 1024 * 1024;

struct Gate {
    name: &'static str,
    program: PathBuf,
    args: Vec<OsString>,
}

impl Gate {
    fn new(name: &'static str, program: impl Into<PathBuf>, args: &[&str]) -> Self {
        Self {
            name,
            program: program.into(),
            args: args.iter().map(OsString::from).collect(),
        }
    }

    fn node(name: &'static str, stage: &Path) -> Self {
        Self {
            name,
            program: PathBuf::from("node"),
            args: vec![stage.join("scripts").join(name).into()],
        }
    }

    fn run(&self, fixture: &Fixture, pin: Option<&str>, timeout: u64) -> Result<Output> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .current_dir(&fixture.stage)
            .env(GUARD, &fixture.guard)
            .env_remove(PIN);
        if let Some(pin) = pin {
            command.env(PIN, pin);
        }
        capture_for(&mut command, LIMIT, Duration::from_secs(timeout))
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    stage: PathBuf,
    guard: PathBuf,
}

fn cargo_build(root: &Path, manifest: &str, binary: &str, target: &Path) -> Result<PathBuf> {
    let mut command = Command::new(env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo")));
    let output = capture_for(
        command
            .current_dir(root)
            .args([
                "build",
                "--quiet",
                "--locked",
                "--manifest-path",
                manifest,
                "--bin",
                binary,
                "--target-dir",
            ])
            .arg(target),
        LIMIT,
        Duration::from_secs(300),
    )?;
    check_status(&output, &["cargo", "build", "--bin", binary], 0)?;
    Ok(target
        .join("debug")
        .join(format!("{binary}{}", env::consts::EXE_SUFFIX)))
}

fn registry_guard(root: &Path) -> Result<PathBuf> {
    if let Some(path) = env::var_os(GUARD).filter(|path| !path.is_empty()) {
        return Ok(std::path::absolute(path)?);
    }
    let target =
        root.join(env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "scripts/ci/target".into()));
    cargo_build(root, "scripts/ci/Cargo.toml", "ci-registry-union", &target)
}

impl Fixture {
    fn new(root: &Path, registry: &Value, guard: PathBuf) -> Result<Self> {
        let temp = tempfile::Builder::new()
            .prefix("lekalo-mcp-union-rust-")
            .tempdir()?;
        let stage = physical_project_path(temp.path())?;
        fs::create_dir_all(stage.join("scripts/lib"))?;
        fs::create_dir(stage.join("contracts"))?;
        for path in NODE_GATES
            .iter()
            .copied()
            .chain(["registry-union.mjs", "lib/registry-union.mjs"])
        {
            fs::copy(
                root.join("scripts").join(path),
                stage.join("scripts").join(path),
            )?;
        }
        // Sibling schemas are available even if a gate compiles its wire types
        // before reporting a missing registry family.
        for entry in fs::read_dir(root.join("contracts"))? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("mcp") || name.contains("diagnostic-registry") {
                fs::copy(entry.path(), stage.join("contracts").join(name.as_ref()))?;
            }
        }
        let fixture = Self {
            _temp: temp,
            stage,
            guard,
        };
        fixture.write(registry)?;
        fixture.git(&["init", "--quiet"])?;
        fixture.commit("synthetic landed union")?;
        fixture.git(&["branch", "ichinya/M8"])?;
        let control = Gate::new("registry union positive control", &fixture.guard, &[]);
        check_status(&control.run(&fixture, None, 30)?, &[control.name], 0)?;
        Ok(fixture)
    }

    fn git(&self, args: &[&str]) -> Result<()> {
        let output = capture_for(
            Command::new("git").current_dir(&self.stage).args(args),
            LIMIT,
            Duration::from_secs(30),
        )?;
        check_status(&output, args, 0)
    }

    fn commit(&self, message: &str) -> Result<()> {
        self.git(&["-c", "core.autocrlf=false", "add", "--", REGISTRY])?;
        self.git(&[
            "-c",
            "user.name=MCP union regression",
            "-c",
            "user.email=mcp-union@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            message,
        ])
    }

    fn write(&self, registry: &Value) -> Result<()> {
        fs::write(
            self.stage.join(REGISTRY),
            serde_json::to_string_pretty(registry)? + "\n",
        )?;
        Ok(())
    }
}

fn refused(output: Output, gate: &str, reason: &str) -> Result<()> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.code().is_none()
        || output.status.success()
        || !stderr.contains(reason)
        || stdout.contains(r#""mode":"selftest""#)
    {
        return Err(format!(
            "{gate}: expected {reason}, got {}\n{stdout}{stderr}",
            output.status
        )
        .into());
    }
    Ok(())
}

fn gates(root: &Path, stage: &Path, current: &Path) -> Result<Vec<Gate>> {
    let target = root
        .join(env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "scripts/contracts/target".into()));
    let foundation = cargo_build(
        root,
        "scripts/contracts/Cargo.toml",
        "foundation-contract-gates",
        &target,
    )?;
    let mut gates = NODE_GATES
        .iter()
        .map(|name| Gate::node(name, stage))
        .collect::<Vec<_>>();
    for (name, args) in [
        ("module-api-contracts", ["module-api-gate", "--check"]),
        ("adoption-contracts", ["adoption-gate", "--check"]),
        ("mcp-boundaries", ["mcp-boundaries", "--check"]),
        ("mcp-stdio", ["mcp-stdio", "--check"]),
        ("mcp-contracts", ["mcp-gate", "--check"]),
    ] {
        gates.push(Gate::new(name, current, &args));
    }
    gates.push(Gate::new(
        "task-links-contracts",
        &foundation,
        &["task-links-contracts", "--schema-only"],
    ));
    let mut format = Gate::new(
        "format-contracts",
        foundation,
        &["format-contracts", "--root"],
    );
    format.args.push(stage.into());
    gates.push(format);
    gates.push(Gate::new(
        "managed-contracts",
        current,
        &["managed-gate", "--check"],
    ));
    Ok(gates)
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    // Reject malformed ref overrides before preparing the synthetic Git repo.
    let base = live_union_base()?;
    let guard = registry_guard(root)?;
    let mut command = Command::new(&guard);
    command.current_dir(root);
    if let Some(base) = &base {
        command.args(["--base", base]);
    }
    let output = capture_for(&mut command, LIMIT, Duration::from_secs(30))?;
    check_status(&output, &["ci-registry-union"], 0)?;
    let registry = read_json_at(root, REGISTRY)?;
    let fixture = Fixture::new(root, &registry, guard)?;
    let current = env::current_exe()?;
    let gates = gates(root, &fixture.stage, &current)?;
    let additional = [
        Gate::new("mcp-union", &current, &["mcp-union", "--check"]),
        Gate::node("registry-union.mjs", &fixture.stage),
    ];
    let mut checks = 1;
    for pin in ["--selftest", "-bad-ref"] {
        for gate in gates.iter().chain(&additional) {
            refused(
                gate.run(&fixture, Some(pin), 30)?,
                gate.name,
                "registry union guard: invalid LEKALO_UNION_BASE",
            )?;
            checks += 1;
        }
    }
    for args in [
        &["--base", "--selftest"][..],
        &["--base", "-bad-ref"],
        &["--base"],
        &["--ref", "--selftest"],
    ] {
        let guard = Gate::new("malformed registry guard argv", &fixture.guard, args);
        refused(
            guard.run(&fixture, None, 30)?,
            guard.name,
            "registry union guard:",
        )?;
        checks += 1;
    }
    let originals = registry["entries"]
        .as_array()
        .ok_or("Missing diagnostic registry entries")?;
    for family in FAMILIES {
        let mut missing = registry.clone();
        let entries = missing["entries"].as_array_mut().unwrap();
        entries.retain(|entry| !entry["id"].as_str().unwrap_or_default().starts_with(family));
        if entries.len() == originals.len() {
            return Err(format!("Landed family absent from positive control: {family}").into());
        }
        fixture.write(&missing)?;
        fixture.commit(&format!("drop {family}"))?;
        let reason = format!("dropped landed families ({family})");
        for gate in &gates {
            let output = gate.run(&fixture, None, 120)?;
            if !String::from_utf8_lossy(&output.stderr).contains("registry union guard:") {
                return Err(format!(
                    "{}: registry guard was not reached: {}",
                    gate.name,
                    String::from_utf8_lossy(&output.stderr)
                )
                .into());
            }
            refused(output, gate.name, &reason)?;
            checks += 1;
        }
    }
    Ok(
        json!({"ok":true,"gate":"mcp-union","gates":gates.len(),"landedFamilies":FAMILIES.len(),"checks":checks}),
    )
}
