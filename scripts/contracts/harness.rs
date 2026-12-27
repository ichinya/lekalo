//! Contract assertions against a provisioned CLI and an independent schema engine.
use boon::{Compiler, Draft, SchemaIndex, Schemas, UrlLoader};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::{env, fs, thread};
use tempfile::TempDir;
use wait_timeout::ChildExt;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub const FIELD_VERTICAL: &str = "tests/fixtures/change/field-vertical";

pub fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
}

pub fn read_json(path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(repository().join(path))?)?)
}

pub fn sha256(bytes: impl AsRef<[u8]>) -> String {
    let mut digest = String::with_capacity(71);
    digest.push_str("sha256:");
    for byte in Sha256::digest(bytes) {
        write!(digest, "{byte:02x}").expect("write to string");
    }
    digest
}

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
    pub fn load(root: &Path, names: &[&str]) -> Result<Self> {
        let mut compiler = Compiler::new();
        compiler.set_default_draft(Draft::V2020_12);
        compiler.enable_format_assertions();
        compiler.use_loader(Box::new(Offline));
        let mut schemas = Schemas::new();
        let mut sources = Vec::new();
        for name in names {
            let (file, fragment) = match *name {
                "legacy-model" => ("model.schema.v0.2.16.json".into(), ""),
                "legacy-diagnostic" => ("diagnostic.schema.v0.2.16.json".into(), ""),
                "effect" => ("effect-graph.schema.v0.8.0.json".into(), "#/$defs/effect"),
                name if crate::ownership_contracts::FAMILIES.contains(&name) => {
                    (format!("{name}.schema.v1.0.0.json"), "")
                }
                _ => (format!("{name}.schema.v0.8.0.json"), ""),
            };
            let mut schema: Value =
                serde_json::from_slice(&fs::read(root.join("contracts").join(&file))?)?;
            if crate::ownership_contracts::FAMILIES.contains(name) {
                crate::ownership_contracts::portable_patterns(&mut schema);
            }
            let uri = if *name == "legacy-diagnostic" {
                format!("https://dev.lekalo/{file}")
            } else {
                schema["$id"]
                    .as_str()
                    .ok_or_else(|| format!("{file}: missing schema ID"))?
                    .to_owned()
            };
            compiler.add_resource(&uri, schema)?;
            sources.push((name.to_string(), uri + fragment));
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

    pub fn rejection_details(&self, name: &str, doc: &Value) -> Result<Value> {
        let index = self.indices.get(name).expect("configured contract");
        let error = self
            .schemas
            .validate(doc, *index)
            .expect_err("invalid contract document");
        Ok(serde_json::to_value(error.basic_output())?)
    }
}

pub struct Project {
    home: TempDir,
    binary: PathBuf,
    pub contracts: Contracts,
    pub calls: usize,
    no_cache: bool,
}

pub fn copy_source(from: &Path, to: &Path) -> io::Result<()> {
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

pub fn snapshot_files(path: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    fn collect(root: &Path, path: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
        for entry in path.read_dir()? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                collect(root, &path, files)?;
            } else {
                files.insert(path.strip_prefix(root)?.to_owned(), fs::read(&path)?);
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    collect(path, path, &mut files)?;
    Ok(files)
}

fn capture_pipe(reader: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    reader.take(limit + 1).read_to_end(&mut buffer)?;
    if buffer.len() as u64 > limit {
        return Err(io::Error::other(format!(
            "CLI output exceeded {limit} bytes"
        )));
    }
    Ok(buffer)
}

impl Project {
    pub fn field_vertical(names: &[&str], no_cache: bool) -> Result<Self> {
        Self::fixture(FIELD_VERTICAL, names, no_cache)
    }

    pub fn fixture(fixture: &str, names: &[&str], no_cache: bool) -> Result<Self> {
        Self::with_fixture(fixture, names, no_cache, tempfile::tempdir()?)
    }

    pub fn checkout_fixture(fixture: &str, names: &[&str], prefix: &str) -> Result<Self> {
        let target = repository().join("target");
        fs::create_dir_all(&target)?;
        Self::fixture_under(fixture, names, prefix, &target)
    }

    pub fn fixture_under(
        fixture: &str,
        names: &[&str],
        prefix: &str,
        parent: &Path,
    ) -> Result<Self> {
        let home = tempfile::Builder::new().prefix(prefix).tempdir_in(parent)?;
        Self::with_fixture(fixture, names, false, home)
    }

    fn with_fixture(fixture: &str, names: &[&str], no_cache: bool, home: TempDir) -> Result<Self> {
        let root = repository();
        let binary = match env::var_os("LEKALO_BIN") {
            Some(binary) => std::path::absolute(binary)?,
            None => root
                .join("target/debug")
                .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
        };
        if !binary.is_file() {
            return Err(format!("Build the checkout CLI first: {}", binary.display()).into());
        }
        copy_source(&root.join(fixture), home.path())?;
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

    pub fn copy_fixture(&self, source: &str, destination: &str) -> Result<()> {
        let destination = self.path(destination);
        fs::create_dir_all(&destination)?;
        copy_source(&repository().join(source), &destination)?;
        Ok(())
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
        self.promote(paths, true)
    }

    pub fn promote(&self, paths: &[&str], crlf: bool) -> Result<()> {
        for path in paths {
            let source = self.read(path)?.replace("0.2.16", "0.8.0");
            let source = if crlf {
                source.replace("\r\n", "\n").replace('\n', "\r\n")
            } else {
                source
            };
            self.write(path, source)?;
        }
        Ok(())
    }

    pub fn run(&mut self, args: &[&str], expected: i32) -> Result<Value> {
        self.run_at("", args, expected)
    }

    pub fn run_at(&mut self, path: &str, args: &[&str], expected: i32) -> Result<Value> {
        Ok(self.run_wire(path, args, expected)?.1)
    }

    pub fn run_wire(
        &mut self,
        path: &str,
        args: &[&str],
        expected: i32,
    ) -> Result<(String, Value)> {
        let marker = args
            .iter()
            .position(|arg| *arg == "--")
            .unwrap_or(args.len());
        let (command, trailing) = args.split_at(marker);
        let mut cli = command.to_vec();
        cli.extend(["--project", "."]);
        if self.no_cache {
            cli.push("--no-cache");
        }
        cli.push("--json");
        cli.extend_from_slice(trailing);
        let output = self.invoke(path, &cli)?;
        let primary = if output.stdout.iter().all(u8::is_ascii_whitespace) {
            &output.stderr
        } else {
            &output.stdout
        };
        check_status(&output, args, expected)?;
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
        Ok((String::from_utf8(primary.to_vec())?, doc))
    }

    pub fn invoke(&mut self, path: &str, args: &[&str]) -> Result<Output> {
        self.capture(&self.path(path), args, 1024 * 1024)
    }

    pub fn invoke_from_checkout(&mut self, args: &[&str]) -> Result<Output> {
        self.capture(repository(), args, 4 * 1024 * 1024)
    }

    fn capture(&mut self, cwd: &Path, args: &[&str], limit: u64) -> Result<Output> {
        self.calls += 1;
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .current_dir(cwd)
            .env_remove("LEKALO_PROJECT");
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (status, stdout, stderr) = thread::scope(|scope| {
            let stdout = scope.spawn(|| capture_pipe(stdout, limit));
            let stderr = scope.spawn(|| capture_pipe(stderr, limit));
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
        Ok(Output {
            status,
            stdout: stdout?,
            stderr: stderr?,
        })
    }

    pub fn request(&mut self, operations: Value, flags: &[&str], expected: i32) -> Result<Value> {
        let doc =
            json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations});
        self.contracts.validate("change-request", &doc)?;
        self.send_request(&doc, flags, expected)
    }

    pub fn send_request(&mut self, doc: &Value, flags: &[&str], expected: i32) -> Result<Value> {
        self.write_json("request.json", doc)?;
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

pub fn check_status(output: &Output, args: &[&str], expected: i32) -> Result<()> {
    if output.status.code() != Some(expected) {
        let diagnostic = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(format!(
            "CLI {} returned {}, expected {expected}\n{}",
            args.join(" "),
            output.status,
            String::from_utf8_lossy(diagnostic)
        )
        .into());
    }
    Ok(())
}

pub fn load_digests(project: &mut Project) -> Result<(Value, String, String)> {
    let (model_wire, model) = project.run_wire("", &["load"], 0)?;
    let (ir_wire, ir) = project.run_wire("", &["load", "--ir"], 0)?;
    // Hash only after the fixture's canonical JSON round-trips exactly.
    assert_eq!(model_wire.trim_end(), model.to_string());
    assert_eq!(ir_wire.trim_end(), ir.to_string());
    let ir_digest = sha256(ir["ir"].to_string());
    Ok((ir, sha256(model_wire.trim_end()), ir_digest))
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
