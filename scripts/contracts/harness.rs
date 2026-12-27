//! Contract assertions against a provisioned CLI and an independent schema engine.
use boon::{Compiler, Draft, SchemaIndex, Schemas, UrlLoader};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, fs, thread};
use tempfile::TempDir;
use wait_timeout::ChildExt;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Offline;

impl UrlLoader for Offline {
    fn load(&self, url: &str) -> Result<Value> {
        Err(format!("Contract schema resource was not registered: {url}").into())
    }
}

pub struct Contracts {
    schemas: Schemas,
    indices: BTreeMap<String, SchemaIndex>,
}

impl Contracts {
    fn load(root: &Path, names: &[&str]) -> Result<Self> {
        let mut compiler = Compiler::new();
        compiler.set_default_draft(Draft::V2020_12);
        compiler.enable_format_assertions();
        compiler.use_loader(Box::new(Offline));
        let mut schemas = Schemas::new();
        let mut sources = Vec::new();
        for name in names {
            let file = if *name == "legacy-model" {
                "model.schema.v0.2.16.json".into()
            } else {
                format!("{name}.schema.v0.8.0.json")
            };
            let schema: Value =
                serde_json::from_slice(&fs::read(root.join("contracts").join(&file))?)?;
            let uri = schema["$id"]
                .as_str()
                .ok_or_else(|| format!("{file}: missing schema ID"))?
                .to_owned();
            compiler.add_resource(&uri, schema)?;
            sources.push((name.to_string(), uri));
        }
        let mut indices = BTreeMap::new();
        for (name, uri) in sources {
            let index = compiler
                .compile(&uri, &mut schemas)
                .map_err(|error| format!("{name}: {error:#}"))?;
            indices.insert(name, index);
        }
        Ok(Self { schemas, indices })
    }

    pub fn validate(&self, name: &str, doc: &Value) -> Result<()> {
        let index = self
            .indices
            .get(name)
            .ok_or_else(|| format!("Unknown contract: {name}"))?;
        self.schemas
            .validate(doc, *index)
            .map_err(|error| format!("{name}: {error:#}").into())
    }

    pub fn rejects(&self, name: &str, doc: &Value) {
        let index = self.indices.get(name).expect("configured contract");
        assert!(
            self.schemas.validate(doc, *index).is_err(),
            "{name}: accepted invalid value"
        );
    }
}

pub struct Project {
    home: TempDir,
    binary: PathBuf,
    pub contracts: Contracts,
    pub calls: usize,
    no_cache: bool,
}

fn copy_source(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == ".lekalo" {
            continue;
        }
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir(&dest)?;
            copy_source(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

fn capture_pipe(reader: impl Read) -> io::Result<Vec<u8>> {
    const LIMIT: u64 = 1024 * 1024;
    let mut buffer = Vec::new();
    reader.take(LIMIT + 1).read_to_end(&mut buffer)?;
    if buffer.len() as u64 > LIMIT {
        return Err(io::Error::other("CLI output exceeded 1 MiB"));
    }
    Ok(buffer)
}

impl Project {
    pub fn field_vertical(names: &[&str], no_cache: bool) -> Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("repository root");
        let binary = match env::var_os("LEKALO_BIN") {
            Some(binary) => std::path::absolute(binary)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        if !binary.is_file() {
            return Err(format!("Build the checkout CLI first: {}", binary.display()).into());
        }
        let home = tempfile::tempdir()?;
        copy_source(
            &root.join("tests/fixtures/change/field-vertical"),
            home.path(),
        )?;
        Ok(Self {
            home,
            binary,
            contracts: Contracts::load(root, names)?,
            calls: 0,
            no_cache,
        })
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    pub fn read(&self, path: &str) -> io::Result<String> {
        fs::read_to_string(self.path(path))
    }

    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) -> io::Result<()> {
        fs::write(self.path(path), content)
    }

    pub fn write_json(&self, path: &str, doc: &Value) -> Result<()> {
        self.write(path, serde_json::to_vec(doc)?)?;
        Ok(())
    }

    pub fn promote_with_crlf(&self, paths: &[&str]) -> Result<()> {
        for path in paths {
            let source = self.read(path)?.replace("0.2.16", "0.8.0");
            self.write(path, source.replace("\r\n", "\n").replace('\n', "\r\n"))?;
        }
        Ok(())
    }

    pub fn run(&mut self, args: &[&str], expected: i32) -> Result<Value> {
        self.calls += 1;
        let mut command = Command::new(&self.binary);
        command.args(args).args(["--project", "."]);
        if self.no_cache {
            command.arg("--no-cache");
        }
        command
            .arg("--json")
            .current_dir(self.home.path())
            .env("LEKALO_PROJECT", "");
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (status, stdout, stderr) = thread::scope(|scope| {
            let stdout = scope.spawn(|| capture_pipe(stdout));
            let stderr = scope.spawn(|| capture_pipe(stderr));
            let status = child.wait_timeout(Duration::from_secs(30));
            if !matches!(status, Ok(Some(_))) {
                let _ = child.kill();
                let _ = child.wait();
            }
            (
                status,
                stdout.join().expect("CLI stdout reader"),
                stderr.join().expect("CLI stderr reader"),
            )
        });
        let status = status?.ok_or_else(|| format!("CLI timed out: {}", args.join(" ")))?;
        let stdout = stdout?;
        let stderr = stderr?;
        let primary = if stdout.iter().all(u8::is_ascii_whitespace) {
            &stderr
        } else {
            &stdout
        };
        if status.code() != Some(expected) {
            let diagnostic = if stderr.is_empty() { &stdout } else { &stderr };
            return Err(format!(
                "CLI {} returned {status}, expected {expected}\n{}",
                args.join(" "),
                String::from_utf8_lossy(diagnostic)
            )
            .into());
        }
        let doc = serde_json::from_slice::<Value>(primary).map_err(|error| {
            format!(
                "CLI {} returned invalid JSON: {error}\n{}",
                args.join(" "),
                String::from_utf8_lossy(primary)
            )
        })?;
        if expected == 0 && args.first() == Some(&"change") {
            let schema = if doc["schemaVersion"]
                .as_str()
                .is_some_and(|version| version.contains("change-plan"))
            {
                "change-plan"
            } else {
                "change-receipt"
            };
            self.contracts.validate(schema, &doc)?;
        }
        Ok(doc)
    }

    pub fn request(&mut self, operations: Value, flags: &[&str], expected: i32) -> Result<Value> {
        let doc =
            json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations});
        self.contracts.validate("change-request", &doc)?;
        self.write_json("request.json", &doc)?;
        let mut args = vec!["change", "request", "--request", "request.json"];
        args.extend_from_slice(flags);
        self.run(&args, expected)
    }

    pub fn breaking_policy(&self) -> Result<()> {
        self.write_json(
            "policy.json",
            &json!({
                "schemaVersion": "lekalo/change-policy/v0.8.0",
                "identity": "dev.lekalo.change-policy@0.8.0",
                "allowBreakingClasses": ["data-loss-risk", "source-breaking"],
                "evidence": {"migrationPlanDigest": format!("sha256:{}", "a".repeat(64))}
            }),
        )
    }
}

pub fn definition<'a>(document: &'a Value, id: &str) -> &'a Value {
    document["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|definition| definition["id"] == id)
        .expect("expected definition")
}

pub fn has_change(plan: &Value, kind: &str) -> bool {
    plan["semanticDiff"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|change| change["kind"] == kind)
}
