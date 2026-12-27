use crate::{files, golden_publication, golden_run};
use lekalo_contract_gates::{capture_for, check_status, sha256, Result};
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[path = "golden_watch_dependents.rs"]
mod dependents;

const LOCK: &str = "tests/fixtures/lockfile/valid";
const WATCH: &str = "tests/fixtures/watch";
const ORCHESTRATION: &str = "tests/fixtures/orchestration";
const REPORTS: &str = "tests/fixtures/ci-report";
const PROVIDER: &str = "tests/fixtures/provider";

struct Author<'a> {
    root: &'a Path,
    binary: PathBuf,
    work: tempfile::TempDir,
    product: String,
    outputs: Vec<(String, Vec<u8>)>,
}

impl Author<'_> {
    fn fixture(&self, name: &str, path: &str) -> Result<PathBuf> {
        let project = self.work.path().join(name);
        let source = self.root.join(path);
        for file in files(&source)? {
            let destination = project.join(file.strip_prefix(&source)?);
            fs::create_dir_all(destination.parent().expect("fixture parent"))?;
            fs::copy(file, destination)?;
        }
        Ok(project)
    }

    fn cli(&self, cwd: &Path, args: &[&OsStr]) -> Result<Vec<u8>> {
        let mut command = Command::new(&self.binary);
        command
            .current_dir(cwd)
            .args(args)
            .env_remove("LEKALO_PROJECT");
        let output = capture_for(&mut command, 16 * 1024 * 1024, Duration::from_secs(120))?;
        let display: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
        let display: Vec<_> = display.iter().map(|arg| arg.as_ref()).collect();
        check_status(&output, &display, 0)?;
        Ok(output.stdout)
    }

    fn json(&self, cwd: &Path, args: &[&str]) -> Result<Value> {
        self.json_with_paths(cwd, args.iter().map(OsStr::new))
    }

    fn json_with_paths<'a>(
        &self,
        cwd: &Path,
        args: impl Iterator<Item = &'a OsStr>,
    ) -> Result<Value> {
        let argv: Vec<_> = ["--json", "--no-cache"]
            .into_iter()
            .map(OsStr::new)
            .chain(args)
            .collect();
        Ok(serde_json::from_slice(&self.cli(cwd, &argv)?)?)
    }

    fn save(&mut self, logical: String, bytes: Vec<u8>) {
        self.outputs.push((logical, bytes));
    }

    fn finish(self, lock_digest: String) -> Result<Value> {
        let mut staged = Vec::new();
        for (logical, bytes) in &self.outputs {
            let path = self.root.join(logical);
            let before = golden_publication::current(&path)?;
            if before.as_deref() == Some(bytes) {
                continue;
            }
            fs::create_dir_all(path.parent().expect("artifact parent"))?;
            staged.push(golden_publication::StagedWrite::new(path, bytes, before)?);
        }
        golden_publication::publish(staged)?;
        let files = self
            .outputs
            .into_iter()
            .map(|(path, _)| path)
            .collect::<Vec<_>>();
        Ok(json!({"ok":true, "lockDigest":lock_digest, "files":files}))
    }
}

fn product_version(root: &Path) -> Result<String> {
    let manifest = fs::read_to_string(root.join("Cargo.toml"))?;
    let version = manifest
        .split_once("[workspace.package]")
        .and_then(|(_, package)| {
            package
                .lines()
                .skip(1)
                .take_while(|line| !line.trim_start().starts_with('['))
                .find_map(|line| line.trim().strip_prefix("version = \"")?.strip_suffix('"'))
        })
        .ok_or("missing workspace product version")?;
    if !regex::Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?$")?.is_match(version) {
        return Err("invalid product version for golden filenames".into());
    }
    Ok(version.to_owned())
}

fn sorted(mut document: Value, pretty: bool) -> Result<Vec<u8>> {
    document.sort_all_objects();
    if pretty {
        Ok((serde_json::to_string_pretty(&document)? + "\n").into_bytes())
    } else {
        Ok(serde_json::to_vec(&document)?)
    }
}

fn lock_digest(bytes: &[u8]) -> Result<String> {
    let payload = bytes
        .strip_suffix(b"\n")
        .ok_or("produced lock has no final LF")?;
    Ok(sha256(payload))
}

