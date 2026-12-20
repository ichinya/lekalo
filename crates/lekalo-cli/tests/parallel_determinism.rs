//! Issue #208 CLI determinism tests: verifies that `LEKALO_JOBS=1,2,4,8`
//! produce byte-identical stdout, stderr, exit codes, and diagnostics across
//! valid multi-module projects, multi-error invalid projects, warm/cold SQLite
//! cache runs, and observed binding freshness checks.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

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

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(path, content).expect("write file");
}

fn sha256_prefixed(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

struct Sandbox {
    root: PathBuf,
    project: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let unique = NEXT_SANDBOX.fetch_add(1, Ordering::SeqCst);
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let root = target.join(format!(
            "parallel-cli-{tag}-{}-{unique}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("proj");
        std::fs::create_dir_all(&project).expect("create project dir");
        let project = alias_free_path(&project);
        Self { root, project }
    }

    fn run(&self, args: &[&str], jobs: usize) -> Output {
        Command::new(env!("CARGO_BIN_EXE_lekalo"))
            .args(args)
            .current_dir(&self.project)
            .env_remove("LEKALO_PROJECT")
            .env_remove("LEKALO_TIMINGS")
            .env_remove("LEKALO_TIMINGS_FILE")
            .env_remove("LEKALO_THREADS")
            .env("LEKALO_JOBS", jobs.to_string())
            .output()
            .expect("run lekalo binary")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Generate a valid 16-module project (113 YAML files + 32 TS source files)
/// large enough to cross every parallel threshold (`min_items = 8 / 16` and
/// wave size 64).
fn populate_valid_project(root: &Path, module_count: usize) {
    write_file(
        &root.join("lekalo/project.yaml"),
        "schema_version: \"0.2.16\"\ndefinitions:\n  - id: par_proj\n    kind: project\n    version: 1\n    description: \"Parallel determinism test project\"\n",
    );
    let mut scan_symbols = Vec::new();
    for i in 0..module_count {
        let mod_name = format!("mod_{i:02}");
        let prev = (i > 0).then(|| format!("mod_{:02}", i - 1));
        let imports_block = if let Some(prev_mod) = &prev {
            format!("    imports:\n      - \"{prev_mod}\"\n")
        } else {
            String::new()
        };
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/module.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}\n    kind: module\n    version: 1\n    description: \"Module {mod_name}\"\n{imports_block}"
            ),
        );
        let parent_field = if let Some(prev_mod) = &prev {
            format!("      - name: parent_id\n        type: \"{prev_mod}.item_id?\"\n")
        } else {
            String::new()
        };
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/entities.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}.item_id\n    kind: scalar\n    version: 1\n    description: \"ID\"\n    base: uuid\n    visibility: project\n  - id: {mod_name}.label\n    kind: scalar\n    version: 1\n    description: \"Label\"\n    base: string\n    visibility: project\n  - id: {mod_name}.item\n    kind: entity\n    version: 1\n    description: \"Item entity\"\n    visibility: project\n    fields:\n      - name: item_id\n        type: \"{mod_name}.item_id\"\n        required: true\n      - name: label\n        type: \"{mod_name}.label\"\n        required: true\n{parent_field}    identity:\n      - item_id\n"
            ),
        );
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/commands.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}.create_eff\n    kind: effect\n    version: 1\n    description: \"Create effect\"\n    operation: create\n    entity: \"{mod_name}.item\"\n    emits:\n      - \"{mod_name}.created\"\n  - id: {mod_name}.create_cmd\n    kind: command\n    version: 1\n    description: \"Create command\"\n    input:\n      - name: item_id\n        type: \"{mod_name}.item_id\"\n        required: true\n    effects:\n      - \"{mod_name}.create_eff\"\n"
            ),
        );
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/queries.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}.get_item\n    kind: query\n    version: 1\n    description: \"Read item\"\n    reads:\n      - \"{mod_name}.item\"\n    returns:\n      ref: \"{mod_name}.item\"\n"
            ),
        );
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/events.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}.created\n    kind: event\n    version: 1\n    description: \"Created event\"\n    payload:\n      - name: item_id\n        type: \"{mod_name}.item_id\"\n        required: true\n"
            ),
        );
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/policies.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}.deny_cmd\n    kind: policy\n    version: 1\n    description: \"Policy\"\n    applies_to:\n      - \"{mod_name}.create_cmd\"\n    decision: deny\n"
            ),
        );
        write_file(
            &root.join(format!("lekalo/modules/{mod_name}/scenarios.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: {mod_name}.flow\n    kind: scenario\n    version: 1\n    description: \"Scenario\"\n    summary: \"Covers create flow\"\n    covers:\n      - \"{mod_name}.create_cmd\"\n      - \"{mod_name}.created\"\n"
            ),
        );

        for slot in ["entity", "cmd"] {
            let rel_src = format!("src/{mod_name}_{slot}.ts");
            let content = format!("export const {mod_name}_{slot} = {i};\n");
            write_file(&root.join(&rel_src), &content);
            let fp = sha256_prefixed(&content);
            let (id, kind) = if slot == "entity" {
                (format!("{mod_name}.item"), "entity")
            } else {
                (format!("{mod_name}.create_cmd"), "command")
            };
            scan_symbols.push(serde_json::json!({
                "id": id,
                "kind": kind,
                "stableKey": format!("{rel_src}#{slot}"),
                "location": { "path": rel_src, "line": 1 },
                "fingerprint": fp,
                "mappingConfidence": "high",
                "evidence": {}
            }));
        }
    }

    let scan_doc = serde_json::json!({
        "schemaVersion": "lekalo/observed-scan/v0.2.16",
        "adapter": {
            "id": "lekalo-target-node-typescript",
            "version": "0.2.16",
            "digest": null
        },
        "project": "par_proj",
        "revision": "sha256:0e260666954d4e626a2971a25ace7d87782aa13ec167995a2b0ce450254c6e61",
        "symbols": scan_symbols,
        "endpoints": [],
        "schemas": []
    });
    write_file(
        &root.join("scan.json"),
        &serde_json::to_string(&scan_doc).expect("serialize scan"),
    );
}

