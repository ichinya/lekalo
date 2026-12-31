//! Qualify the CLI and the pinned AI Workspace service over synthetic fixtures.
#[path = "ai_workspace_hook_gate/local.rs"]
mod local;
#[path = "ai_workspace_hook_gate/upstream.rs"]
mod upstream;

use lekalo_contract_gates::{
    capture, capture_for, capture_with_pipe, check_status, physical_project_path, repository,
    Result,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use std::time::Duration;
use std::{env, fs, io};

const MANIFEST: &str = "tests/fixtures/ai-workspace/routing-manifest.json";
const SOURCE: &str = "lekalo-core";
const CONSUMER: &str = "greenfield-consumer";
const SIBLING: &str = "brownfield-consumer";
const GROUP: &str = "lekalo-dev";
const WRITE: &str = "AI_WORKSPACE_ALLOW_PROJECT_FILE_WRITE";
const PROJECT_WIDE: &str = "AI_WORKSPACE_ALLOW_PROJECT_WIDE_TOOLS";
const DOC: &str = "docs/target-protocol.md";
const STATES: &[&str] = &[
    "planned",
    "delivered",
    "unknown-delivery",
    "refused",
    "disabled",
    "unavailable",
    "no-change",
];
const LIMIT: u64 = 8 * 1024 * 1024;
const UNHEALTHY: &str = "lekalo-unhealthy-upstream";
const POISONED: &str = "lekalo-poisoned-upstream";
const FAILING: &str = "lekalo-failing-upstream";
const POISON: &str = r"C:\Users\alice\topsecret\consumer-checkout token=hunter2";
const PRIVATE_MARKER: &str = "PRIVATE-MARKER-α";
const GIT_CONTEXT: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

fn save(path: &Path, document: &Value) -> Result<()> {
    fs::write(path, serde_json::to_string_pretty(document)? + "\n")?;
    Ok(())
}

fn git(stage: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    isolated_git(&mut command);
    command.current_dir(stage).args(args);
    let output = match input {
        Some(bytes) => capture_with_pipe(&mut command, bytes, LIMIT, Duration::from_secs(30))?,
        None => capture(&mut command, LIMIT)?,
    };
    check_status(&output, args, 0)?;
    Ok(output.stdout)
}

fn isolated_git(command: &mut Command) {
    for name in GIT_CONTEXT {
        command.env_remove(name);
    }
}

struct Suite {
    _temp: tempfile::TempDir,
    area: PathBuf,
    checkout: PathBuf,
    manifest: PathBuf,
    hook: PathBuf,
    states: RefCell<BTreeSet<String>>,
}

fn binary(name: &str, built: Option<&str>) -> Result<PathBuf> {
    if let Some(path) = built {
        return Ok(path.into());
    }
    let exe = env::current_exe()?;
    let target = exe
        .ancestors()
        .nth(2)
        .ok_or("Missing Cargo target directory")?;
    Ok(target.join(format!("{name}{}", env::consts::EXE_SUFFIX)))
}

impl Suite {
    fn new() -> Result<Self> {
        let temp = tempfile::Builder::new()
            .prefix("lekalo-ai-workspace-gate-")
            .tempdir()?;
        let area = physical_project_path(temp.path())?;
        let checkout = area.join("checkout");
        fs::create_dir(&checkout)?;
        git(&checkout, &["init", "--quiet"], None)?;
        let root = repository();
        let objects = String::from_utf8(git(
            root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
            ],
            None,
        )?)?;
        fs::write(checkout.join(".git/objects/info/alternates"), objects)?;
        let head = String::from_utf8(git(root, &["rev-parse", "HEAD"], None)?)?;
        git(&checkout, &["update-ref", "HEAD", head.trim()], None)?;
        git(&checkout, &["read-tree", "HEAD"], None)?;
        let files = git(&checkout, &["ls-files", "-z"], None)?;
        git(
            &checkout,
            &["update-index", "--skip-worktree", "-z", "--stdin"],
            Some(&files),
        )?;
        git(
            &checkout,
            &["update-index", "--no-skip-worktree", DOC],
            None,
        )?;
        git(&checkout, &["checkout-index", "--", DOC], None)?;
        Ok(Self {
            _temp: temp,
            area,
            checkout,
            manifest: root.join(MANIFEST),
            hook: binary(
                "lekalo-ai-workspace-hook",
                option_env!("CARGO_BIN_EXE_lekalo-ai-workspace-hook"),
            )?,
            states: RefCell::new(BTreeSet::new()),
        })
    }

    fn area(&self, name: &str) -> Result<PathBuf> {
        let directory = self.area.join(name);
        fs::create_dir(&directory)?;
        Ok(directory)
    }

    fn plan(&self, rev: &str, head: &str, manifest: &Path) -> Vec<std::ffi::OsString> {
        [
            OsStr::new("--base"),
            OsStr::new(rev),
            OsStr::new("--head"),
            OsStr::new(head),
            OsStr::new("--manifest"),
            manifest.as_os_str(),
        ]
        .into_iter()
        .map(OsStr::to_owned)
        .collect()
    }

    fn change(&self) -> Vec<std::ffi::OsString> {
        self.plan("4a084aab~1", "4a084aab", &self.manifest)
    }

    fn send(
        &self,
        outbox: &Path,
        db: &Path,
        binary: &Path,
        allow: bool,
    ) -> Vec<std::ffi::OsString> {
        let mut args = self.change();
        args.extend(
            [
                OsStr::new("--send"),
                OsStr::new("--outbox"),
                outbox.as_os_str(),
                OsStr::new("--db"),
                db.as_os_str(),
                OsStr::new("--upstream"),
                binary.as_os_str(),
            ]
            .into_iter()
            .map(OsStr::to_owned),
        );
        if allow {
            args.push("--allow-unadmitted-send".into());
        }
        args
    }

    fn hook<I, S>(
        &self,
        cwd: &Path,
        args: I,
        env: &[(&str, &str)],
        expected: i32,
    ) -> Result<(Value, Output)>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let mut command = Command::new(&self.hook);
        isolated_git(&mut command);
        command
            .args(args)
            .current_dir(cwd)
            .env("GIT_DIR", self.checkout.join(".git"))
            .env("GIT_WORK_TREE", &self.checkout)
            .env(PROJECT_WIDE, "0")
            .env(WRITE, "0")
            .envs(env.iter().copied());
        let output = capture_for(&mut command, LIMIT, Duration::from_secs(120))?;
        check_status(&output, &["AI Workspace hook"], expected)?;
        let value: Value = serde_json::from_slice(&output.stdout)?;
        let state = value["state"].as_str().ok_or("Missing hook state")?;
        assert!(STATES.contains(&state), "unexpected hook state {state}");
        self.states.borrow_mut().insert(state.to_owned());
        Ok((value, output))
    }
}

