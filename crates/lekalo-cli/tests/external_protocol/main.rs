//! Exercise project-selected services through the actual CLI and a confined
//! Rust child. Git is used for local package tests. No interpreter or external
//! adapter installation is needed.
mod packages;
mod runtime;
mod schemas;
mod services;

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const PROVIDER: &str = env!("CARGO_BIN_EXE_lekalo_test_provider");
const ADOPT: &[&str] = &["init", "--adopt", "--project", ".", "--dry-run"];
const LOCK: &[&str] = &["runtime", "lock"];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for file in fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        let dest = to.join(file.file_name());
        if file.file_type().unwrap().is_dir() {
            copy_tree(&file.path(), &dest);
        } else {
            fs::copy(file.path(), dest).unwrap();
        }
    }
}

fn save(path: &Path, data: &Value) {
    fs::write(path, serde_json::to_vec(data).unwrap()).unwrap();
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn run(cmd: &mut Command) -> Output {
    // Capture to files so a full pipe cannot deadlock the deadline check.
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut child = cmd
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if start.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CLI timed out: {:?}", cmd.get_args());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let bytes = |file: &mut fs::File| {
        let mut b = Vec::new();
        file.rewind().unwrap();
        file.read_to_end(&mut b).unwrap();
        b
    };
    Output {
        status,
        stdout: bytes(&mut stdout),
        stderr: bytes(&mut stderr),
    }
}

fn ok(cmd: &mut Command) -> Value {
    let output = run(cmd);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refused(cmd: &mut Command, reason: &str) -> Output {
    let output = run(cmd);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{output:?}"
    );
    output
}

fn diagnostic(cmd: &mut Command, detail: &str, code: Option<i32>) -> Value {
    let output = refused(cmd, detail);
    if let Some(code) = code {
        assert_eq!(output.status.code(), Some(code), "{output:?}");
    }
    let mut report: Value = serde_json::from_slice(&output.stderr).unwrap();
    let diagnostic = report["diagnostics"][0].take();
    assert_eq!(diagnostic["data"]["detail"], detail, "{diagnostic}");
    diagnostic
}

struct Project {
    dir: tempfile::TempDir,
    root: PathBuf,
    executable: PathBuf,
    entry: PathBuf,
    provider: Value,
    config: Value,
}

impl Project {
    fn empty(name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(name);
        fs::create_dir(&root).unwrap();
        let entry = dir.path().join("service.json");
        // Cargo hardlinks binaries into deps/. Admission requires a single link.
        let executable = dir
            .path()
            .join(format!("provider{}", std::env::consts::EXE_SUFFIX));
        fs::copy(PROVIDER, &executable).unwrap();
        Self {
            dir,
            root,
            executable,
            entry,
            provider: Value::Null,
            config: Value::Null,
        }
    }

    fn new() -> Self {
        let mut project = Self::empty("project");
        let private = project.root.join(".private");
        fs::write(&private, "unchanged").unwrap();
        save(
            &project.root.join("zen.project"),
            &json!({"name":"zen-example"}),
        );
        project.provider = json!({"private":private, "description":{
            "id":"independent-zen-services","version":"1.0.0","rules_api":[],
            "capabilities":["discovery/v1","requirements.snapshot/v1","trace.mappings/v1"],
            "operations":["discovery.describe","discovery.inspect","requirements.snapshot","trace.mappings"]
        }});
        project.config = json!({"schema":"lekalo/runtime-config/v1","components":{},
            "services":{"discovery/unknown":{"command":[project.executable,project.entry]}}});
        project.save();
        project
    }

    fn save(&self) {
        save(&self.entry, &self.provider);
        save(&self.root.join("lekalo.yaml"), &self.config);
    }

    fn select(&mut self, role: &str) {
        self.config["services"] = json!({role:{"command":[self.executable,self.entry]}});
        self.save();
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lekalo"));
        cmd.current_dir(&self.root)
            .env_remove("LEKALO_SERVICES")
            .env_remove("LEKALO_PROJECT")
            .env("LEKALO_PACKAGE_HOME", self.dir.path().join("cache"))
            .arg("--json")
            .args(args);
        cmd
    }

    fn lock(&self) -> Value {
        ok(&mut self.cli(LOCK))["lock"].take()
    }
}
