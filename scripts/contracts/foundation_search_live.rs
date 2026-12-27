#[path = "search_live_index.rs"]
mod index;
#[path = "search_live_producers.rs"]
mod producers;
#[path = "search_live_queries.rs"]
mod queries;

use crate::{foundation_format::copy_fixture, schema_names_at};
use lekalo_contract_gates::{
    capture_for, checkout_binary, physical_project_path, Contracts, Result,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;
use std::{env, fs, io};

const FIXTURE: &str = "tests/fixtures/search/planner";
const INPUTS: &str = "evidence/search-inputs.json";
const SCHEMA: &str = "search-result";
const CAPTURE_LIMIT: u64 = 16 * 1024 * 1024;

struct Response(Output);

impl Response {
    fn code(&self) -> Option<i32> {
        self.0.status.code()
    }

    fn json(&self) -> Result<Value> {
        let stdout = std::str::from_utf8(&self.0.stdout)?;
        let active = if stdout.trim().is_empty() {
            &self.0.stderr
        } else {
            &self.0.stdout
        };
        Ok(serde_json::from_slice(active)?)
    }
}

struct Gate {
    project: PathBuf,
    binary: PathBuf,
    schemas: Contracts,
    checks: usize,
    live_schemas: usize,
}

impl Gate {
    fn check(&mut self, name: &str, condition: bool) -> Result<()> {
        if !condition {
            return Err(json!({"ok":false,"reason":name}).to_string().into());
        }
        self.checks += 1;
        Ok(())
    }

    fn execute(&mut self, project: &Path, args: &[&str], timeout: Duration) -> Result<Response> {
        let mut command = Command::new(&self.binary);
        command
            .current_dir(project)
            .args(args)
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap_or_default());
        #[cfg(windows)]
        command.env("SystemRoot", env::var_os("SystemRoot").unwrap_or_default());
        let response = Response(capture_for(&mut command, CAPTURE_LIMIT, timeout)?);
        if response.code() == Some(0) && args.iter().any(|arg| matches!(*arg, "find" | "search")) {
            let mut payload = response.json()?;
            if payload["status"] != "valid" {
                return Err("search result returned a nonvalid envelope".into());
            }
            let object = payload
                .as_object_mut()
                .ok_or("search result is not an object")?;
            for name in ["status", "diagnostics", "reasonCodes"] {
                object.shift_remove(name);
            }
            self.schemas.validate(SCHEMA, &payload)?;
            self.live_schemas += 1;
        }
        Ok(response)
    }

    fn run(&mut self, args: &[&str]) -> Result<Response> {
        self.execute(&self.project.clone(), args, Duration::from_secs(120))
    }

    fn query(&mut self, args: &[&str], inputs: bool) -> Result<Response> {
        let inputs = if inputs {
            &["--inputs", INPUTS][..]
        } else {
            &[][..]
        };
        self.run(&[&["--json"][..], args, &["--project", "."], inputs].concat())
    }
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn cards(result: &Value) -> impl Iterator<Item = &Value> {
    rows(&result["items"]).iter().map(|item| &item["card"])
}

fn keys(result: &Value) -> Result<Vec<&str>> {
    cards(result)
        .map(|card| {
            card["key"]
                .as_str()
                .ok_or_else(|| "search card key is missing".into())
        })
        .collect()
}

fn contains(keys: &[&str], expected: &[&str]) -> bool {
    expected.iter().all(|key| keys.contains(key))
}

fn reason(result: &Value, rule: &str) -> bool {
    rows(&result["reasonCodes"])
        .iter()
        .any(|cell| *cell == rule)
}

fn fresh_project(fixture: &Path, prefix: &str) -> Result<(tempfile::TempDir, PathBuf)> {
    let temp = tempfile::Builder::new().prefix(prefix).tempdir()?;
    let path = physical_project_path(temp.path())?;
    copy_fixture(fixture, &path)?;
    match fs::remove_dir_all(path.join(".lekalo")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok((temp, path))
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let binary = checkout_binary()?;
    if !binary.is_file() {
        return Err("binary-missing: build the debug CLI for search admission checks".into());
    }
    let fixture = root.join(FIXTURE);
    if !fixture.join(INPUTS).is_file() {
        return Err("inputs-missing: search evidence fixture".into());
    }
    let (_temp, project) = fresh_project(&fixture, "lekalo-search-cli-")?;
    let schemas = schema_names_at(root, &[(SCHEMA, "search-result.schema.v0.8.0.json")])?;
    let mut gate = Gate {
        project,
        binary,
        schemas,
        checks: 0,
        live_schemas: 0,
    };
    queries::verify(&mut gate)?;
    index::verify(&mut gate)?;
    producers::verify(&mut gate, &fixture)?;
    let scale = index::scale(&mut gate, &fixture)?;
    Ok(
        json!({"ok":true, "checks":gate.checks, "liveSchemas":gate.live_schemas, "project":"disposable temp copy", "scale":scale}),
    )
}
