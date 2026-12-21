//! Issue #92 CLI tests for the doctor/status/readiness family: the
//! read-only reports over the hermetic planner fixture, the stable exit
//! policy, state classification (fresh vs degraded vs blocked), the
//! `--fix` recipe preview, the `--trace` HLV evidence handoff, and the
//! read-only guarantee.
//!
//! Every run happens in a fresh copy of the hermetic planner fixture
//! under the crate's `target/` tree, reached through the alias-free
//! temp spelling (the selection policy denies alias spellings).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FIXTURE: &str = "tests/fixtures/loader/valid-direct-visibility";
const TRACE: &str = "tests/fixtures/trace/full.trace.json";

fn lekalo_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .args(args)
        .current_dir(alias_free_path(dir))
        .env_remove("LEKALO_PROJECT")
        .output()
        .expect("run the real lekalo binary")
}

/// The selection policy denies alias-spelled working directories
/// (`structure.selection-alias`) before any command logic runs; chdir
/// the child into the resolved spelling, stripped of the `\\?\` verbatim
/// prefix `canonicalize` produces on Windows.
fn alias_free_path(path: &Path) -> PathBuf {
    let canonical = path.canonicalize().expect("fixture path must exist");
    #[cfg(windows)]
    match canonical.to_string_lossy().strip_prefix(r"\\?\") {
        // `\\?\C:\...` -> `C:\...`; UNC (`\\?\UNC\...`) stays verbatim.
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => canonical,
    }
    #[cfg(not(windows))]
    canonical
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout utf8")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr utf8")
}

fn exit_code(output: &Output) -> u8 {
    output.status.code().expect("exit code") as u8
}

static NEXT_CASE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fresh copy of the fixture with a created lock; the reported verdict
/// is then deterministic modulo the optional HLV evidence.
fn locked_fixture_copy(tag: &str) -> PathBuf {
    let dir = fixture_copy(tag);
    let output = lekalo_in(&dir, &["lock"]);
    assert_eq!(exit_code(&output), 0, "lock creation succeeds");
    dir
}

fn fixture_copy(tag: &str) -> PathBuf {
    let id = NEXT_CASE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + u64::from(std::process::id())
        + u64::from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .subsec_nanos(),
        );
    let dir = std::env::current_dir()
        .expect("cwd")
        .join("target")
        .join("doctor-cli-tests")
        .join(format!("{tag}-{id}"));
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../")
            .join(FIXTURE),
        &dir,
    );
    dir
}

fn copy_dir(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("create target dir");
    for entry in std::fs::read_dir(source).expect("read source") {
        let entry = entry.expect("entry");
        let target_path = target.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_dir(&entry.path(), &target_path);
        } else {
            std::fs::copy(entry.path(), target_path).expect("copy file");
        }
    }
}

/// The fingerprint of every path and length under one directory.
fn fingerprint(dir: &Path) -> Vec<(String, u64)> {
    let mut entries = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<(String, u64)>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let name = path
                .strip_prefix(dir)
                .expect("relative")
                .to_string_lossy()
                .to_string();
            if path.is_dir() {
                out.push((name.clone(), 0));
                walk(&path, out);
            } else {
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                out.push((name, len));
            }
        }
    }
    walk(dir, &mut entries);
    entries.sort();
    entries
}

