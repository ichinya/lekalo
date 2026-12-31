//! Offline wire validation and bounded CLI replay shared by the contract gates.
pub mod diagnostic_registry;
pub mod managed_fixture;
pub mod task_links_revision;
pub mod unique_json;
#[path = "../ci/workflow.rs"]
pub mod workflow;

use boon::{Compiler, Draft, SchemaIndex, Schemas, UrlLoader};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use std::{env, fs, thread};
use wait_timeout::ChildExt;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root")
}

pub fn read_json(path: &str) -> Result<Value> {
    read_json_at(repository(), path)
}

pub fn read_json_at(root: &Path, path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join(path))?)?)
}

pub fn sha256(bytes: impl AsRef<[u8]>) -> String {
    let mut digest = String::with_capacity(71);
    digest.push_str("sha256:");
    for byte in Sha256::digest(bytes) {
        write!(digest, "{byte:02x}").expect("write to string");
    }
    digest
}

pub fn checkout_binary() -> Result<PathBuf> {
    Ok(match env::var_os("LEKALO_BIN") {
        Some(binary) => std::path::absolute(binary)?,
        None => repository()
            .join("target/debug")
            .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
    })
}

pub fn physical_project_path(path: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        // Resolve 8.3 temporary-directory aliases and use ordinary drive spelling.
        if let Some(drive_path) = path
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
            .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        {
            return Ok(PathBuf::from(drive_path));
        }
    }
    Ok(path)
}

pub struct SchemaResource<'a> {
    pub name: &'a str,
    pub uri: String,
    pub fragment: &'a str,
    pub document: Value,
}

impl<'a> SchemaResource<'a> {
    pub fn read(root: &Path, name: &'a str, file: &str, alias: Option<String>) -> Result<Self> {
        let document: Value =
            serde_json::from_slice(&fs::read(root.join("contracts").join(file))?)?;
        let uri = match alias {
            Some(uri) => uri,
            None => document["$id"]
                .as_str()
                .ok_or_else(|| format!("{file}: missing schema ID"))?
                .to_owned(),
        };
        Ok(Self {
            name,
            uri,
            fragment: "",
            document,
        })
    }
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
    pub fn compile(resources: Vec<SchemaResource<'_>>) -> Result<Self> {
        let mut compiler = Compiler::new();
        compiler.set_default_draft(Draft::V2020_12);
        compiler.enable_format_assertions();
        compiler.use_loader(Box::new(Offline));
        let mut schemas = Schemas::new();
        let mut sources = Vec::new();
        for resource in resources {
            compiler.add_resource(&resource.uri, resource.document)?;
            sources.push((resource.name, resource.uri + resource.fragment));
        }
        let mut indices = BTreeMap::new();
        for (name, uri) in sources {
            let index = compiler
                .compile(&uri, &mut schemas)
                .map_err(|error| format!("{name}: {error:#}"))?;
            indices.insert(name.to_owned(), index);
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

pub fn capture(command: &mut Command, limit: u64) -> Result<Output> {
    capture_for(command, limit, Duration::from_secs(30))
}

pub fn capture_for(command: &mut Command, limit: u64, timeout: Duration) -> Result<Output> {
    capture_stdio(command, Stdio::null(), None, limit, timeout)
}

pub fn capture_with_input(
    command: &mut Command,
    input: &[u8],
    limit: u64,
    timeout: Duration,
) -> Result<Output> {
    let mut file = tempfile::tempfile()?;
    file.write_all(input)?;
    file.rewind()?;
    capture_stdio(command, Stdio::from(file), None, limit, timeout)
}

pub fn capture_with_pipe(
    command: &mut Command,
    input: &[u8],
    limit: u64,
    timeout: Duration,
) -> Result<Output> {
    capture_stdio(command, Stdio::piped(), Some(input), limit, timeout)
}

fn capture_stdio(
    command: &mut Command,
    stdin: Stdio,
    input: Option<&[u8]>,
    limit: u64,
    timeout: Duration,
) -> Result<Output> {
    let mut child = command
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (status, stdout, stderr, written) = thread::scope(|scope| {
        let stdout = scope.spawn(|| capture_pipe(stdout, limit));
        let stderr = scope.spawn(|| capture_pipe(stderr, limit));
        let input = input.map(|bytes| {
            let mut pipe = child.stdin.take().expect("CLI stdin writer");
            scope.spawn(move || pipe.write_all(bytes))
        });
        let status = child.wait_timeout(timeout);
        if !matches!(status, Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        (
            status,
            stdout.join().expect("CLI stdout reader"),
            stderr.join().expect("CLI stderr reader"),
            input.map(|writer| writer.join().expect("CLI stdin writer")),
        )
    });
    let status = status?.ok_or_else(|| format!("CLI timed out: {command:?}"))?;
    if let Some(written) = written {
        written?;
    }
    Ok(Output {
        status,
        stdout: stdout?,
        stderr: stderr?,
    })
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

/// Replace known regex lookaheads with equivalent positive and negative
/// schema predicates for engines that do not support lookaround.
pub fn separate_pattern_assertions(schema: &mut Value, rules: &[(&str, &str, &str)]) {
    match schema {
        Value::Object(object) => {
            if let Some((_, positive, excluded)) = rules.iter().find(|(original, _, _)| {
                object.get("pattern").and_then(Value::as_str) == Some(*original)
            }) {
                object.insert("pattern".into(), serde_json::json!(positive));
                let negative = serde_json::json!({"pattern": excluded});
                assert!(object.insert("not".into(), negative).is_none());
            }
            for value in object.values_mut() {
                separate_pattern_assertions(value, rules);
            }
        }
        Value::Array(values) => {
            for value in values {
                separate_pattern_assertions(value, rules);
            }
        }
        _ => {}
    }
}