fn fixture_binary(directory: &Path, name: &str) -> Result<PathBuf> {
    let path = directory.join(format!("{name}{}", env::consts::EXE_SUFFIX));
    let current = env::current_exe()?;
    if fs::hard_link(&current, &path).is_err() {
        fs::copy(current, &path)?;
    }
    Ok(path)
}

fn fixture(name: &str) -> Result<u8> {
    if name == UNHEALTHY {
        return Ok(7);
    }
    match env::args().nth(1).as_deref() {
        Some("--version") => {
            println!("ai-workspace 1.5.0");
            Ok(0)
        }
        Some("serve") => {
            let graph = env::var("LEKALO_FAKE_GRAPH")
                .ok()
                .and_then(|value| serde_json::from_str::<Value>(&value).ok())
                .unwrap_or_else(|| json!({"links":[]}));
            let events = env::var("LEKALO_FAKE_EVENTS")
                .ok()
                .and_then(|value| serde_json::from_str::<Value>(&value).ok())
                .unwrap_or_else(|| json!([]));
            let mut out = io::stdout().lock();
            for line in io::stdin().lock().lines() {
                let request: Value = serde_json::from_str(&line?)?;
                let payload = if request["params"]["name"] == "workspace_events" {
                    &events
                } else {
                    &graph
                };
                writeln!(
                    out,
                    "{}",
                    json!({"jsonrpc":"2.0","id":request["id"],
                    "result":{"content":[{"type":"text","text":payload.to_string()}]}})
                )?;
            }
            Ok(0)
        }
        _ => {
            let (poison, status) = if name == POISONED {
                (POISON, 1)
            } else {
                (PRIVATE_MARKER, 3)
            };
            eprintln!("{poison}");
            Ok(status)
        }
    }
}

fn run() -> Result<Value> {
    let mut args = env::args_os().skip(1);
    let upstream = match args.next() {
        None => env::var_os("AI_WORKSPACE_BIN").map(PathBuf::from),
        Some(flag) if flag == "--upstream" => Some(PathBuf::from(
            args.next().ok_or("Missing upstream executable")?,
        )),
        _ => return Err("Expected --upstream PATH".into()),
    };
    if args.next().is_some() {
        return Err("Unexpected AI Workspace gate argument".into());
    }
    let foundation = binary(
        "foundation-contract-gates",
        option_env!("CARGO_BIN_EXE_foundation-contract-gates"),
    )?;
    let contracts = capture(
        Command::new(foundation)
            .arg("ai-workspace-contracts")
            .current_dir(repository()),
        LIMIT,
    )?;
    check_status(&contracts, &["ai-workspace-contracts"], 0)?;
    let suite = Suite::new()?;
    local::verify(&suite)?;
    let Some(executable) = upstream.filter(|path| path.is_file()) else {
        let reason = if env::var_os("AI_WORKSPACE_BIN").is_some() || env::args_os().len() > 1 {
            "upstream-binary-path-missing"
        } else {
            "upstream-binary-not-configured (set AI_WORKSPACE_BIN to run the full proof)"
        };
        return Ok(
            json!({"ok":true,"gate":"ai-workspace-hook","binaryPhases":"skipped","reason":reason}),
        );
    };
    let executable = std::path::absolute(executable)?;
    upstream::verify(&suite, &executable)?;
    local::repeat_failure(&suite)?;
    Ok(
        json!({"ok":true,"gate":"ai-workspace-hook","binaryPhases":"executed","upstream":"configured","hookStates":suite.states.into_inner()}),
    )
}

fn main() -> ExitCode {
    let name = env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().and_then(OsStr::to_str).map(str::to_owned));
    if let Some(name) = name
        .as_deref()
        .filter(|name| [UNHEALTHY, POISONED, FAILING].contains(name))
    {
        return match fixture(name) {
            Ok(code) => ExitCode::from(code),
            Err(_) => ExitCode::FAILURE,
        };
    }
    match run() {
        Ok(receipt) => {
            println!("{receipt}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
