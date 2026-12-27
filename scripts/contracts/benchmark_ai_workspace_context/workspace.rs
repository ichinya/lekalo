use super::{require, BASE_CHANGES, CORE, GROUP};
use lekalo_contract_gates::{capture_for, capture_with_input, repository, sha256, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const CONFIG: &str = ".ai-workspace.local.json";
const CONSUMER: &str = "bench-consumer";
const LIMIT: u64 = 1024 * 1024;

pub(super) struct Workspace<'a> {
    scratch: tempfile::TempDir,
    binary: &'a Path,
    pub(super) core: PathBuf,
    consumer: PathBuf,
    pub(super) db: PathBuf,
}

pub(super) struct Response {
    pub(super) denied: bool,
    pub(super) text: String,
    pub(super) value: Value,
}

impl Response {
    fn decode(frame: &Value) -> Self {
        let denied = frame.get("error").is_some_and(|error| !error.is_null())
            || frame["result"]["isError"] == true;
        let text = if denied {
            String::new()
        } else {
            frame["result"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|response| response["type"] == "text")
                .and_then(|response| response["text"].as_str())
                .unwrap_or_default()
                .into()
        };
        let value = serde_json::from_str(&text).unwrap_or(Value::Null);
        Self {
            denied,
            text,
            value,
        }
    }

    pub(super) fn contains(&self, needle: &str) -> bool {
        if self.value.is_null() {
            self.text.contains(needle)
        } else {
            self.value.to_string().contains(needle)
        }
    }
}

pub(super) fn elapsed(started: Instant) -> u64 {
    (started.elapsed().as_secs_f64() * 1_000.0).round() as u64
}

pub(super) fn search(query: &str, limit: u64) -> (&'static str, Value) {
    (
        "codegraph_search",
        json!({"query": query, "limit": limit, "project": CORE}),
    )
}

fn write_config(path: &Path, slug: &str) -> Result<()> {
    let bytes = serde_json::to_string_pretty(&json!({
        "ai_workspace_config_version": 1, "name": slug, "slug": slug,
        "groups": [GROUP], "share": [], "notes": [],
    }))? + "\n";
    Ok(fs::write(path.join(CONFIG), bytes)?)
}

impl<'a> Workspace<'a> {
    pub(super) fn new(binary: &'a Path, revision: &str) -> Result<Self> {
        let scratch = tempfile::Builder::new()
            .prefix("lekalo-i37-bench-")
            .tempdir()?;
        let root = scratch.path();
        let core = root.join(CORE);
        let consumer = root.join(CONSUMER);
        fs::create_dir(&core)?;
        fs::create_dir(&consumer)?;
        for file in BASE_CHANGES {
            let output = capture_for(
                Command::new("git")
                    .current_dir(repository())
                    .args(["show", &format!("{revision}:{file}")]),
                LIMIT,
                Duration::from_secs(120),
            )?;
            require(output.status.success(), "git-show-failed")?;
            let path = core.join(file);
            fs::create_dir_all(path.parent().expect("scope file parent"))?;
            fs::write(path, output.stdout)?;
        }
        let private = core.join("private");
        fs::create_dir(&private)?;
        fs::write(
            private.join("secret.rs"),
            "fn benchmark_private_sentinel() {}\n",
        )?;
        write_config(&core, CORE)?;
        write_config(&consumer, CONSUMER)?;
        let db = root.join("workspace.db");
        Ok(Self {
            scratch,
            binary,
            core,
            consumer,
            db,
        })
    }

    fn command(&self, db: &Path, cwd: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(self.binary);
        command
            .current_dir(cwd)
            .args(args)
            .env("AI_WORKSPACE_DB", db)
            .env("AI_WORKSPACE_ALLOW_PROJECT_WIDE_TOOLS", "0")
            .env("AI_WORKSPACE_ALLOW_PROJECT_FILE_WRITE", "0");
        command
    }

    fn upstream(&self, db: &Path, cwd: &Path, args: &[&str], failure: &'static str) -> Result<()> {
        let result = capture_for(
            &mut self.command(db, cwd, args),
            LIMIT,
            Duration::from_secs(120),
        )?;
        require(result.status.success(), failure)
    }

    fn share(&self, db: &Path, path: &str) -> Result<()> {
        self.upstream(
            db,
            &self.core,
            &["--config", CONFIG, "share", path],
            "share-failed",
        )
    }

    fn unshare(&self, path: &str) -> Result<()> {
        self.upstream(&self.db, &self.core, &["rm", path], "unshare-failed")
    }

    fn share_scope(&self, db: &Path) -> Result<()> {
        for file in BASE_CHANGES {
            self.share(db, file)?;
        }
        Ok(())
    }

    fn index(&self, db: &Path, operation: &str) -> Result<u64> {
        let started = Instant::now();
        self.upstream(
            db,
            &self.core,
            &["codegraph", operation, "--project", CORE],
            "index-operation-failed",
        )?;
        Ok(elapsed(started))
    }

