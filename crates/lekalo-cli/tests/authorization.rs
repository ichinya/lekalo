//! Issue #25 CLI tests for the authorization review handoff: strict
//! coverage blocks, malformed documents, profile separation, output
//! determinism, and the version custody probe.
//!
//! Every child chdir runs through the alias-free temp spelling: GitHub's
//! Windows runners export `%TEMP%` with the 8.3 profile alias and the
//! selection policy denies alias spellings before any command logic.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FIXTURES: &str = "tests/fixtures/authorization";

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

fn workspace_root() -> PathBuf {
    alias_free_path(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../"))
}

fn run_validate(fixture: &str, strict: bool) -> Output {
    let root = workspace_root();
    let project = format!("{FIXTURES}/{fixture}");
    let mut args = vec!["validate", "--json", "--project", project.as_str()];
    if strict {
        args.push("--strict");
    }
    lekalo_in(&root, &args)
}

/// The version custody probe: the binary is exactly the prospective
/// product candidate.
#[test]
fn the_version_is_the_prospective_product_version() {
    let root = workspace_root();
    let human = lekalo_in(&root, &["--version"]);
    assert_eq!(exit_code(&human), 0);
    assert_eq!(
        stdout_text(&human).trim(),
        format!("lekalo {}", env!("CARGO_PKG_VERSION"))
    );
    let json = lekalo_in(&root, &["--json", "--version"]);
    assert_eq!(exit_code(&json), 0);
    assert_eq!(
        stdout_text(&json).trim(),
        format!(
            "{{\n  \"status\": \"valid\",\n  \"version\": \"{}\"\n}}",
            env!("CARGO_PKG_VERSION")
        )
    );
}

/// The fully covered tenant project passes strict review with exit 0,
/// byte-identical across reruns.
#[test]
fn covered_project_passes_strict_and_is_byte_identical_across_reruns() {
    let first = run_validate("planner", true);
    assert_eq!(exit_code(&first), 0, "stdout: {}", stdout_text(&first));
    assert!(stderr_text(&first).is_empty());
    let second = run_validate("planner", true);
    assert_eq!(stdout_text(&first), stdout_text(&second), "determinism");
}

/// Strict blocks a project with protected effects but no authorization
/// document at all (exit 3, denied).
#[test]
fn strict_blocks_protected_effects_without_authorization_document() {
    let output = run_validate("noauth", true);
    assert_eq!(exit_code(&output), 3, "stdout: {}", stdout_text(&output));
    let text = stdout_text(&output);
    assert!(
        text.contains("\"status\": \"denied\""),
        "denied envelope: {text}"
    );
    assert!(
        text.contains("authorization.effect-unprotected"),
        "rule id: {text}"
    );
    let again = run_validate("noauth", true);
    assert_eq!(stdout_text(&output), stdout_text(&again), "determinism");
}

/// Strict blocks partial adapter mapping evidence (exit 3).
#[test]
fn strict_blocks_partial_mapping_evidence() {
    let output = run_validate("mapping-partial", true);
    assert_eq!(exit_code(&output), 3, "stdout: {}", stdout_text(&output));
    let text = stdout_text(&output);
    assert!(
        text.contains("authorization.mapping-stale"),
        "rule id: {text}"
    );
}

/// Strict blocks a stale model pin (exit 3).
#[test]
fn strict_blocks_stale_model_reference() {
    let output = run_validate("stale", true);
    assert_eq!(exit_code(&output), 3, "stdout: {}", stdout_text(&output));
    assert!(stdout_text(&output).contains("authorization.mapping-stale"));
}

/// Strict blocks an uncovered project (exit 3); the same project passes
/// the default profile — the documented profile separation.
#[test]
fn profile_separation_blocks_only_under_strict() {
    let strict = run_validate("uncovered", true);
    assert_eq!(
        exit_code(&strict),
        3,
        "strict blocks: {}",
        stdout_text(&strict)
    );
    let default = run_validate("uncovered", false);
    assert_eq!(
        exit_code(&default),
        0,
        "default advisory: {}",
        stdout_text(&default)
    );
}

/// A malformed document is invalid (exit 1) in both profiles, and the
/// failure is deterministic.
#[test]
fn malformed_authorization_document_is_invalid_in_both_profiles() {
    for strict in [true, false] {
        let output = run_validate("malformed", strict);
        assert_eq!(exit_code(&output), 1, "strict={strict}");
        let text = stderr_text(&output);
        assert!(
            text.contains("authorization.document-invalid"),
            "rule id: {text}"
        );
        assert!(
            text.contains("authorization.actor-invalid"),
            "actor rule id: {text}"
        );
        let again = run_validate("malformed", strict);
        assert_eq!(stderr_text(&output), stderr_text(&again), "determinism");
    }
}

/// A hostile non-object `ownership` entry fails closed as the registered
/// `authorization.policy-invalid` diagnostic (LEK-AUTH-004) with exit 1
/// in both profiles — never a process panic (exit 101). Regression for
/// the parser branch that re-evaluated the `Option` it had just found
/// empty and crashed on any non-mapping ownership item.
#[test]
fn hostile_non_object_ownership_entry_is_invalid_not_a_panic() {
    for strict in [true, false] {
        let output = run_validate("ownership-shape", strict);
        assert_eq!(exit_code(&output), 1, "strict={strict}");
        let text = stderr_text(&output);
        assert!(!text.contains("panicked"), "no panic allowed: {text}");
        assert!(
            text.contains("authorization.policy-invalid"),
            "rule id: {text}"
        );
        assert!(text.contains("LEK-AUTH-004"), "code: {text}");
        assert!(
            text.contains("ownership-shape"),
            "bounded detail tag: {text}"
        );
        assert!(
            !text.contains("not-an-object"),
            "zero attacker-controlled echo: {text}"
        );
        let again = run_validate("ownership-shape", strict);
        assert_eq!(stderr_text(&output), stderr_text(&again), "determinism");
    }
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create sandbox dir");
    for entry in std::fs::read_dir(from).expect("read fixture dir") {
        let entry = entry.expect("fixture entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("entry type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

/// Regression for #333: Model 1.3.6 projects (including `base: integer`)
/// pass `lekalo validate --strict` with `lekalo/authorization.yaml` pinning
/// `model_ref.schema_version: "1.3.6"` and the compiled IR digest under both
/// `lekalo/authorization/v0.2.16` and `lekalo/authorization/v1.3.6`, while
/// still failing closed on stale model pins (`LEK-AUTH-010`) and unknown
/// model versions (`LEK-AUTH-001`).
#[test]
fn model_1_3_6_passes_strict_authorization_and_refuses_stale_or_unknown_model_version() {
    let target_dir = workspace_root().join("target");
    let sandbox = target_dir.join(format!("auth-136-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sandbox);
    let project_dir = sandbox.join("proj");
    copy_tree(
        &workspace_root().join(FIXTURES).join("planner"),
        &project_dir,
    );

    // Upgrade every canonical model document to schema_version 1.3.6 and add
    // a Model 1.3.6 `base: integer` scalar.
    for rel in [
        "lekalo/project.yaml",
        "lekalo/modules/planner/module.yaml",
        "lekalo/modules/planner/entities.yaml",
        "lekalo/modules/planner/commands.yaml",
        "lekalo/modules/planner/queries.yaml",
        "lekalo/modules/planner/policies.yaml",
    ] {
        let path = project_dir.join(rel);
        let text = std::fs::read_to_string(&path).expect("read yaml");
        let mut updated = text.replace("schema_version: \"0.2.16\"", "schema_version: \"1.3.6\"");
        if rel == "lekalo/modules/planner/entities.yaml" {
            updated.push_str(
                "\n  - id: planner.priority\n    kind: scalar\n    version: 1\n    base: integer\n",
            );
        }
        std::fs::write(&path, updated).expect("write upgraded yaml");
    }

    // Without authorization.yaml, strict blocks with LEK-AUTH-009.
    let auth_path = project_dir.join("lekalo/authorization.yaml");
    let original_auth = std::fs::read_to_string(&auth_path).expect("read authorization.yaml");
    std::fs::remove_file(&auth_path).expect("remove authorization.yaml");
    let no_auth = lekalo_in(
        &sandbox,
        &["validate", "--strict", "--json", "--project", "proj"],
    );
    assert_eq!(exit_code(&no_auth), 3, "stdout: {}", stdout_text(&no_auth));
    assert!(stdout_text(&no_auth).contains("LEK-AUTH-009"));

    // Load IR and compute the canonical IR digest.
    let loaded = lekalo_in(&sandbox, &["load", "--ir", "--json", "--project", "proj"]);
    assert_eq!(exit_code(&loaded), 0, "stderr: {}", stderr_text(&loaded));
    let loaded_json: serde_json::Value =
        serde_json::from_str(&stdout_text(&loaded)).expect("load json");
    assert_eq!(loaded_json["ir"]["modelVersion"], "1.3.6");
    let canonical_ir = serde_json::to_string(&loaded_json["ir"]).expect("canonical ir json");
    let ir_digest = format!(
        "sha256:{}",
        lekalo_core::digest::sha256_hex(canonical_ir.as_bytes())
    );

    let replace_model_ref = |base: &str, model_version: &str, digest: &str| {
        base.replace(
            "  schema_version: \"0.2.16\"",
            &format!("  schema_version: \"{model_version}\""),
        )
        .replace(
            "  ir_digest: \"sha256:e909626a8419929d0515ce0545240e638eeed6c425f362853475f087e15ca58a\"",
            &format!("  ir_digest: \"{digest}\""),
        )
    };

    // 1. Existing v0.2.16 authorization document with model_ref 1.3.6 passes strict.
    std::fs::write(
        &auth_path,
        replace_model_ref(&original_auth, "1.3.6", &ir_digest),
    )
    .expect("write v0.2.16 auth");
    let pass_v0216 = lekalo_in(
        &sandbox,
        &["validate", "--strict", "--json", "--project", "proj"],
    );
    assert_eq!(
        exit_code(&pass_v0216),
        0,
        "v0.2.16 stdout: {} stderr: {}",
        stdout_text(&pass_v0216),
        stderr_text(&pass_v0216)
    );

    // 2. Additive v1.3.6 authorization document with model_ref 1.3.6 passes strict.
    let v136_auth = replace_model_ref(&original_auth, "1.3.6", &ir_digest)
        .replace(
            "lekalo/authorization/v0.2.16",
            "lekalo/authorization/v1.3.6",
        )
        .replace(
            "dev.lekalo.authorization@0.2.16",
            "dev.lekalo.authorization@1.3.6",
        );
    std::fs::write(&auth_path, &v136_auth).expect("write v1.3.6 auth");
    let pass_v136 = lekalo_in(
        &sandbox,
        &["validate", "--strict", "--json", "--project", "proj"],
    );
    assert_eq!(
        exit_code(&pass_v136),
        0,
        "v1.3.6 stdout: {} stderr: {}",
        stdout_text(&pass_v136),
        stderr_text(&pass_v136)
    );

    // 3. Stale model_ref.schema_version ("0.2.16" against 1.3.6 IR) still denies with LEK-AUTH-010.
    std::fs::write(
        &auth_path,
        replace_model_ref(&original_auth, "0.2.16", &ir_digest),
    )
    .expect("write stale version auth");
    let stale_version = lekalo_in(
        &sandbox,
        &["validate", "--strict", "--json", "--project", "proj"],
    );
    assert_eq!(
        exit_code(&stale_version),
        3,
        "stdout: {}",
        stdout_text(&stale_version)
    );
    assert!(stdout_text(&stale_version).contains("LEK-AUTH-010"));
    assert!(stdout_text(&stale_version).contains("stale-model"));

    // 4. Stale ir_digest with model_ref 1.3.6 still denies with LEK-AUTH-010.
    let wrong_digest = format!("sha256:{}", "0".repeat(64));
    std::fs::write(
        &auth_path,
        replace_model_ref(&original_auth, "1.3.6", &wrong_digest),
    )
    .expect("write stale digest auth");
    let stale_digest = lekalo_in(
        &sandbox,
        &["validate", "--strict", "--json", "--project", "proj"],
    );
    assert_eq!(
        exit_code(&stale_digest),
        3,
        "stdout: {}",
        stdout_text(&stale_digest)
    );
    assert!(stdout_text(&stale_digest).contains("LEK-AUTH-010"));

    // 5. Unknown model_ref.schema_version fails parse with exit 1 and LEK-AUTH-001 (model-version).
    std::fs::write(
        &auth_path,
        replace_model_ref(&original_auth, "9.9.9", &ir_digest),
    )
    .expect("write unknown version auth");
    let unknown_version = lekalo_in(
        &sandbox,
        &["validate", "--strict", "--json", "--project", "proj"],
    );
    assert_eq!(
        exit_code(&unknown_version),
        1,
        "stderr: {}",
        stderr_text(&unknown_version)
    );
    assert!(stderr_text(&unknown_version).contains("LEK-AUTH-001"));
    assert!(stderr_text(&unknown_version).contains("model-version"));

    let _ = std::fs::remove_dir_all(&sandbox);
}
