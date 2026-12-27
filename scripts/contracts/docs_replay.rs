use crate::docs_inventory::safe_path;
use crate::docs_replay_registry::{Example, Registry, Step, Stream};
use crate::fixture_process;
use lekalo_contract_gates::{
    checkout_binary, repository, sha256, Contracts, Result, SchemaResource,
};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const INPUTS: [&str; 11] = [
    "scripts",
    "adapters",
    "contracts",
    "tests/fixtures",
    "docs",
    "README.md",
    "Cargo.toml",
    "Cargo.lock",
    "crates",
    ".gitattributes",
    "external-tools.lock.json",
];
const IGNORED: [&str; 5] = [".git", "target", "node_modules", "vendor", ".lekalo"];
type Inventory = BTreeMap<PathBuf, String>;

struct Replay {
    root: tempfile::TempDir,
    temporary: PathBuf,
    repository_copy: Option<PathBuf>,
    tracked_homes: BTreeSet<PathBuf>,
    binary: PathBuf,
    rustup: Option<OsString>,
}

impl Replay {
    fn new() -> Result<Self> {
        let binary = checkout_binary()?;
        if !binary.is_file() {
            return Err("binary-missing: cargo build -p lekalo-cli --locked".into());
        }
        let tracked = fixture_process::git(repository(), &["ls-files", "-z"], "replay-inventory")?;
        let mut tracked_homes = BTreeSet::new();
        for path in std::str::from_utf8(&tracked)?
            .split('\0')
            .filter(|path| !path.is_empty())
        {
            for ancestor in Path::new(path)
                .ancestors()
                .filter(|path| !path.as_os_str().is_empty())
            {
                tracked_homes.insert(ancestor.to_owned());
            }
        }
        let root = tempfile::Builder::new()
            .prefix("lekalo-docs-105-")
            .tempdir()?;
        let temporary = root.path().join("tmp");
        fs::create_dir(&temporary)?;
        let mut replay = Self {
            root,
            temporary,
            repository_copy: None,
            tracked_homes,
            binary,
            rustup: None,
        };
        // A disposable checkout does not inherit directory-local Rustup overrides.
        let mut rustup = replay.command("rustup", repository());
        let probe = fixture_process::run(
            rustup.args(["show", "active-toolchain"]),
            Duration::from_secs(10),
        );
        replay.rustup = probe
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|output| output.split_whitespace().next().map(OsString::from));
        Ok(replay)
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>, cwd: &Path) -> Command {
        let mut command = Command::new(program);
        command.current_dir(cwd);
        for variable in ["TMPDIR", "TEMP", "TMP"] {
            command.env(variable, &self.temporary);
        }
        fixture_process::isolate_git(&mut command);
        command
    }

    fn admit(&self, path: &Path) -> bool {
        !path
            .components()
            .any(|component| IGNORED.iter().any(|name| component.as_os_str() == *name))
            || self.tracked_homes.contains(path)
    }

    fn walk(
        &self,
        directory: &Path,
        logical: &Path,
        mut visit: impl FnMut(&Path, &Path, bool) -> Result<()>,
    ) -> Result<()> {
        fn recurse(
            replay: &Replay,
            root: &Path,
            directory: &Path,
            logical: &Path,
            visit: &mut impl FnMut(&Path, &Path, bool) -> Result<()>,
        ) -> Result<()> {
            for item in directory.read_dir()? {
                let item = item?;
                let full = item.path();
                let child = full.strip_prefix(root)?;
                if !replay.admit(&logical.join(child)) {
                    continue;
                }
                let directory = item.metadata()?.is_dir();
                visit(&full, child, directory)?;
                if directory {
                    recurse(replay, root, &full, logical, visit)?;
                }
            }
            Ok(())
        }
        recurse(self, directory, directory, logical, &mut visit)
    }

    fn inventory(&self, directory: &Path, logical: &Path) -> Result<Inventory> {
        let mut files = Inventory::new();
        self.walk(directory, logical, |path, relative, directory| {
            if !directory {
                files.insert(relative.to_owned(), sha256(fs::read(path)?));
            }
            Ok(())
        })?;
        Ok(files)
    }

    fn sources(&self) -> Result<Inventory> {
        let mut entries = Inventory::new();
        for input in INPUTS {
            let path = safe_path(input)?;
            if path.is_dir() {
                let files = self.inventory(&path, Path::new(input))?;
                entries.extend(
                    files
                        .into_iter()
                        .map(|(name, digest)| (Path::new(input).join(name), digest)),
                );
            } else {
                entries.insert(PathBuf::from(input), sha256(fs::read(path)?));
            }
        }
        Ok(entries)
    }

    fn copy(&self, source: &Path, target: &Path, logical: &Path) -> Result<()> {
        assert!(target.starts_with(self.root.path()));
        if !source.is_dir() {
            fs::copy(source, target)?;
            return Ok(());
        }
        fs::create_dir_all(target)?;
        self.walk(source, logical, |path, relative, directory| {
            let target = target.join(relative);
            if directory {
                fs::create_dir(&target)?;
            } else {
                fs::copy(path, &target)?;
            }
            Ok(())
        })
    }

    fn repository(&mut self) -> Result<PathBuf> {
        if let Some(copy) = &self.repository_copy {
            return Ok(copy.clone());
        }
        let copy = self.root.path().join("repository");
        fs::create_dir(&copy)?;
        for name in INPUTS {
            self.copy(&safe_path(name)?, &copy.join(name), Path::new(name))?;
        }
        let directory = copy.join("target/debug");
        fs::create_dir_all(&directory)?;
        fs::copy(
            &self.binary,
            directory.join(self.binary.file_name().unwrap()),
        )?;

        // Git applies the copied attributes and the configured clean filter in
        // a private index. Source checkout custody paths have been removed.
        for (stage, args) in [
            ("replay-init", &["init", "--quiet"][..]),
            (
                "replay-add",
                &[
                    "-c",
                    "core.autocrlf=false",
                    "add",
                    "--force",
                    "--",
                    ".gitattributes",
                    "tests/fixtures",
                ][..],
            ),
        ] {
            let mut git = self.command("git", &copy);
            fixture_process::git_with(git.args(args), Duration::from_secs(120), stage)?;
        }
        self.repository_copy = Some(copy.clone());
        Ok(copy)
    }

    fn workspace(&mut self, example: &Example) -> Result<PathBuf> {
        if example.fixture == "repository" {
            return self.repository();
        }
        let work = self.root.path().join(&example.id);
        fs::create_dir(&work)?;
        if example.fixture != "empty" {
            let source = safe_path(&example.fixture)?;
            self.copy(&source, &work, Path::new(&example.fixture))?;
        }
        Ok(work)
    }

    fn run(&self, cwd: &Path, line: &str, expected: i32, stream: Stream) -> Result<Vec<u8>> {
        let mut argv = line.split(' ');
        let program = argv.next().unwrap();
        let executable = match program {
            "lekalo" => self.binary.as_os_str(),
            "node" | "cargo" => std::ffi::OsStr::new(program),
            _ => return Err(format!("unknown replay program: {program}").into()),
        };
        let mut command = self.command(executable, cwd);
        if program == "cargo" {
            if let Some(toolchain) = &self.rustup {
                command.env("RUSTUP_TOOLCHAIN", toolchain);
            }
        }
        let result = fixture_process::run(command.args(argv.clone()), Duration::from_secs(900));
        let code = result.as_ref().ok().and_then(|output| output.status.code());
        if code != Some(expected) {
            let failed = Regex::new(r"(?m)^FAIL - ([a-z-]+) ")?;
            let stdout = result.as_ref().ok().map_or_else(String::new, |output| {
                String::from_utf8_lossy(&output.stdout).into_owned()
            });
            let failed_legs: Vec<_> = failed
                .captures_iter(&stdout)
                .map(|row| row[1].to_owned())
                .collect();
            let git_failures: Vec<Value> = result
                .as_ref()
                .ok()
                .into_iter()
                .flat_map(|output| output.stderr.split(|byte| *byte == b'\n'))
                .filter_map(|row| serde_json::from_slice::<Value>(row).ok())
                .filter(|row| row["gate"] == "fixture-git")
                .collect();
            eprintln!(
                "{}",
                json!({"gate": "docs-examples-child", "program": program, "exit": code,
                "code": result.err().map(|error| error.kind().to_string()), "failedLegs": failed_legs, "gitFailures": git_failures})
            );
            return Err(format!(
                "unexpected exit: {program} {}",
                argv.take(2).collect::<Vec<_>>().join(" ")
            )
            .into());
        }
        let output = result?;
        let (receipt, other) = match stream {
            Stream::Stdout => (output.stdout, output.stderr),
            Stream::Stderr => (output.stderr, output.stdout),
        };
        if program == "lekalo" && !other.is_empty() {
            return Err("wrong result stream".into());
        }
        Ok(receipt)
    }
}