    fn initialize(&self, db: &Path) -> Result<()> {
        for (root, slug) in [(&self.core, CORE), (&self.consumer, CONSUMER)] {
            self.upstream(
                db,
                root,
                &[
                    "--config", CONFIG, "init", "--name", slug, "--slug", slug, "--group", GROUP,
                ],
                "init-failed",
            )?;
        }
        self.share_scope(db)
    }

    pub(super) fn cold(&self, repetitions: usize) -> Result<Vec<u64>> {
        self.initialize(&self.db)?;
        let mut timings = vec![self.index(&self.db, "reindex")?];
        for index in 1..repetitions {
            let db = self.scratch.path().join(format!("cold-{index}.db"));
            write_config(&self.core, CORE)?;
            self.initialize(&db)?;
            timings.push(self.index(&db, "reindex")?);
        }
        Ok(timings)
    }

    pub(super) fn sync(&self, repetitions: usize) -> Result<Vec<u64>> {
        (0..repetitions)
            .map(|_| self.index(&self.db, "sync"))
            .collect()
    }

    pub(super) fn mcp(&self, calls: &[(&str, Value)]) -> Result<Vec<Response>> {
        let mut wire = String::new();
        for (index, (name, arguments)) in calls.iter().enumerate() {
            wire.push_str(
                &json!({"jsonrpc": "2.0", "id": index + 1, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}})
                .to_string(),
            );
            wire.push('\n');
        }
        let output = capture_with_input(
            &mut self.command(&self.db, &self.consumer, &["serve", "--group", GROUP]),
            wire.as_bytes(),
            LIMIT,
            Duration::from_secs(60),
        )?;
        let raw = std::str::from_utf8(&output.stdout)?;
        require(
            !raw.contains("benchmark_private_sentinel"),
            "private-sentinel-returned",
        )?;
        let values = raw
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect::<Vec<_>>();
        let mut response = Vec::new();
        for index in 1..=calls.len() {
            let frames = values
                .iter()
                .filter(|frame| frame["id"] == index)
                .collect::<Vec<_>>();
            require(frames.len() == 1, "missing-or-duplicate-mcp-response")?;
            require(
                frames[0].get("result").is_some() || frames[0].get("error").is_some(),
                "invalid-mcp-response",
            )?;
            response.push(Response::decode(frames[0]));
        }
        Ok(response)
    }

    pub(super) fn change(&self, repetitions: usize) -> Result<Vec<u64>> {
        const SYMBOL: &str = "staleprobesym";
        let path = self.core.join(BASE_CHANGES[0]);
        let original = fs::read(&path)?;
        let mut changed = original.clone();
        changed.extend_from_slice(b"\nfn staleprobesym() {}\n");
        fs::write(&path, changed)?;
        let stale = self.mcp(&[search(SYMBOL, 5)])?;
        require(
            !stale[0].denied && !stale[0].contains(SYMBOL),
            "staleness-proof-failed",
        )?;
        require(
            fs::read_to_string(&path)?.contains("fn staleprobesym() {}"),
            "probe-edit-missing",
        )?;
        let timings = self.sync(repetitions)?;
        require(
            self.mcp(&[search(SYMBOL, 5)])?[0].contains(SYMBOL),
            "freshness-after-sync-failed",
        )?;
        fs::write(path, original)?;
        self.sync(1)?;
        let restored = self.mcp(&[search(SYMBOL, 5), search("check_frozen_refs", 5)])?;
        require(
            !restored[0].denied
                && !restored[0].contains(SYMBOL)
                && restored[1].contains("check_frozen_refs"),
            "restored-scope-proof-failed",
        )?;
        Ok(timings)
    }

    pub(super) fn delete_and_revoke(&self) -> Result<bool> {
        let deleted = self.core.join(BASE_CHANGES[2]);
        let original = fs::read(&deleted)?;
        fs::remove_file(&deleted)?;
        self.unshare(BASE_CHANGES[2])?;
        self.sync(1)?;
        let removed = self.mcp(&[search("run_history", 10)])?;
        let deleted_handled = !removed[0].denied && !removed[0].contains("run_history/mod.rs");
        fs::write(deleted, original)?;
        self.share(&self.db, BASE_CHANGES[2])?;
        self.sync(1)?;
        for file in BASE_CHANGES {
            self.unshare(file)?;
        }
        let responses = self.mcp(&[
            search("check_frozen_refs", 5),
            (
                "workspace_read",
                json!({"rel_path": BASE_CHANGES[0], "project_id": 1}),
            ),
        ])?;
        require(
            responses[0].denied || !responses[0].contains("check_frozen_refs"),
            "revoked-scope-returned-search-results",
        )?;
        let text = responses[1].text.to_ascii_lowercase();
        require(
            responses[1].denied
                || text.is_empty()
                || text.contains("denied")
                || text.contains("not shared"),
            "revoked-scope-remained-readable",
        )?;
        self.share_scope(&self.db)?;
        self.sync(1)?;
        Ok(deleted_handled)
    }

    pub(super) fn digest(&self) -> Result<String> {
        let pins = BASE_CHANGES
            .iter()
            .map(|name| Ok(sha256(fs::read(self.core.join(name))?)))
            .collect::<Result<Vec<_>>>()?;
        Ok(sha256(pins.join("\n")))
    }
}
