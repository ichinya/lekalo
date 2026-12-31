//! Public Metrics Export schema checks and live-recorder qualification.
#[path = "metrics_export_gate/lifecycle.rs"]
mod lifecycle;
#[path = "metrics_export_gate/live.rs"]
mod live;

use lekalo_core::digest::sha256_hex;
use lekalo_core::privacy::canonical;
use serde::Deserialize;
use serde_json::{json, value::RawValue, Value};
use std::collections::BTreeMap;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};
use std::time::Duration;
use std::{env, fs, thread};
use wait_timeout::ChildExt;

const FAMILIES: &[&str] = &[
    "evaluation-export-input",
    "metrics-aggregation-definition",
    "public-metrics",
    "metrics-export-manifest",
    "metrics-export-preview",
];
const FIXTURES: &str = "tests/fixtures/metrics-export";
const PENDING: &str = "metrics-export-preview";
const PAYLOAD: &str = "public-metrics";
const MANIFEST: &str = "metrics-export-manifest";
const SELECTION: &str = "evaluation-export-input";
const RECIPE: &str = "metrics-aggregation-definition";
const STORE: &str = ".lekalo/history/store.sqlite";
const UNSAFE_INPUT: &str = "consumer-private-canary";
const OUTPUT_LIMIT: u64 = 2 * 1024 * 1024;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn sha(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{}", sha256_hex(bytes.as_ref()))
}

fn canonical_line(value: &Value) -> String {
    canonical(value) + "\n"
}

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

#[derive(Default)]
struct Options {
    family: Option<String>,
    write_goldens: bool,
}

impl Options {
    fn parse() -> Result<Self> {
        let mut options = Self::default();
        let mut args = env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--write-goldens" => options.write_goldens = true,
                "--family" if options.family.is_none() => {
                    let family = args.next().ok_or("Missing metrics export family")?;
                    if !FAMILIES.contains(&family.as_str()) {
                        return Err(format!("Unknown metrics export family: {family}").into());
                    }
                    options.family = Some(family);
                }
                _ => return Err(format!("Unknown or repeated metrics export option: {arg}").into()),
            }
        }
        Ok(options)
    }
}

#[derive(Deserialize)]
struct Registry<'a> {
    #[serde(borrow)]
    entries: Vec<&'a RawValue>,
}

fn compact_entry(value: &RawValue) -> String {
    let mut compact = String::new();
    let mut quoted = false;
    let mut backslash = false;
    for ch in value.get().chars() {
        if quoted || !ch.is_ascii_whitespace() {
            compact.push(ch);
        }
        if ch == '"' && !backslash {
            quoted = !quoted;
        }
        backslash = quoted && ch == '\\' && !backslash;
    }
    compact
}

fn registry(root: &Path) -> Result<()> {
    let baseline = read_json(&root.join(FIXTURES).join("registry-baseline.json"))?;
    let bytes = fs::read(root.join("contracts/diagnostic-registry.v0.6.4.json"))?;
    let registry: Registry<'_> = serde_json::from_slice(&bytes)?;
    let mut predecessor = Vec::new();
    for entry in &registry.entries {
        let fields: Value = serde_json::from_str(entry.get())?;
        let id = fields["id"]
            .as_str()
            .ok_or("Metrics predecessor diagnostic has no ID")?;
        if !id.starts_with("metrics-export.") && !id.starts_with("evaluation.") {
            predecessor.push(compact_entry(entry));
        }
    }
    assert_eq!(registry.entries.len(), predecessor.len() + 6 + 8);
    assert_eq!(json!(predecessor.len()), baseline["entries"]);
    assert_eq!(
        json!(sha(format!("[{}]", predecessor.join(",")))),
        baseline["digest"]
    );
    Ok(())
}

fn absolute_project(path: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(drive) = path
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\"))
        .filter(|path| path.as_bytes().get(1) == Some(&b':'))
    {
        return Ok(PathBuf::from(drive));
    }
    Ok(path)
}