fn lock_and_watch(author: &mut Author<'_>) -> Result<String> {
    let lock_root = author.fixture("lock", "tests/fixtures/lockfile/project")?;
    author.json(&lock_root, &["lock"])?;
    let lock = fs::read(lock_root.join("lekalo.lock"))?;
    let digest = lock_digest(&lock)?;
    let version = author.product.clone();
    author.save(
        format!("{LOCK}/contract-only.product-{version}.lock.json"),
        lock,
    );
    let expectation = json!({"lockDigest":digest,"payloadSha256":&digest["sha256:".len()..]});
    author.save(
        format!("{LOCK}/contract-only.product-{version}.expect.json"),
        format!("{expectation}\n").into_bytes(),
    );

    let successor = author.fixture("watch-successor", &format!("{WATCH}/project-successor"))?;
    let args = [
        "watch",
        "--backend",
        "poll",
        "--validate",
        "--impact",
        "--json-lines",
        "--stop-after-runs",
        "1",
    ]
    .map(OsStr::new);
    let output = author.cli(&successor, &args)?;
    let mut result = None;
    for line in std::str::from_utf8(&output)?.lines() {
        let event: Value = serde_json::from_str(line)?;
        if event["event"] == "run-completed" && result.is_none() {
            result = event.get("result").cloned();
        }
    }
    let result = result.ok_or("no completed Watch successor event")?;
    if result["status"] != "valid" || result["pins"]["versions"]["core"] != version {
        return Err("Watch successor did not finish with the producing-core version".into());
    }
    author.save(
        format!("{WATCH}/golden/successor-result.product-{version}.json"),
        sorted(result, true)?,
    );
    Ok(digest)
}

fn orchestration(author: &mut Author<'_>) -> Result<()> {
    let fixture = match std::env::var_os("LEKALO_ORCHESTRATION_FIXTURE") {
        Some(path) => std::path::absolute(path)?,
        None => author.root.join("target/test-fixtures/debug").join(format!(
            "orchestration-adapter{}",
            std::env::consts::EXE_SUFFIX
        )),
    };
    if !fixture.is_file() {
        return Err(format!(
            "build the orchestration-adapter fixture: {}",
            fixture.display()
        )
        .into());
    }
    let project = author.fixture("orchestration", &format!("{ORCHESTRATION}/project"))?;
    let adapter = [
        OsStr::new("--"),
        fixture.as_os_str(),
        OsStr::new("adapters/node-typescript/node-adapter.json"),
    ];
    author.json_with_paths(&project, [OsStr::new("lock")].into_iter().chain(adapter))?;
    for (name, args) in [
        (
            "generate.dry-run",
            &["generate", "--target", "node-typescript", "--dry-run"][..],
        ),
        (
            "generate.apply",
            &["generate", "--target", "node-typescript"],
        ),
        ("verify.full", &["verify", "--target", "node-typescript"]),
    ] {
        let mut receipt =
            author.json_with_paths(&project, args.iter().map(OsStr::new).chain(adapter))?;
        if receipt["verdict"] != "ready" {
            return Err(format!("orchestration {name} did not finish ready").into());
        }
        if let Some(targets) = receipt.get_mut("targets").and_then(Value::as_array_mut) {
            for target in targets {
                if let Some(plan) = target.get_mut("planId") {
                    *plan = json!("plan-normalized");
                }
            }
        }
        author.save(
            format!(
                "{ORCHESTRATION}/{name}.product-{}.golden.json",
                author.product
            ),
            (serde_json::to_string_pretty(&receipt)? + "\n").into_bytes(),
        );
    }
    Ok(())
}

pub(super) fn generate(root: &Path) -> Result<Value> {
    let mut author = Author {
        root,
        binary: golden_run::binary(root)?,
        work: tempfile::Builder::new()
            .prefix("lekalo-watch-registry-")
            .tempdir()?,
        product: product_version(root)?,
        outputs: Vec::new(),
    };
    if author.json(root, &["--version"])?["version"] != author.product {
        return Err("build the current workspace CLI before regenerating fixtures".into());
    }
    let digest = lock_and_watch(&mut author)?;
    orchestration(&mut author)?;
    dependents::reports(&mut author)?;
    dependents::provider(&mut author)?;
    author.finish(digest)
}
