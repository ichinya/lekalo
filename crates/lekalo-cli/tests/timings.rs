//! Issue #203 CLI integration tests for opt-in phase timing traces
//! (`LEKALO_TIMINGS` / `LEKALO_TIMINGS_FILE`).
//!
//! Verifies that enabling timing traces never alters stdout, exit code,
//! protocol stderr (in file mode), or SQLite cache contents.

use rusqlite::Connection;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

const PLANNER_FIXTURE: &str = "tests/fixtures/inspect/planner";

static NEXT_SANDBOX: AtomicU32 = AtomicU32::new(0);

fn alias_free_path(path: &Path) -> PathBuf {
    let canonical = path.canonicalize().expect("canonicalize path");
    #[cfg(windows)]
    {
        let text = canonical.to_string_lossy().to_string();
        if let Some(stripped) = text.strip_prefix(r"\\?\") {
            if stripped.as_bytes().get(1) == Some(&b':') {
                return PathBuf::from(stripped);
            }
        }
    }
    canonical
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create sandbox dir");
    for entry in std::fs::read_dir(from).expect("read fixture dir") {
        let entry = entry.expect("dir entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("entry type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

struct Sandbox {
    root: PathBuf,
    project: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let unique = NEXT_SANDBOX.fetch_add(1, Ordering::SeqCst);
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let root = target.join(format!("timings-cli-{tag}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("proj");
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../")
                .join(PLANNER_FIXTURE),
            &project,
        );
        let project = alias_free_path(&project);
        Self { root, project }
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lekalo"));
        command
            .args(args)
            .current_dir(&self.project)
            .env_remove("LEKALO_PROJECT")
            .env_remove("LEKALO_TIMINGS")
            .env_remove("LEKALO_TIMINGS_FILE");
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().expect("run lekalo binary")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[derive(Debug, Eq, PartialEq)]
struct CacheEntryRow {
    entry_key_digest: String,
    record_kind: String,
    key_bytes: Vec<u8>,
    payload_digest: String,
    payload: Vec<u8>,
    payload_bytes: i64,
    snapshot: Option<Vec<u8>>,
}

#[derive(Debug, Eq, PartialEq)]
struct CacheDepRow {
    entry_key_digest: String,
    dependency_key_digest: String,
    role: String,
    ordinal: i64,
}

#[derive(Debug, Eq, PartialEq)]
struct CacheDump {
    entries: Vec<CacheEntryRow>,
    deps: Vec<CacheDepRow>,
    meta: Vec<(String, String)>,
}

fn dump_sqlite_cache(project: &Path) -> CacheDump {
    let db = project.join(".lekalo/cache/cache.sqlite");
    assert!(db.is_file(), "expected cache database at {}", db.display());
    let conn = Connection::open(&db).expect("open sqlite cache");
    let mut stmt = conn
        .prepare(
            "SELECT entry_key_digest, record_kind, key_bytes, payload_digest, payload, payload_bytes, snapshot \
             FROM entries ORDER BY entry_key_digest ASC",
        )
        .expect("prepare entries query");
    let entries = stmt
        .query_map([], |row| {
            Ok(CacheEntryRow {
                entry_key_digest: row.get(0)?,
                record_kind: row.get(1)?,
                key_bytes: row.get(2)?,
                payload_digest: row.get(3)?,
                payload: row.get(4)?,
                payload_bytes: row.get(5)?,
                snapshot: row.get(6)?,
            })
        })
        .expect("query entries")
        .map(|row| row.expect("entry row"))
        .collect();

    let mut dep_stmt = conn
        .prepare(
            "SELECT entry_key_digest, dependency_key_digest, role, ordinal \
             FROM dependencies ORDER BY entry_key_digest ASC, dependency_key_digest ASC, role ASC, ordinal ASC",
        )
        .expect("prepare dependencies query");
    let deps = dep_stmt
        .query_map([], |row| {
            Ok(CacheDepRow {
                entry_key_digest: row.get(0)?,
                dependency_key_digest: row.get(1)?,
                role: row.get(2)?,
                ordinal: row.get(3)?,
            })
        })
        .expect("query dependencies")
        .map(|row| row.expect("dep row"))
        .collect();

    let mut meta_stmt = conn
        .prepare("SELECT key, value FROM cache_meta ORDER BY key ASC")
        .expect("prepare cache_meta query");
    let meta = meta_stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("query cache_meta")
        .map(|row| row.expect("meta row"))
        .collect();

    CacheDump {
        entries,
        deps,
        meta,
    }
}

#[test]
fn timings_stderr_does_not_change_stdout_exit_code_or_cache() {
    let untraced = Sandbox::new("untraced");
    let traced = Sandbox::new("traced");

    let cases: [(&str, &[&str], &[&str]); 7] = [
        (
            "load",
            &["--json", "load"],
            &["fs.read_files", "parse.yaml"],
        ),
        (
            "load",
            &["--json", "load"],
            &["fs.read_files", "cache.sqlite_read"],
        ),
        (
            "validate",
            &["--json", "validate"],
            &["ir.compile", "validator.resolution", "validator.semantic"],
        ),
        (
            "validate",
            &["--json", "validate"],
            &["ir.compile", "cache.sqlite_read"],
        ),
        (
            "inspect",
            &["--json", "inspect", "planner.task"],
            &[
                "ir.compile",
                "graph.build",
                "effects.build",
                "inspect.project",
            ],
        ),
        (
            "impact",
            &["--json", "impact", "planner.task"],
            &[
                "ir.compile",
                "graph.build",
                "effects.build",
                "impact.analyze",
            ],
        ),
        (
            "context",
            &["--json", "context", "planner.task", "--budget", "2000"],
            &[
                "ir.compile",
                "graph.build",
                "effects.build",
                "context.select",
            ],
        ),
    ];

    for (expected_cmd, args, expected_phases) in cases {
        let plain = untraced.run(args, &[]);
        let timed = traced.run(args, &[("LEKALO_TIMINGS", "1")]);

        assert_eq!(plain.status.code(), Some(0), "plain {args:?} failed");
        assert_eq!(
            timed.status.code(),
            plain.status.code(),
            "exit code differed for {args:?}"
        );
        assert_eq!(
            timed.stdout, plain.stdout,
            "stdout differed when LEKALO_TIMINGS=1 for {args:?}"
        );
        assert!(
            plain.stderr.is_empty(),
            "plain stderr should be empty for {args:?}"
        );

        let stderr_text = String::from_utf8(timed.stderr).expect("utf8 stderr");
        let parsed: Value =
            serde_json::from_str(stderr_text.trim()).expect("stderr timing trace must be JSON");
        assert_eq!(parsed["schema"], "lekalo.timings/v1");
        assert_eq!(parsed["command"], expected_cmd);
        assert_eq!(parsed["exit_code"], 0);

        let total_ms = parsed["total_ms"].as_f64().expect("total_ms");
        let accounted = parsed["accounted_self_ms"].as_f64().expect("accounted");
        assert!(
            accounted <= total_ms + 0.05,
            "accounted_self_ms ({accounted}) exceeded total_ms ({total_ms}) for {args:?}"
        );

        let phases = parsed["phases"].as_array().expect("phases array");
        assert!(!phases.is_empty(), "phases must be non-empty for {args:?}");
        for phase_name in expected_phases {
            assert!(
                phases.iter().any(|row| row["phase"] == *phase_name),
                "expected phase `{phase_name}` in {args:?}, got: {phases:?}"
            );
        }
    }

    assert_eq!(
        dump_sqlite_cache(&traced.project),
        dump_sqlite_cache(&untraced.project),
        "SQLite cache contents must stay identical with LEKALO_TIMINGS=1"
    );
}

#[test]
fn timings_file_preserves_error_stderr_and_ignores_unwritable_path() {
    let sandbox = Sandbox::new("file-mode");
    let trace_file = sandbox.root.join("trace-out.json");
    let trace_file_str = trace_file.to_string_lossy().into_owned();

    let plain_err = sandbox.run(&["--json", "validate", "--project", "does-not-exist"], &[]);
    let timed_err = sandbox.run(
        &["--json", "validate", "--project", "does-not-exist"],
        &[("LEKALO_TIMINGS_FILE", trace_file_str.as_str())],
    );

    assert_ne!(plain_err.status.code(), Some(0));
    assert_eq!(timed_err.status.code(), plain_err.status.code());
    assert_eq!(timed_err.stdout, plain_err.stdout);
    assert_eq!(timed_err.stderr, plain_err.stderr);

    let file_text = std::fs::read_to_string(&trace_file).expect("timing file written");
    let parsed: Value = serde_json::from_str(file_text.trim()).expect("valid json trace");
    assert_eq!(parsed["schema"], "lekalo.timings/v1");
    assert_eq!(parsed["command"], "validate");
    assert_eq!(
        parsed["exit_code"].as_u64(),
        plain_err.status.code().map(|code| code as u64)
    );

    // Pointing LEKALO_TIMINGS_FILE at an existing directory must never fail the command.
    let dir_str = sandbox.root.to_string_lossy().into_owned();
    let plain_ok = sandbox.run(&["--json", "--no-cache", "load"], &[]);
    let bad_path = sandbox.run(
        &["--json", "--no-cache", "load"],
        &[("LEKALO_TIMINGS_FILE", dir_str.as_str())],
    );
    assert_eq!(plain_ok.status.code(), Some(0));
    assert_eq!(bad_path.status.code(), Some(0));
    assert_eq!(bad_path.stdout, plain_ok.stdout);
    assert_eq!(bad_path.stderr, plain_ok.stderr);
}