fn bounded_read(read: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = vec![];
    read.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > OUTPUT_LIMIT {
        return Err(io::Error::other("Metrics CLI output exceeded its limit"));
    }
    Ok(bytes)
}

struct Suite {
    options: Options,
    root: PathBuf,
    project: PathBuf,
    binary: PathBuf,
    schemas: BTreeMap<&'static str, jsonschema::Validator>,
    definition: Value,
    selection: Value,
    observation: Value,
    _work: tempfile::TempDir,
}

impl Suite {
    fn new(options: Options) -> Result<Self> {
        let root = env::current_dir()?;
        let debug_cli = root
            .join("target/debug")
            .join(format!("lekalo{}", env::consts::EXE_SUFFIX));
        let binary = if env::var("LEKALO_CI_RUNTIME").as_deref() == Ok("required") {
            debug_cli
        } else {
            env::var_os("LEKALO_BIN").map_or(debug_cli, PathBuf::from)
        };
        let binary = std::path::absolute(binary)?;
        if !binary.is_file() {
            return Err(format!(
                "Build the checkout CLI before the metrics gate: {}",
                binary.display()
            )
            .into());
        }
        registry(&root)?;
        let mut schemas = BTreeMap::new();
        for (family, version) in FAMILIES
            .iter()
            .map(|name| (*name, "0.6.4"))
            .chain([("run-record", "0.4.0"), ("run-assertions", "0.4.0")])
        {
            let schema =
                read_json(&root.join(format!("contracts/{family}.schema.v{version}.json")))?;
            schemas.insert(family, jsonschema::validator_for(&schema)?);
        }
        let definition =
            read_json(&root.join("contracts/metrics-aggregation-definition.v0.6.4.json"))?;
        let selection = read_json(
            &root
                .join(FIXTURES)
                .join("goldens/evaluation-export-input.json"),
        )?;
        let mut observation =
            read_json(&root.join("tests/fixtures/run-history/valid/observation.json"))?;
        observation["provenance"] =
            read_json(&root.join("tests/fixtures/run-history/valid/greenfield.json"))?
                ["provenance"]
                .clone();
        let work = tempfile::Builder::new()
            .prefix("lekalo-metrics-export-")
            .tempdir()?;
        let project = absolute_project(work.path())?;
        let suite = Self {
            options,
            root,
            project,
            binary,
            schemas,
            definition,
            selection,
            observation,
            _work: work,
        };
        suite.golden(RECIPE, "", &suite.definition)?;
        suite.golden(SELECTION, "", &suite.selection)?;
        for family in FAMILIES {
            let mut golden = read_json(&suite.golden_path(family, ""))?;
            golden["prompt"] = json!("forbidden");
            suite.reject(family, &golden);
        }
        Ok(suite)
    }

    fn write(&self, path: &str, data: &Value) -> Result<()> {
        Ok(fs::write(
            self.project.join(path),
            serde_json::to_vec(data)?,
        )?)
    }

    fn golden_path(&self, family: &str, suffix: &str) -> PathBuf {
        self.root
            .join(FIXTURES)
            .join(format!("goldens/{family}{suffix}.json"))
    }

    fn golden(&self, family: &str, suffix: &str, actual: &Value) -> Result<Value> {
        let path = self.golden_path(family, suffix);
        if self.options.write_goldens {
            fs::write(&path, canonical_line(actual))?;
        }
        let bytes = fs::read(&path)?;
        let expected = serde_json::from_slice(&bytes)?;
        self.valid(family, &expected)?;
        assert_eq!(
            bytes,
            canonical_line(&expected).as_bytes(),
            "golden {}",
            path.display()
        );
        Ok(expected)
    }

    fn valid(&self, family: &str, value: &Value) -> Result<()> {
        self.schemas[family]
            .validate(value)
            .map_err(|error| format!("{family}: {error}").into())
    }

