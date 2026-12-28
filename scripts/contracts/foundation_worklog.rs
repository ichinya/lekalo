//! Replay the public Worklog pilot through the installed CLI on a staged host.
mod admission;
mod contracts;
mod impact;
mod observations;
mod pilot;

use crate::foundation_format::copy_fixture;
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, sha256, unique_json, Result,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::time::Duration;
use std::{env, fs};

const FIXTURE: &str = "tests/fixtures/pilot/worklog-changelog";
const MODEL: &str = "tests/fixtures/pilot/worklog-changelog/model";
const PILOT: &str = "tests/fixtures/pilot/worklog-changelog/attachments/pilot.json";
const EVIDENCE: &str = "evidence/evidence.json";
const ORACLE: &str = "evidence/consumer-oracle.json";
const PUBLIC: &str = "public/changelog-entry.schema.json";
const EVIDENCE_SCHEMA: &str = "worklog-changelog-evidence.schema.v0.8.0.json";

pub(super) fn check(gate: &str) -> Result<Value> {
    let host = Host::new()?;
    match gate {
        "worklog-changelog-contracts" => contracts::verify(&host),
        "worklog-changelog-impact" => impact::verify(&host),
        "worklog-changelog-admission" => admission::verify(&host),
        _ => Err("unknown worklog gate".into()),
    }
}

pub(super) fn run_pilot(args: &[String]) -> ExitCode {
    pilot::command(args)
}

struct Host {
    root: PathBuf,
    binary: PathBuf,
    profiles: PathBuf,
}

fn path(p: &Path) -> Result<&str> {
    p.to_str().ok_or_else(|| "non-UTF-8 path".into())
}

fn read(p: &Path) -> Result<Value> {
    let text = fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    unique_json::parse(&text).map_err(|e| format!("{}: {e}", p.display()).into())
}

fn write(p: &Path, doc: &Value) -> Result<()> {
    Ok(fs::write(p, serde_json::to_vec(doc)?)?)
}

fn rows<'a>(doc: &'a Value, key: &str) -> Result<&'a [Value]> {
    doc[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing array {key}").into())
}

fn field<'a>(doc: &'a Value, key: &str) -> Result<&'a str> {
    doc[key]
        .as_str()
        .ok_or_else(|| format!("missing string {key}").into())
}

fn target<'a>(doc: &'a Value, name: &str) -> Result<&'a Value> {
    rows(doc, "targets")?
        .iter()
        .find(|r| r["target"] == name)
        .ok_or_else(|| format!("target-missing: {name}").into())
}

fn execute(cmd: &mut Command) -> Result<Output> {
    capture_for(cmd, 64 * 1024 * 1024, Duration::from_secs(120))
}

fn php() -> Result<String> {
    env::var("LEKALO_PHP")
        .unwrap_or_else(|_| "php".into())
        .split(';')
        .filter(|s| !s.is_empty())
        .find(|bin| execute(Command::new(bin).arg("-v")).is_ok_and(|o| o.status.success()))
        .map(str::to_owned)
        .ok_or_else(|| "php-missing".into())
}

fn php_json(bin: &str, cwd: &Path, script: &Path, args: &[&str]) -> Result<Value> {
    let out = execute(Command::new(bin).current_dir(cwd).arg(script).args(args))?;
    check_status(&out, &[path(script)?], 0)?;
    unique_json::parse(
        std::str::from_utf8(&out.stdout)?
            .trim()
            .lines()
            .last()
            .ok_or("native-lane-unparseable")?,
    )
}

impl Host {
    fn new() -> Result<Self> {
        let root = env::current_dir()?;
        let binary = checkout_binary()?;
        if !binary.is_file() {
            return Err(format!("binary-missing: {}", binary.display()).into());
        }
        let profiles = env::var_os("LEKALO_PILOT_PROFILES")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("adapters/pilots"));
        Ok(Self {
            root,
            binary,
            profiles: std::path::absolute(profiles)?,
        })
    }

    fn fixture(&self) -> PathBuf {
        self.root.join(FIXTURE)
    }

    fn cli(&self, cwd: &Path, profiles: &Path, args: &[&str]) -> Result<Output> {
        execute(
            Command::new(&self.binary)
                .current_dir(cwd)
                .env("LEKALO_PILOT_PROFILES", profiles)
                .args(["--json", "--no-cache"])
                .args(args),
        )
    }

    fn run(&self, args: &[&str]) -> Result<Value> {
        let out = self.cli(&self.root, &self.profiles, args)?;
        check_status(&out, args, 0)?;
        unique_json::parse(std::str::from_utf8(&out.stdout)?)
    }

    fn validate(&self) -> Result<Value> {
        let doc = self.run(&["pilot", "validate", PILOT, "--project", MODEL])?;
        if doc["pilot"]["status"] != "valid" {
            return Err("composition-invalid".into());
        }
        Ok(doc["pilot"].clone())
    }

    fn pins(&self) -> Result<(String, String)> {
        let model = self.run(&["load", "--project", MODEL])?;
        let ir = self.run(&["load", "--ir", "--project", MODEL])?;
        Ok((
            sha256(model.to_string()),
            sha256(ir.get("ir").ok_or("IR absent")?.to_string()),
        ))
    }

    fn scenarios(&self) -> Result<Vec<Value>> {
        let dir = format!("{FIXTURE}/scenarios");
        let mut docs = vec![];
        for name in crate::fixtures_at(&self.root, &dir)? {
            let id = name
                .strip_suffix(".scenario.json")
                .ok_or("unexpected scenario file")?;
            let doc = read(&self.root.join(&dir).join(&name))?;
            if doc["scenarioId"] != id {
                return Err(format!("scenario-id-drift: {name}").into());
            }
            docs.push(doc);
        }
        if docs.is_empty() {
            return Err("empty scenario corpus".into());
        }
        Ok(docs)
    }

    fn admit(&self, report: &Path, composition: &Path, profile: &str) -> Result<(i32, Value)> {
        let out = self.cli(
            &self.root,
            &self.profiles,
            &[
                "pilot",
                "admit",
                path(report)?,
                path(composition)?,
                "--profile",
                profile,
                "--project",
                MODEL,
            ],
        )?;
        receipt(&out)
    }
}

fn receipt(out: &Output) -> Result<(i32, Value)> {
    let code = out.status.code().ok_or("pilot admission interrupted")?;
    if !matches!(code, 0 | 4) {
        return Err(format!(
            "admission exit {code}: {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    let mut doc = unique_json::parse(std::str::from_utf8(&out.stdout)?)?;
    let result = if doc.get("pilot").is_some() {
        doc["pilot"].take()
    } else {
        doc["payload"]["pilot"].take()
    };
    if !result.is_object() {
        return Err("pilot receipt missing".into());
    }
    Ok((code, result))
}

fn check_pins(doc: &Value, pins: &(String, String)) -> Result<()> {
    if doc["modelRef"]["digest"] != pins.0 || doc["irRef"]["digest"] != pins.1 {
        return Err(format!("model/IR pin drift: {}", doc["scenarioId"]).into());
    }
    Ok(())
}