fn schemas() -> Result<Contracts> {
    let files = [
        "diagnostic.schema.v0.2.16.json",
        "orchestration-report.schema.v0.2.16.json",
        "validation-report.schema.v0.6.4.json",
        "inspect.schema.v0.8.0.json",
        "impact.schema.v0.2.16.json",
        "context-capsule.schema.v0.2.16.json",
        "trace-manifest.schema.v0.2.16.json",
        "provider-capabilities.schema.v0.8.0.json",
        "lock.schema.v0.3.2.json",
        "generate-check-receipt.schema.v0.6.3.json",
    ];
    let resources = files
        .into_iter()
        .map(|file| {
            SchemaResource::read(
                repository(),
                file,
                file,
                Some(format!("https://dev.lekalo/{file}")),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    Contracts::compile(resources)
}

fn receipt(output: &[u8]) -> Result<Value> {
    let markers = output
        .windows(2)
        .enumerate()
        .filter_map(|(index, bytes)| (bytes == b"\n{").then_some(index + 1));
    let markers: Vec<_> = std::iter::once(0).chain(markers).collect();
    markers
        .into_iter()
        .rev()
        .find_map(|index| serde_json::from_slice(&output[index..]).ok())
        .ok_or_else(|| "missing structured receipt".into())
}

fn schema(schemas: &Contracts, file: &str, value: &Value) -> Result<()> {
    schemas
        .validate(file, value)
        .map_err(|error| format!("schema refusal: {file}: {error}").into())
}

fn check(kind: &str, output: &[u8], cwd: &Path, schemas: &Contracts) -> Result<()> {
    match kind {
        "native-tests" => {
            let output = std::str::from_utf8(output)?;
            assert!(Regex::new(r"# pass 2\b")?.is_match(output));
            assert!(Regex::new(r"# fail 0\b")?.is_match(output));
            return Ok(());
        }
        "authority" => {
            let output = std::str::from_utf8(output)?;
            assert!(Regex::new(r"authority contract dev\.lekalo\.authority-matrix@0\.3\.2@sha256:[0-9a-f]{64}: PASS")?.is_match(output));
            return Ok(());
        }
        _ => {}
    }
    let value = receipt(output)?;
    match kind {
        "contract-coverage-missing" => {
            assert_eq!(value["status"], "invalid");
            assert_eq!(
                value["reasonCodes"],
                json!(["contracted.coverage-missing", "contracted.coverage-missing"])
            );
            let diagnostics = value["diagnostics"].as_array().unwrap();
            let mut symbols: Vec<_> = diagnostics
                .iter()
                .map(|diagnostic| diagnostic["symbol"].as_str().unwrap())
                .collect();
            symbols.sort_unstable();
            assert_eq!(symbols, ["planner.focus_task", "planner.list_tasks"]);
            for diagnostic in diagnostics {
                schema(schemas, "diagnostic.schema.v0.2.16.json", diagnostic)?;
                assert_eq!(diagnostic["id"], "contracted.coverage-missing");
                assert_eq!(diagnostic["severity"], "error");
                assert_eq!(diagnostic["data"]["detail"], "no-native-test");
            }
            return Ok(());
        }
        "verify" => {
            schema(schemas, "orchestration-report.schema.v0.2.16.json", &value)?;
            assert_eq!(value["operation"], "verify");
            assert_eq!(value["verdict"], "ready");
            let components = value["components"].as_array().unwrap();
            for (id, state) in [
                ("model.validation", "pass"),
                ("native.gates", "unsupported"),
                ("scenarios.execution", "unsupported"),
            ] {
                assert_eq!(
                    components.iter().find(|row| row["id"] == id).unwrap()["state"],
                    state
                );
            }
            return Ok(());
        }
        "provenance" => {
            assert_eq!(value["ok"], true);
            assert_eq!(value["evidenceBacked"], 0);
            assert!(
                value["binaryFixtures"].as_u64().unwrap() > 0,
                "private replay index must exercise binary custody"
            );
            return Ok(());
        }
        "planner-chain" => {
            assert_eq!(value["ok"], true);
            assert_eq!(value["stages"], 5);
            assert_eq!(
                value["stageNames"],
                json!([
                    "materialize-shared-planner-project",
                    "load-and-validate-project",
                    "graph-and-query-projections",
                    "semantic-diff-mutation",
                    "trace-manifest-chain"
                ])
            );
            assert!(value["stageDetails"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["ok"] == true));
            return Ok(());
        }
        _ => {}
    }
    assert_eq!(value["status"], "valid");
    match kind {
        "ir" => {
            let ir = &value["ir"];
            let keys: BTreeSet<_> = ir.as_object().unwrap().keys().map(String::as_str).collect();
            assert_eq!(
                keys,
                BTreeSet::from([
                    "contract",
                    "definitions",
                    "modelVersion",
                    "modules",
                    "project"
                ])
            );
            assert_eq!(ir["contract"], "dev.lekalo.ir@0.2.16");
            assert_eq!(ir["modelVersion"], "0.2.16");
            assert_eq!(ir["project"]["kind"], "project");
        }
        "validation" => {
            schema(schemas, "validation-report.schema.v0.6.4.json", &value)?;
            assert_eq!(value["validation"]["profile"], "strict");
            assert_eq!(value["validation"]["counts"]["error"], 0);
        }
        "inspect" => {
            schema(schemas, "inspect.schema.v0.8.0.json", &value["inspect"])?;
            assert_eq!(
                value["inspect"]["selector"]["resolvedId"],
                "planner.focus_task"
            );
            assert_eq!(value["inspect"]["symbol"]["kind"], "command");
        }
        "impact" => {
            let impact = &value["impact"];
            schema(schemas, "impact.schema.v0.2.16.json", impact)?;
            assert_eq!(impact["roots"], json!(["operation:planner.focus_task"]));
            assert!(impact["direct"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["subject"] == "endpoint:planner.endpoint_focus_task"));
        }
        "context" => {
            let context = &value["context"];
            schema(schemas, "context-capsule.schema.v0.2.16.json", context)?;
            assert_eq!(context["budget"]["limit"], 5000);
            assert_eq!(context["budget"]["fits"], true);
            assert!(!context["manifest"]["included"]
                .as_array()
                .unwrap()
                .is_empty());
        }
        "trace-validate" => {
            let trace = &value["trace"];
            assert_eq!(trace["manifestId"], "planner-trace-full");
            assert_eq!(trace["nodeCount"], 9);
            assert_eq!(trace["relationCount"], 9);
        }
        "trace-export" => {
            let trace = &value["trace"];
            schema(schemas, "trace-manifest.schema.v0.2.16.json", trace)?;
            assert_eq!(trace["completeness"], "full");
            assert_eq!(trace["nodes"].as_array().unwrap().len(), 9);
            assert_eq!(value["manifestDigest"], sha256(trace.to_string()));
        }
        "provider" => schema(schemas, "provider-capabilities.schema.v0.8.0.json", &value)?,
        "init" => {
            for path in ["lekalo/project.yaml", "lekalo/modules/planner/module.yaml"] {
                assert!(cwd.join(path).exists(), "missing initialized {path}");
            }
        }
        "contract-update" => {
            assert_eq!(value["symbols"], 4);
            assert!(value["recorded"]
                .as_array()
                .unwrap()
                .contains(&json!("planner.focus_task")));
        }
        "contract-attach" | "contract-check" => {
            assert!(!value["diagnostics"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["severity"] == "error")));
        }
        "privacy" => {
            assert_eq!(value["policyRef"]["version"], "0.3.2");
            assert_eq!(value["accepted"], true);
        }
        "lock" => {
            assert_eq!(value["counts"]["adapters"], 0);
            let lock = serde_json::from_slice(&fs::read(cwd.join("lekalo.lock"))?)?;
            schema(schemas, "lock.schema.v0.3.2.json", &lock)?;
        }
        "generate-check" => {
            schema(schemas, "generate-check-receipt.schema.v0.6.3.json", &value)?;
            assert_eq!(value["verdict"], "clean");
            assert_eq!(value["counts"]["artifacts"], 0);
        }
        _ => return Err(format!("unhandled semantic check: {kind}").into()),
    }
    Ok(())
}

fn controls(
    replay: &Replay,
    row: &Example,
    cwd: &Path,
    logical: &Path,
    schemas: &Contracts,
) -> Result<usize> {
    let run = |line: &str, exit: i32, stream: Stream| replay.run(cwd, line, exit, stream);
    match row.id.as_str() {
        "minimal-init" => {
            let after = replay.inventory(cwd, logical)?;
            run(&row.commands[0].line, 0, Stream::Stdout)?;
            assert!(
                replay.inventory(cwd, logical)? == after,
                "init idempotence failed"
            );
            let file = cwd.join("lekalo/project.yaml");
            let original = fs::read(&file)?;
            let conflicting = "unrelated-conflicting-content\n";
            fs::write(&file, conflicting)?;
            let denied = receipt(&run(&row.commands[0].line, 3, Stream::Stdout)?)?;
            assert_eq!(denied["status"], "denied");
            assert_eq!(fs::read_to_string(&file)?, conflicting);
            fs::write(&file, original)?;
            Ok(2)
        }
        "inspect-planner" => {
            let small = receipt(&run(
                "lekalo --no-cache --json context planner.focus_task --budget 100",
                0,
                Stream::Stdout,
            )?)?;
            schema(
                schemas,
                "context-capsule.schema.v0.2.16.json",
                &small["context"],
            )?;
            assert_eq!(small["context"]["budget"]["fits"], false);
            assert!(!small["context"]["manifest"]["excluded"]
                .as_array()
                .unwrap()
                .is_empty());
            let refused = receipt(&run(
                "lekalo --no-cache --json inspect planner.nonexistent",
                1,
                Stream::Stderr,
            )?)?;
            assert_eq!(refused["status"], "invalid");
            assert!(refused["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"].as_str().unwrap().contains("unknown")));
            Ok(2)
        }
        "read-minimal" => {
            fs::write(cwd.join("lekalo/project.yaml"), "{ malformed")?;
            let before = replay.inventory(cwd, logical)?;
            let invalid = receipt(&run(&row.commands[0].line, 1, Stream::Stderr)?)?;
            assert_eq!(invalid["status"], "invalid");
            assert!(invalid["reasonCodes"]
                .as_array()
                .unwrap()
                .contains(&json!("loader.json-parse")));
            assert!(replay.inventory(cwd, logical)? == before);
            Ok(1)
        }
        "contract-planner" => {
            let file = cwd.join("src/focus.ts");
            fs::write(
                &file,
                fs::read_to_string(&file)? + "\n// controlled docs drift\n",
            )?;
            let invalid = receipt(&run(&row.commands.last().unwrap().line, 1, Stream::Stderr)?)?;
            assert_eq!(invalid["status"], "invalid");
            assert!(invalid["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| {
                    let detail = row["data"]["detail"].as_str().unwrap_or_default();
                    row["id"] == "contracted.binding-drift"
                        && row["symbol"] == "planner.focus_task"
                        && (detail.contains("fingerprint") || detail.contains("content"))
                }));
            Ok(1)
        }
        _ => Ok(0),
    }
}