#[test]
fn doctor_reports_the_fresh_fixture_without_mutating_it() {
    let dir = locked_fixture_copy("ready");
    let trace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../")
        .join(TRACE);
    let trace = trace.to_string_lossy().replace('\\', "/");
    let before = fingerprint(&dir);
    let output = lekalo_in(
        &dir,
        &["--json", "doctor", "--trace", &trace, "--project", "."],
    );
    // The stable exit policy: a produced report is valid, exit 0, stdout.
    assert_eq!(exit_code(&output), 0);
    assert!(stderr_text(&output).is_empty());
    let json = stdout_text(&output);
    let document: serde_json::Value = serde_json::from_str(&json).expect("wire document parses");
    assert_eq!(document["status"], "valid");
    assert_eq!(document["schemaVersion"], "lekalo/doctor/v0.3.2");
    assert_eq!(document["identity"], "dev.lekalo.doctor@0.3.2");
    assert_eq!(document["report"], "doctor");
    assert_eq!(document["productVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(document["verdict"], "ready");
    assert_eq!(document["revisions"]["lock"]["state"], "fresh");
    assert_eq!(document["revisions"]["model"]["version"], "0.2.16");
    // The exact model/lock revisions are pinned by the fixture bytes.
    let lock_digest = document["revisions"]["lock"]["digest"].as_str().unwrap();
    assert!(lock_digest.starts_with("sha256:"));
    assert_eq!(lock_digest.len(), "sha256:".len() + 64);
    // Every check of the closed panel is present, exactly once, sorted.
    let ids: Vec<&str> = document["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|check| check["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            "adapters.inventory",
            "adapters.trust",
            "artifacts.drift",
            "bindings.freshness",
            "cache.health",
            "capabilities.profiles",
            "classification.attachment",
            "fs.confinement",
            "integrations.hlv",
            "lock.freshness",
            "model.references",
            "model.version",
            "platform.limits",
            "project.root",
            "tools.gates",
        ]
    );
    let after = fingerprint(&dir);
    assert_eq!(before, after, "doctor never mutates the project");
}

#[test]
fn missing_optional_hlv_degrades_but_is_not_a_core_failure() {
    let dir = locked_fixture_copy("hlv");
    let output = lekalo_in(&dir, &["doctor", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    assert!(stdout_text(&output).starts_with("doctor degraded"));
    // With the trace evidence supplied the same project reports ready.
    let trace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../")
        .join(TRACE);
    let trace = trace.to_string_lossy().replace('\\', "/");
    let output = lekalo_in(&dir, &["doctor", "--trace", &trace, "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    assert!(stdout_text(&output).starts_with("doctor ready"));
}

#[test]
fn stale_states_are_distinguished_per_check() {
    // No lock: the lock check is degraded-absent, the artifact check is
    // unknown (it cannot run without a lock) and names its next action.
    let dir = fixture_copy("absent");
    let output = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    let checks = document["checks"].as_array().unwrap();
    let lock = checks.iter().find(|c| c["id"] == "lock.freshness").unwrap();
    assert_eq!(lock["state"], "degraded");
    assert_eq!(lock["reason"], "absent");
    assert_eq!(lock["nextAction"], "create-lock");
    assert_eq!(lock["diagnostics"][0], "lock.missing");
    let artifacts = checks
        .iter()
        .find(|c| c["id"] == "artifacts.drift")
        .unwrap();
    assert_eq!(artifacts["state"], "unknown");
    assert_eq!(artifacts["reason"], "no-lock");
    // A fresh lock distinguishes: fresh, not absent.
    let dir = locked_fixture_copy("fresh");
    let output = lekalo_in(&dir, &["--json", "status", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    assert_eq!(document["report"], "status");
    assert_eq!(document["verdict"], "ready");
    assert_eq!(document["revisions"]["lock"]["state"], "fresh");
    let cache = document["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "cache.health")
        .unwrap();
    assert_eq!(cache["state"], "ok");
    assert_eq!(cache["reason"], "missing", "an absent cache is healthy");
    // A drifted request digest is stale: the revisions block and the
    // status human line both spell `stale`, never `fresh`.
    let dir = locked_fixture_copy("stale-lock");
    let lock_path = dir.join("lekalo.lock");
    let text = String::from_utf8(std::fs::read(&lock_path).expect("lock bytes")).expect("utf8");
    const MARKER: &str = "\"request_digest\":\"sha256:";
    let start = text.find(MARKER).expect("request digest field") + MARKER.len();
    let stale = format!(
        "{}{}{}",
        &text[..start],
        "0".repeat(64),
        &text[start + 64..]
    );
    std::fs::write(&lock_path, stale).expect("drift written");
    let output = lekalo_in(&dir, &["--json", "status", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    assert_eq!(document["verdict"], "degraded");
    assert_eq!(document["revisions"]["lock"]["state"], "stale");
    let checks = document["checks"].as_array().unwrap();
    let lock = checks.iter().find(|c| c["id"] == "lock.freshness").unwrap();
    assert_eq!(lock["state"], "degraded");
    assert_eq!(lock["reason"], "stale");
    assert_eq!(lock["nextAction"], "preview-lock-update");
    assert_eq!(lock["diagnostics"][0], "lock.stale");

    // A schema-invalid lock surface exists: the revisions block records
    // `invalid` — never `absent` — and the check keeps the preserved
    // lock rule.
    let dir = locked_fixture_copy("invalid-lock");
    std::fs::write(dir.join("lekalo.lock"), b"{}").expect("invalid lock written");
    let output = lekalo_in(&dir, &["--json", "status", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    assert_eq!(document["verdict"], "blocked");
    assert_eq!(document["revisions"]["lock"]["state"], "invalid");
    let checks = document["checks"].as_array().unwrap();
    let lock = checks.iter().find(|c| c["id"] == "lock.freshness").unwrap();
    assert_eq!(lock["state"], "unknown");
    assert_eq!(lock["diagnostics"][0], "lock.schema-invalid");
}

#[test]
fn fix_previews_recipes_and_writes_nothing() {
    let dir = fixture_copy("fix");
    let before = fingerprint(&dir);
    let output = lekalo_in(&dir, &["--json", "doctor", "--fix", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    let recipes = document["recipes"].as_array().expect("--fix lists recipes");
    assert!(
        recipes
            .iter()
            .any(|recipe| recipe["id"] == "create-lock" && recipe["mutating"] == true),
        "the absent lock names its mutating recipe as advice"
    );
    assert!(fingerprint(&dir) == before, "--fix writes nothing");
}

#[test]
fn readiness_phases_gate_the_required_checks() {
    let dir = fixture_copy("phases");
    // Model phase: only optional checks fail here (no lock, no HLV).
    let output = lekalo_in(&dir, &["readiness", "--phase", "model", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    assert!(stdout_text(&output).starts_with("readiness model degraded"));
    // The `done` alias is accepted and normalizes to release.
    let output = lekalo_in(&dir, &["readiness", "--phase", "done", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    assert!(stdout_text(&output).starts_with("readiness release blocked"));
    // An unknown phase is the stable usage failure, not a panic.
    let output = lekalo_in(&dir, &["readiness", "--phase", "ship", "--project", "."]);
    assert_eq!(exit_code(&output), 1);
    assert!(stderr_text(&output).contains("LEK-CLI-001"));
}

#[test]
fn a_project_with_targets_but_no_adapters_is_a_blocker_with_next_action() {
    let dir = locked_fixture_copy("targets");
    std::fs::create_dir_all(dir.join("lekalo/targets")).expect("targets home");
    std::fs::write(
        dir.join("lekalo/targets/render.yaml"),
        "kind: target\nid: render\n",
    )
    .expect("target file");
    let output = lekalo_in(
        &dir,
        &[
            "--json",
            "readiness",
            "--phase",
            "generate",
            "--project",
            ".",
        ],
    );
    assert_eq!(exit_code(&output), 0, "the report is still the product");
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    assert_eq!(document["phase"], "generate");
    assert_eq!(document["verdict"], "blocked");
    let checks = document["checks"].as_array().unwrap();
    let adapters = checks
        .iter()
        .find(|c| c["id"] == "adapters.inventory")
        .unwrap();
    assert_eq!(adapters["state"], "blocked");
    assert_eq!(adapters["reason"], "targets-without-adapters");
    assert_eq!(adapters["nextAction"], "resolve-adapters");
    assert_eq!(adapters["required"], true);
    let capabilities = checks
        .iter()
        .find(|c| c["id"] == "capabilities.profiles")
        .unwrap();
    assert_eq!(capabilities["reason"], "targets-without-profile");
}

#[test]
fn a_broken_project_reports_blocked_structure_without_panicking() {
    let dir = fixture_copy("broken");
    std::fs::remove_dir_all(dir.join("lekalo")).expect("remove the model home");
    let output = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&output), 0, "a produced report is valid");
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    assert_eq!(document["verdict"], "blocked");
    let checks = document["checks"].as_array().unwrap();
    // The selection itself still resolves; the missing model home fails
    // the model checks with the preserved structure refusal.
    let version = checks.iter().find(|c| c["id"] == "model.version").unwrap();
    assert_eq!(version["state"], "unknown");
    let diagnostics = version["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|id| id.as_str().unwrap().starts_with("structure.")),
        "the structure refusal is preserved"
    );
    let references = checks
        .iter()
        .find(|c| c["id"] == "model.references")
        .unwrap();
    assert_eq!(references["state"], "blocked");
    assert!(references["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|id| id.as_str().unwrap().starts_with("structure.")));
    assert!(!document["revisions"]["git"]["commit"].is_null());
    assert_eq!(document["revisions"]["model"]["state"], "unknown");
    assert_eq!(document["revisions"]["lock"]["state"], "absent");
}

#[test]
fn platform_notes_cover_the_running_platform() {
    let dir = fixture_copy("platform");
    let output = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&output), 0);
    let document: serde_json::Value =
        serde_json::from_str(&stdout_text(&output)).expect("document parses");
    let checks = document["checks"].as_array().unwrap();
    let platform = checks
        .iter()
        .find(|c| c["id"] == "platform.limits")
        .unwrap();
    let notes: Vec<&str> = platform["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note.as_str().unwrap())
        .collect();
    let grammar_ok = notes.contains(&"posix-path-syntax") || notes.contains(&"windows-path-syntax");
    let case_ok = notes.contains(&"case-sensitive-filesystem")
        || notes.contains(&"case-insensitive-filesystem");
    assert!(
        grammar_ok,
        "path-grammar diagnostics are covered: {notes:?}"
    );
    assert!(
        case_ok,
        "case-sensitivity diagnostics are covered: {notes:?}"
    );
    #[cfg(target_os = "windows")]
    assert!(notes.contains(&"symlink-privilege-required"));
}

#[test]
fn doctor_reports_packs_inventory_digests_and_mismatches_under_1_3_7() {
    use serde_json::json;

    let dir = locked_fixture_copy("packs-1-3-7");

    // 1. Pack-free baseline stays on `lekalo/doctor/v0.3.2` with no `packs` section,
    // and `validate --strict` output is recorded before adding any packs.
    let baseline_validate = lekalo_in(&dir, &["--json", "validate", "--strict", "--project", "."]);
    assert_eq!(
        exit_code(&baseline_validate),
        0,
        "{}",
        stderr_text(&baseline_validate)
    );
    let baseline_doctor = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&baseline_doctor), 0);
    let baseline_doc: serde_json::Value =
        serde_json::from_str(&stdout_text(&baseline_doctor)).expect("baseline doctor parses");
    assert_eq!(baseline_doc["schemaVersion"], "lekalo/doctor/v0.3.2");
    assert!(baseline_doc.get("packs").is_none());

    // 2. Add a project JSON schema (`lekalo/contracts/action/1.0.0.schema.json`) AND
    // a pinned evidence package (`lekalo.evidence.json` + `bindings.json`).
    let schema_dir = dir.join("lekalo/contracts/action");
    std::fs::create_dir_all(&schema_dir).expect("contracts dir");
    let schema_file = schema_dir.join("1.0.0.schema.json");
    let schema_bytes =
        br#"{"type":"object","required":["id"],"properties":{"id":{"type":"string"}}}"#;
    std::fs::write(&schema_file, schema_bytes).expect("write project schema");
    let expected_schema_digest = lekalo_core::runtime::digest(schema_bytes);

    let pkg_dir = dir.join("demo-evidence");
    std::fs::create_dir_all(&pkg_dir).expect("evidence package dir");
    let manifest = serde_json::to_vec(&json!({
        "schema": "lekalo/package/v1",
        "id": "demo-evidence",
        "version": "1.0.0",
        "kind": "evidence",
        "files": ["payload.schema.json", "bindings.json"]
    }))
    .unwrap();
    let payload_schema = serde_json::to_vec(&json!({
        "type": "object",
        "required": ["id"],
        "properties": {"id": {"type": "string"}}
    }))
    .unwrap();
    let binding_rule = serde_json::to_vec(&json!({
        "schema": "lekalo/evidence-binding-rules/v1.3.1",
        "kind": "command",
        "identity": ["id"],
        "match": {"id": "id"},
        "source_roles": ["subject"]
    }))
    .unwrap();
    std::fs::write(pkg_dir.join("lekalo.package.json"), &manifest).unwrap();
    std::fs::write(pkg_dir.join("payload.schema.json"), &payload_schema).unwrap();
    std::fs::write(pkg_dir.join("bindings.json"), &binding_rule).unwrap();
    let payload_digest = lekalo_core::runtime::digest(&payload_schema);
    let inventory = json!({
        "lekalo.package.json": lekalo_core::runtime::digest(&manifest),
        "payload.schema.json": payload_digest,
        "bindings.json": lekalo_core::runtime::digest(&binding_rule),
    });
    let package_digest = lekalo_core::runtime::digest(&serde_json::to_vec(&inventory).unwrap());
    let dummy_digest = lekalo_core::runtime::digest(b"offline-doctor");
    let evidence_config = json!({
        "schema": "lekalo/evidence-config/v1",
        "scans": [{
            "target": "example",
            "producer": {"id": "example", "version": "1.0.0", "digest": dummy_digest},
            "entry_digest": dummy_digest,
            "program_digest": dummy_digest,
            "families": {
                "actions": {
                    "source": "path:demo-evidence",
                    "package_digest": package_digest,
                    "schema_digest": payload_digest
                }
            }
        }]
    });
    std::fs::write(
        dir.join("lekalo.evidence.json"),
        serde_json::to_vec(&evidence_config).unwrap(),
    )
    .unwrap();

    // Before refreshing `lekalo.lock`, doctor detects unpinned project schemas under 1.3.7
    // without mutating disk, and `--fix` previews the `verify-packs` recipe.
    let before = fingerprint(&dir);
    let blocked_out = lekalo_in(&dir, &["--json", "doctor", "--fix", "--project", "."]);
    assert_eq!(exit_code(&blocked_out), 0);
    let blocked_doc: serde_json::Value =
        serde_json::from_str(&stdout_text(&blocked_out)).expect("blocked doctor parses");
    assert_eq!(blocked_doc["schemaVersion"], "lekalo/doctor/v1.3.7");
    assert_eq!(blocked_doc["identity"], "dev.lekalo.doctor@1.3.7");
    assert_eq!(blocked_doc["verdict"], "blocked");
    assert_eq!(blocked_doc["packs"]["runtime"]["state"], "not-configured");
    assert_eq!(blocked_doc["packs"]["evidence"]["state"], "valid");
    assert_eq!(
        blocked_doc["packs"]["evidence"]["scans"][0]["families"]["actions"]["packageDigest"],
        package_digest
    );
    assert_eq!(
        blocked_doc["packs"]["evidence"]["scans"][0]["families"]["actions"]["bindingRule"],
        true
    );
    assert_eq!(blocked_doc["packs"]["projectSchemas"]["state"], "blocked");
    let packs_check = blocked_doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "packs.consistency")
        .expect("packs.consistency check present");
    assert_eq!(packs_check["state"], "blocked");
    assert_eq!(packs_check["nextAction"], "verify-packs");
    assert!(blocked_doc["recipes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "verify-packs" && r["mutating"] == false));
    assert_eq!(fingerprint(&dir), before, "doctor --fix never mutates disk");

    // 3. Pin `lekalo/contracts/` via `lekalo lock`: `packs.consistency` turns `ok` and
    // lists the pinned project schema id & digest.
    std::fs::remove_file(dir.join("lekalo.lock")).unwrap();
    let relock = lekalo_in(&dir, &["lock"]);
    assert_eq!(exit_code(&relock), 0, "{}", stderr_text(&relock));
    let clean_out = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&clean_out), 0);
    let clean_doc: serde_json::Value =
        serde_json::from_str(&stdout_text(&clean_out)).expect("clean doctor parses");
    assert_eq!(clean_doc["schemaVersion"], "lekalo/doctor/v1.3.7");
    assert_eq!(clean_doc["packs"]["projectSchemas"]["state"], "pinned");
    assert_eq!(
        clean_doc["packs"]["projectSchemas"]["schemas"][0]["id"],
        "action@1.0.0"
    );
    assert_eq!(
        clean_doc["packs"]["projectSchemas"]["schemas"][0]["digest"],
        expected_schema_digest
    );
    let ok_check = clean_doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "packs.consistency")
        .unwrap();
    assert_eq!(ok_check["state"], "ok");
    assert_eq!(ok_check["reason"], "consistent");

    // 4. Tamper the evidence package `bindings.json`: doctor reports blocked evidence pin
    // mismatch with `runtime.refused`, and `lekalo explain` covers all emitted rule codes.
    std::fs::write(pkg_dir.join("bindings.json"), b"{}").unwrap();
    let drifted_out = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&drifted_out), 0);
    let drifted_doc: serde_json::Value =
        serde_json::from_str(&stdout_text(&drifted_out)).expect("drifted doctor parses");
    assert_eq!(drifted_doc["verdict"], "blocked");
    assert_eq!(drifted_doc["packs"]["evidence"]["state"], "blocked");
    assert_eq!(
        drifted_doc["packs"]["evidence"]["reason"],
        "evidence-package-invalid"
    );
    let drifted_check = drifted_doc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "packs.consistency")
        .unwrap();
    assert_eq!(drifted_check["state"], "blocked");
    assert!(drifted_check["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|id| id == "runtime.refused"));

    // 5. Re-pin with an invalid binding rule (`evidence-binding-rule-invalid`) and
    // with a missing payload field (`evidence-binding-payload-field`) — distinct reasons.
    let repin_evidence = |binding_bytes: &[u8]| {
        std::fs::write(pkg_dir.join("bindings.json"), binding_bytes).unwrap();
        let inv = json!({
            "lekalo.package.json": lekalo_core::runtime::digest(&manifest),
            "payload.schema.json": payload_digest,
            "bindings.json": lekalo_core::runtime::digest(binding_bytes),
        });
        let pkg_dig = lekalo_core::runtime::digest(&serde_json::to_vec(&inv).unwrap());
        let cfg = json!({
            "schema": "lekalo/evidence-config/v1",
            "scans": [{
                "target": "example",
                "producer": {"id": "example", "version": "1.0.0", "digest": dummy_digest},
                "entry_digest": dummy_digest,
                "program_digest": dummy_digest,
                "families": {
                    "actions": {
                        "source": "path:demo-evidence",
                        "package_digest": pkg_dig,
                        "schema_digest": payload_digest
                    }
                }
            }]
        });
        std::fs::write(
            dir.join("lekalo.evidence.json"),
            serde_json::to_vec(&cfg).unwrap(),
        )
        .unwrap();
    };
    repin_evidence(b"{}");
    let invalid_rule_out = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&invalid_rule_out), 0);
    let invalid_rule_doc: serde_json::Value =
        serde_json::from_str(&stdout_text(&invalid_rule_out)).unwrap();
    assert_eq!(invalid_rule_doc["verdict"], "blocked");
    assert_eq!(
        invalid_rule_doc["packs"]["evidence"]["reason"],
        "evidence-binding-rule-invalid"
    );

    let missing_field_rule = serde_json::to_vec(&json!({
        "schema": "lekalo/evidence-binding-rules/v1.3.1",
        "kind": "command",
        "identity": ["missing_field"],
        "match": {"id": "missing_field"},
        "source_roles": ["subject"]
    }))
    .unwrap();
    repin_evidence(&missing_field_rule);
    let missing_field_out = lekalo_in(&dir, &["--json", "doctor", "--project", "."]);
    assert_eq!(exit_code(&missing_field_out), 0);
    let missing_field_doc: serde_json::Value =
        serde_json::from_str(&stdout_text(&missing_field_out)).unwrap();
    assert_eq!(missing_field_doc["verdict"], "blocked");
    assert_eq!(
        missing_field_doc["packs"]["evidence"]["reason"],
        "evidence-binding-payload-field"
    );

    for code in [
        "runtime.refused",
        "runtime.incompatible",
        "runtime.rule-failed",
        "lock.digest-mismatch",
        "structure.path-link",
    ] {
        let explained = lekalo_in(&dir, &["--json", "explain", code]);
        assert_eq!(
            exit_code(&explained),
            0,
            "explain {code} failed: {}",
            stderr_text(&explained)
        );
    }
}