#[test]
fn valid_outputs_and_observed_checks_are_byte_identical_across_1_2_4_8_threads() {
    let sandboxes: Vec<(usize, Sandbox)> = [1usize, 2, 4, 8]
        .into_iter()
        .map(|jobs| {
            let sb = Sandbox::new(&format!("valid-j{jobs}"));
            populate_valid_project(&sb.project, 16);
            let update = sb.run(
                &["--json", "observe", "update", "--scan", "scan.json"],
                jobs,
            );
            assert_eq!(
                update.status.code(),
                Some(0),
                "observe update failed at jobs={jobs}: {}",
                String::from_utf8_lossy(&update.stderr)
            );
            (jobs, sb)
        })
        .collect();

    let commands: [&[&str]; 8] = [
        &["--json", "--no-cache", "load"],
        &["--json", "load"],
        &["--json", "load"],
        &["--json", "--no-cache", "validate"],
        &["--json", "validate"],
        &["--json", "inspect", "mod_08.item"],
        &["--json", "observe", "check"],
        &["--json", "bindings", "audit"],
    ];

    for args in commands {
        let base = sandboxes[0].1.run(args, 1);
        assert_eq!(
            base.status.code(),
            Some(0),
            "baseline failed for {args:?}: {}",
            String::from_utf8_lossy(&base.stderr)
        );
        for (jobs, sb) in &sandboxes[1..] {
            let out = sb.run(args, *jobs);
            assert_eq!(
                out.status.code(),
                base.status.code(),
                "exit code differed at jobs={jobs} for {args:?}"
            );
            assert_eq!(
                out.stdout, base.stdout,
                "stdout differed at jobs={jobs} for {args:?}"
            );
            assert_eq!(
                out.stderr, base.stderr,
                "stderr differed at jobs={jobs} for {args:?}"
            );
        }
    }
}

#[test]
fn invalid_diagnostics_are_byte_identical_across_1_2_4_8_threads() {
    // Multi-file parse errors (broken YAML in several modules across wave boundaries).
    let parse_sb = Sandbox::new("invalid-parse");
    populate_valid_project(&parse_sb.project, 16);
    for idx in [1usize, 5, 11, 14] {
        write_file(
            &parse_sb
                .project
                .join(format!("lekalo/modules/mod_{idx:02}/events.yaml")),
            "schema_version: \"0.2.16\"\ndefinitions:\n  - id: [unterminated\n",
        );
    }

    let base_parse = parse_sb.run(&["--json", "--no-cache", "load"], 1);
    assert_eq!(base_parse.status.code(), Some(1));
    for jobs in [2usize, 4, 8] {
        let out = parse_sb.run(&["--json", "--no-cache", "load"], jobs);
        assert_eq!(out.status.code(), base_parse.status.code());
        assert_eq!(out.stdout, base_parse.stdout);
        assert_eq!(
            out.stderr, base_parse.stderr,
            "parse diagnostics differed at jobs={jobs}"
        );
    }

    // Multi-file normalization errors (unimported module references in several modules).
    let norm_sb = Sandbox::new("invalid-norm");
    populate_valid_project(&norm_sb.project, 16);
    for idx in [2usize, 7, 13] {
        write_file(
            &norm_sb
                .project
                .join(format!("lekalo/modules/mod_{idx:02}/events.yaml")),
            &format!(
                "schema_version: \"0.2.16\"\ndefinitions:\n  - id: mod_{idx:02}.created\n    kind: event\n    version: 1\n    description: \"Bad ref\"\n    payload:\n      - name: bad\n        type: \"mod_15.item_id\"\n"
            ),
        );
    }

    let base_norm = norm_sb.run(&["--json", "--no-cache", "load"], 1);
    assert_eq!(base_norm.status.code(), Some(1));
    for jobs in [2usize, 4, 8] {
        let out = norm_sb.run(&["--json", "--no-cache", "load"], jobs);
        assert_eq!(out.status.code(), base_norm.status.code());
        assert_eq!(out.stdout, base_norm.stdout);
        assert_eq!(
            out.stderr, base_norm.stderr,
            "normalization diagnostics differed at jobs={jobs}"
        );
    }
}