fn check_step(replay: &Replay, cwd: &Path, step: &Step, schemas: &Contracts) -> Result<Vec<u8>> {
    let output = replay.run(cwd, &step.line, step.exit, step.stream)?;
    check(&step.check, &output, cwd, schemas)?;
    Ok(output)
}

pub fn verify(run: Option<&str>) -> Result<Value> {
    let (registry, mut verified) = Registry::load()?;
    let Some(lane) = run else {
        return Ok(json!({
            "ok": true, "gate": "docs-examples", "mode": "static", "examples": registry.examples.len(),
            "setup": registry.setup_count(), "controls": verified,
        }));
    };
    let mut replay = Replay::new()?;
    let schemas = schemas()?;
    let original = replay.sources()?;
    let mut commands = 0;
    let mut examples = 0;
    for row in registry.examples.iter().filter(|row| row.lane == lane) {
        let cwd = replay.workspace(row)?;
        let logical = Path::new(if row.fixture == "repository" {
            ""
        } else {
            &row.fixture
        });
        let before = replay.inventory(&cwd, logical)?;
        for step in &row.commands {
            let output = check_step(&replay, &cwd, step, &schemas)?;
            commands += 1;
            if step.line.starts_with("lekalo ") && !row.write {
                assert_eq!(
                    replay.run(&cwd, &step.line, 0, Stream::Stdout)?,
                    output,
                    "non-deterministic read-only output"
                );
                verified += 1;
            }
        }
        let after = replay.inventory(&cwd, logical)?;
        for (path, digest) in &before {
            assert_eq!(
                after.get(path),
                Some(digest),
                "tracked fixture input changed: {}",
                path.display()
            );
        }
        if !row.write {
            assert!(after == before, "unexpected fixture source write");
            if row.fixture != "repository" {
                assert!(!cwd.join(".lekalo").exists(), "read-only runtime write");
            }
        }
        verified += controls(&replay, row, &cwd, logical, &schemas)?;
        println!("ok - docs {}", row.id);
        examples += 1;
    }
    assert!(examples > 0, "empty required lane");
    assert!(
        replay.sources()? == original,
        "repository source preservation failed"
    );
    Ok(
        json!({"ok": true, "gate": "docs-examples", "lane": lane, "examples": examples,
        "commands": commands, "controls": verified, "sourcePreserved": true}),
    )
}