    fn reject(&self, family: &str, value: &Value) {
        assert!(
            !self.schemas[family].is_valid(value),
            "invalid {family} passed: {value}"
        );
    }

    fn execute(&self, args: &[&str], input: Option<&Value>, expected: i32) -> Result<Output> {
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default());
        #[cfg(windows)]
        command.env("SystemRoot", env::var_os("SystemRoot").unwrap_or_default());
        if let Some(input) = input {
            let mut file = tempfile::tempfile()?;
            serde_json::to_writer(&mut file, input)?;
            file.rewind()?;
            command.stdin(file);
        } else {
            command.stdin(Stdio::null());
        }
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let stdout = thread::spawn(move || bounded_read(stdout));
        let stderr = thread::spawn(move || bounded_read(stderr));
        let status = match child.wait_timeout(Duration::from_secs(20))? {
            Some(status) => status,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Metrics CLI timed out: {}", args.join(" ")).into());
            }
        };
        let stdout = stdout
            .join()
            .map_err(|_| "metrics stdout reader panicked")??;
        let stderr = stderr
            .join()
            .map_err(|_| "metrics stderr reader panicked")??;
        assert_eq!(
            status.code(),
            Some(expected),
            "{}: {} {}",
            args.join(" "),
            String::from_utf8_lossy(&stdout),
            String::from_utf8_lossy(&stderr)
        );
        if expected != 0 {
            assert!(!String::from_utf8_lossy(&stdout).contains(UNSAFE_INPUT));
            assert!(!String::from_utf8_lossy(&stderr).contains(UNSAFE_INPUT));
        } else {
            assert!(
                stderr.is_empty(),
                "{}: {}",
                args.join(" "),
                String::from_utf8_lossy(&stderr)
            );
        }
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    fn invoke(&self, args: &[&str], input: Option<&Value>, expected: i32) -> Result<Output> {
        let mut cli = vec!["--json"];
        cli.extend_from_slice(args);
        cli.extend_from_slice(&["--project", "."]);
        self.execute(&cli, input, expected)
    }

    fn call(&self, args: &[&str]) -> Result<Value> {
        Ok(serde_json::from_slice(&self.invoke(args, None, 0)?.stdout)?)
    }

    fn metrics(&self, path: &str, scope: &str, extra: &[&str], expected: i32) -> Result<Output> {
        let mut args = vec!["metrics", "export", "--evaluation", path, "--scope", scope];
        args.extend_from_slice(extra);
        self.invoke(&args, None, expected)
    }

    fn export(&self, path: &str, scope: &str, extra: &[&str]) -> Result<Value> {
        Ok(serde_json::from_slice(
            &self.metrics(path, scope, extra, 0)?.stdout,
        )?)
    }

    fn scope(&self) -> Result<String> {
        self.call(&["history", "scope", "create"])?["result"]["tenantScopeId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Missing tenant scope ID".into())
    }

    fn record(&self, scope: &str, observation: &Value) -> Result<()> {
        let output = self.invoke(
            &["history", "record", "--input", "-", "--scope", scope],
            Some(observation),
            0,
        )?;
        let _: Value = serde_json::from_slice(&output.stdout)?;
        Ok(())
    }

    fn evaluates(&self, trials: &[Value]) -> Value {
        let mut input = self.selection.clone();
        input["trials"] = json!(trials);
        input
    }
}

fn run() -> Result<()> {
    let suite = Suite::new(Options::parse()?)?;
    live::verify(&suite)?;
    if suite
        .options
        .family
        .as_deref()
        .is_none_or(|family| family == MANIFEST)
    {
        lifecycle::verify(&suite)?;
    }
    println!(
        "{}",
        json!({
            "ok": true, "family": suite.options.family.as_deref().unwrap_or("all"),
            "families": FAMILIES, "live": true, "registryBaseline": 500, "registryEntries": 508,
        })
    );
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
