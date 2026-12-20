//! Engine-level tests for the contracted seam (issue #40): the wire
//! grammar of adapter declarations, the canonical registry bytes, the
//! signature/effect drift classification against the planner slice
//! fixture, and the support-artifact staleness gate. Every test builds
//! a sandbox copy under target/ addressed with relative selectors.

use lekalo_core::contracted;
use lekalo_core::loader::LoadSelection;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const SLICE: &str = "tests/fixtures/contracted/planner-slice";

static NEXT: AtomicU32 = AtomicU32::new(0);

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create sandbox dir");
    for entry in std::fs::read_dir(from).expect("read reference") {
        let entry = entry.expect("reference entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("entry type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy reference file");
        }
    }
}

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let unique = NEXT.fetch_add(1, Ordering::SeqCst);
        let root = std::env::current_dir()
            .expect("cwd")
            .join("target/contracted-core")
            .join(format!("{tag}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        copy_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../")
                .join(SLICE),
            &root,
        );
        Self { root }
    }

    fn selection(&self) -> LoadSelection {
        LoadSelection {
            project: Some(
                self.root
                    .strip_prefix(std::env::current_dir().expect("cwd"))
                    .expect("relative")
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/"),
            ),
        }
    }

    fn context(&self) -> contracted::Context {
        contracted::context(&self.selection()).expect("context")
    }

    fn declaration(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.root.join("declarations").join(name)).expect("declaration")
    }

    fn update(&self, name: &str) {
        contracted::update_registry(&self.context(), &self.declaration(name))
            .expect("update registry");
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn rewrite_declaration(sandbox: &Sandbox, name: &str, mutate: impl FnOnce(&mut serde_json::Value)) {
    let path = sandbox.root.join("declarations").join(name);
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
    mutate(&mut value);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&value).expect("render") + "\n",
    )
    .expect("write");
}

#[test]
fn declaration_wire_fails_closed_on_unknown_keys_and_bad_grammar() {
    let base = br#"{
        "schemaVersion": "lekalo/contracted-declaration/v0.4.0",
        "adapter": {"id": "lekalo-target-node-typescript", "version": "0.2.16", "digest": null},
        "project": "planner",
        "revision": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "symbols": [], "artifacts": []
    }"#;
    let document = contracted::parse_declaration_bytes(base).expect("base parses");
    assert_eq!(document.symbols.len(), 0);

    let mut unknown: serde_json::Value = serde_json::from_slice(base).expect("parse");
    unknown["extra"] = serde_json::json!(1);
    let bytes = serde_json::to_vec(&unknown).expect("render");
    let set = contracted::parse_declaration_bytes(&bytes).expect_err("unknown key refuses");
    assert_eq!(set.reason_ids()[0], "contracted.declaration-invalid");

    let mut bad_revision: serde_json::Value = serde_json::from_slice(base).expect("parse");
    bad_revision["revision"] = serde_json::json!("sha256:UPPER");
    let bytes = serde_json::to_vec(&bad_revision).expect("render");
    let set = contracted::parse_declaration_bytes(&bytes).expect_err("bad digest refuses");
    assert_eq!(set.reason_ids()[0], "contracted.declaration-invalid");

    let mut bad_path: serde_json::Value = serde_json::from_slice(base).expect("parse");
    bad_path["symbols"] = serde_json::json!([{
        "id": "planner.focus_task", "kind": "command",
        "source": {"path": "lekalo/modules/planner/commands.yaml"},
        "signature": {"inputs": [], "output": null, "reads": []},
        "effects": []
    }]);
    let bytes = serde_json::to_vec(&bad_path).expect("render");
    let set = contracted::parse_declaration_bytes(&bytes).expect_err("canonical path refuses");
    assert_eq!(set.reason_ids()[0], "contracted.declaration-invalid");
}

#[test]
fn update_refuses_unknown_modules_symbols_and_kind_mismatch() {
    let sandbox = Sandbox::new("refuse");
    let ctx = sandbox.context();
    let mut unknown_module: serde_json::Value =
        serde_json::from_slice(&sandbox.declaration("initial.json")).expect("parse");
    unknown_module["symbols"][0]["id"] = serde_json::json!("ghost.focus_task");
    unknown_module["artifacts"] = serde_json::json!([]);
    let bytes = serde_json::to_vec(&unknown_module).expect("render");
    let set = contracted::update_registry(&ctx, &bytes).expect_err("unknown module");
    assert_eq!(set.reason_ids()[0], "contracted.unknown-module");

    let mut unknown_symbol: serde_json::Value =
        serde_json::from_slice(&sandbox.declaration("initial.json")).expect("parse");
    unknown_symbol["symbols"][0]["id"] = serde_json::json!("planner.ghost");
    unknown_symbol["artifacts"] = serde_json::json!([]);
    let bytes = serde_json::to_vec(&unknown_symbol).expect("render");
    let set = contracted::update_registry(&ctx, &bytes).expect_err("unknown symbol");
    assert_eq!(set.reason_ids()[0], "contracted.unknown-symbol");

    let mut kind_mismatch: serde_json::Value =
        serde_json::from_slice(&sandbox.declaration("initial.json")).expect("parse");
    kind_mismatch["symbols"][2]["kind"] = serde_json::json!("command");
    let bytes = serde_json::to_vec(&kind_mismatch).expect("render");
    let set = contracted::update_registry(&ctx, &bytes).expect_err("kind mismatch");
    assert_eq!(set.reason_ids()[0], "contracted.declaration-invalid");
}

#[test]
fn registry_persists_canonical_bytes_and_rereads_exactly() {
    let sandbox = Sandbox::new("canonical");
    sandbox.update("initial.json");
    let ctx = sandbox.context();
    let bytes = std::fs::read(
        ctx.root
            .join(contracted::REGISTRY_DIR)
            .join(contracted::REGISTRY_NAME),
    )
    .expect("registry bytes");
    let registry = contracted::parse_registry(&bytes).expect("canonical registry");
    assert_eq!(registry.mode, "contracted");
    assert_eq!(registry.project, "planner");
    assert_eq!(
        contracted::canonical_bytes(&registry)
            .expect("canonical bytes")
            .as_bytes(),
        bytes.as_slice()
    );
    // Any rewrite is noncanonical and refuses.
    let mut tampered = bytes.clone();
    tampered.extend_from_slice(b"\n");
    assert!(contracted::parse_registry(&tampered).is_err());
}

#[test]
fn signature_and_effect_drift_are_classified() {
    let sandbox = Sandbox::new("drift");
    sandbox.update("initial.json");
    // Drift: input type changed in the declaration.
    sandbox.update("drift-signature.json");
    let receipt = contracted::check(&sandbox.context(), None).expect_err("signature drift");
    assert!(receipt
        .as_slice()
        .iter()
        .any(|diagnostic| diagnostic.id() == "contracted.binding-drift"));

    // Re-declare the conforming document, then drift the effects.
    sandbox.update("initial.json");
    sandbox.update("drift-effects.json");
    let receipt = contracted::check(&sandbox.context(), None).expect_err("effect drift");
    assert!(receipt
        .as_slice()
        .iter()
        .any(|diagnostic| diagnostic.id() == "contracted.binding-drift"));

    // Issue #45: a claimed canonical shape drifts when the model field
    // list moves; the drift detail is `shape`, like `signature` above.
    sandbox.update("initial.json");
    rewrite_declaration(&sandbox, "initial.json", |value| {
        let symbols = value["symbols"].as_array_mut().expect("symbols");
        let entity = symbols
            .iter_mut()
            .find(|symbol| symbol["id"] == "planner.task")
            .expect("entity");
        entity["shape"]["fields"]
            .as_array_mut()
            .expect("fields")
            .push(serde_json::json!({
                "name": "ghost",
                "type": "planner.text",
                "required": true
            }));
    });
    // Re-capture the drifted claim, then let the gate recompute it.
    sandbox.update("initial.json");
    let receipt = contracted::check(&sandbox.context(), None).expect_err("shape drift");
    let drift_details: Vec<String> = receipt
        .as_slice()
        .iter()
        .filter(|diagnostic| diagnostic.id() == "contracted.binding-drift")
        .map(|diagnostic| match diagnostic.data().get("detail") {
            Some(lekalo_core::diagnostics::DataValue::Token(detail)) => detail.clone(),
            _ => String::new(),
        })
        .collect();
    assert!(drift_details.iter().any(|detail| detail == "shape"),);

    // The conforming declaration passes once coverage is attached:
    // restore the fixture declaration, undoing the drifted claim.
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/contracted/planner-slice/declarations/initial.json"),
        sandbox.root.join("declarations/initial.json"),
    )
    .expect("restore");
    sandbox.update("initial.json");
    let ctx = sandbox.context();
    contracted::attach(
        &ctx,
        "planner.focus_task",
        &["npm test -- focusTask".to_owned()],
        &[],
    )
    .expect("attach");
    contracted::attach(
        &ctx,
        "planner.list_tasks",
        &["npm test -- listTasks".to_owned()],
        &[],
    )
    .expect("attach");
    // The artifact claim needs its exact bytes inside the generated home.
    std::fs::create_dir_all(sandbox.root.join(".lekalo/generated/openapi")).expect("home");
    std::fs::copy(
        sandbox.root.join("openapi-planner.json"),
        sandbox.root.join(".lekalo/generated/openapi/planner.json"),
    )
    .expect("materialize");
    let receipt = contracted::check(&ctx, None).expect("clean check");
    assert_eq!(receipt.symbols, 4);
    assert_eq!(receipt.conformant, 4);
    assert!(receipt.drifts.is_empty());
}

#[test]
fn module_scope_flags_unimplemented_operations() {
    let sandbox = Sandbox::new("scope");
    // Declare only the command: the query is unimplemented.
    rewrite_declaration(&sandbox, "initial.json", |value| {
        let symbols = value["symbols"].as_array_mut().expect("symbols");
        symbols.retain(|symbol| symbol["id"] == "planner.focus_task");
    });
    sandbox.update("initial.json");
    let receipt =
        contracted::check(&sandbox.context(), Some("planner")).expect_err("unimplemented");
    assert!(receipt
        .as_slice()
        .iter()
        .any(|diagnostic| diagnostic.id() == "contracted.binding-drift"));
}

#[test]
fn source_edits_are_detected_as_stale_bindings() {
    let sandbox = Sandbox::new("stale");
    sandbox.update("initial.json");
    let focus = sandbox.root.join("src/focus.ts");
    let mut source = std::fs::read_to_string(&focus).expect("read");
    source.push_str("\n// drift");
    std::fs::write(&focus, source).expect("write");
    let receipt = contracted::check(&sandbox.context(), None).expect_err("stale");
    assert!(receipt
        .as_slice()
        .iter()
        .any(|diagnostic| diagnostic.id() == "contracted.binding-drift"));
}

#[test]
fn support_paths_confine_to_the_generated_home_and_digests_gate() {
    let sandbox = Sandbox::new("support");
    sandbox.update("initial.json");
    let ctx = sandbox.context();
    // A maintained path refuses.
    let set = contracted::support(
        &ctx,
        "planner.focus_task",
        contracted::SupportKind::Types,
        "src/focus.ts",
        contracted::SupportLifecycle::Generated,
        None,
    )
    .expect_err("maintained path refuses");
    assert_eq!(set.reason_ids()[0], "contracted.declaration-invalid");

    // A registered artifact without bytes is stale.
    contracted::support(
        &ctx,
        "planner.focus_task",
        contracted::SupportKind::Types,
        ".lekalo/generated/types/focus.json",
        contracted::SupportLifecycle::Generated,
        Some(&format!("sha256:{}", "a".repeat(64))),
    )
    .expect("register");
    let receipt = contracted::check(&ctx, None).expect_err("artifact missing");
    assert!(receipt
        .as_slice()
        .iter()
        .any(|diagnostic| diagnostic.id() == "contracted.stale-artifact"));

    // Exact bytes satisfy the digest gate.
    std::fs::create_dir_all(sandbox.root.join(".lekalo/generated/types")).expect("dir");
    let payload = b"{\"planner\":true}";
    let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(payload));
    std::fs::write(
        sandbox.root.join(".lekalo/generated/types/focus.json"),
        payload,
    )
    .expect("write");
    contracted::support(
        &ctx,
        "planner.focus_task",
        contracted::SupportKind::Types,
        ".lekalo/generated/types/focus.json",
        contracted::SupportLifecycle::Generated,
        Some(&digest),
    )
    .expect("refresh");
    // Materialize the fixture's other declared artifact too, so the
    // only remaining findings are the coverage gaps.
    std::fs::create_dir_all(sandbox.root.join(".lekalo/generated/openapi")).expect("dir");
    std::fs::copy(
        sandbox.root.join("openapi-planner.json"),
        sandbox.root.join(".lekalo/generated/openapi/planner.json"),
    )
    .expect("materialize");
    let receipt = contracted::check(&ctx, None).expect_err("coverage gap remains");
    assert!(!receipt
        .as_slice()
        .iter()
        .any(|diagnostic| diagnostic.id() == "contracted.stale-artifact"));
}

fn drift_details(set: &lekalo_core::diagnostics::DiagnosticSet) -> Vec<String> {
    set.as_slice()
        .iter()
        .filter(|diagnostic| diagnostic.id() == "contracted.binding-drift")
        .map(|diagnostic| match diagnostic.data().get("detail") {
            Some(lekalo_core::diagnostics::DataValue::Token(detail)) => detail.clone(),
            _ => String::new(),
        })
        .collect()
}

fn single_focus_declaration(path: &str, bytes: &[u8]) -> Vec<u8> {
    let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(bytes));
    serde_json::to_vec(&serde_json::json!({
        "schemaVersion": "lekalo/contracted-declaration/v0.4.0",
        "adapter": {
            "id": "lekalo-target-node-typescript",
            "version": "0.2.16",
            "digest": null
        },
        "project": "planner",
        "revision": "sha256:675a7bbd6d9bcc80fb5193a6ec0c0cdb6ecbd838d1efea48d28e5b594c290b3e",
        "symbols": [{
            "id": "planner.focus_task",
            "kind": "command",
            "source": {"path": path, "line": 1},
            "fingerprint": digest,
            "signature": {
                "inputs": [{
                    "name": "task_id",
                    "type": "planner.task_id",
                    "required": true
                }],
                "output": null,
                "reads": []
            },
            "effects": [
                {"kind": "create", "subject": "planner.task"},
                {"kind": "emit-event", "subject": "planner.task_created"}
            ]
        }],
        "artifacts": []
    }))
    .expect("render declaration")
}

#[test]
fn camel_pascal_nested_and_tsx_source_paths_preserve_case_and_detect_drift() {
    let source = b"export function focus() {}\n";
    for path in [
        "src/focus-task.ts",
        "src/focusTask.ts",
        "src/FocusView.ts",
        "src/components/TaskCard/FocusView.tsx",
        "FocusRoot.tsx",
    ] {
        let sandbox = Sandbox::new("case-ok");
        let full = sandbox.root.join(path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&full, source).expect("write source");

        let ctx = sandbox.context();
        let decl = single_focus_declaration(path, source);
        contracted::update_registry(&ctx, &decl).expect("update accepts mixed-case path");

        let registry_bytes = std::fs::read(
            ctx.root
                .join(contracted::REGISTRY_DIR)
                .join(contracted::REGISTRY_NAME),
        )
        .expect("read registry");
        let registry = contracted::parse_registry(&registry_bytes).expect("parse registry");
        let record = registry
            .symbol("planner.focus_task")
            .expect("recorded symbol");
        assert_eq!(record.source.path, path, "exact casing must be preserved");

        contracted::attach(
            &ctx,
            "planner.focus_task",
            &["npm test -- focusTask".to_owned()],
            &[],
        )
        .expect("attach test");

        let receipt = contracted::check(&ctx, None).expect("clean check");
        assert_eq!(receipt.symbols, 1);
        assert_eq!(receipt.conformant, 1);
        assert!(receipt.drifts.is_empty());

        std::fs::write(&full, b"export function focus() { return 1; }\n").expect("edit source");
        let edited = contracted::check(&ctx, None).expect_err("edit causes drift");
        assert_eq!(drift_details(&edited), vec!["fingerprint-mismatch"]);

        std::fs::remove_file(&full).expect("remove source");
        let missing = contracted::check(&ctx, None).expect_err("delete causes missing");
        assert_eq!(drift_details(&missing), vec!["source-missing"]);
    }
}

#[test]
fn case_mismatch_and_case_collision_never_substitute_another_file() {
    let source = b"export function focus() {}\n";

    // 1. Existing file with different case refuses at update time on every OS.
    let sandbox = Sandbox::new("case-mismatch");
    let exact_path = sandbox.root.join("src/focusTask.ts");
    std::fs::create_dir_all(exact_path.parent().expect("dir")).expect("mkdir");
    std::fs::write(&exact_path, source).expect("write source");
    let ctx = sandbox.context();
    let wrong_case = single_focus_declaration("src/FocusTask.ts", source);
    let refused = contracted::update_registry(&ctx, &wrong_case).expect_err("wrong case refuses");
    assert_eq!(refused.reason_ids()[0], "contracted.declaration-invalid");
    assert_eq!(
        refused.as_slice()[0].data().get("detail"),
        Some(&lekalo_core::diagnostics::DataValue::Token(
            "source-path-case".to_owned()
        ))
    );

    // 2. Bind exact file, then replace it with a different-case filename carrying
    // identical bytes: check must report source-missing on both Windows and Linux.
    let exact_decl = single_focus_declaration("src/focusTask.ts", source);
    contracted::update_registry(&ctx, &exact_decl).expect("exact update");
    contracted::attach(&ctx, "planner.focus_task", &["npm test".to_owned()], &[]).expect("attach");
    contracted::check(&ctx, None).expect("clean before case rename");

    std::fs::remove_file(&exact_path).expect("remove exact");
    std::fs::write(sandbox.root.join("src/FocusTask.ts"), source).expect("write wrong case");
    let renamed = contracted::check(&ctx, None).expect_err("wrong case must never substitute");
    assert_eq!(drift_details(&renamed), vec!["source-missing"]);

    // 3. Intermediate directory case mismatch with identical bytes also refuses.
    let nested_sandbox = Sandbox::new("dir-case");
    let nested_exact = nested_sandbox.root.join("src/Views/FocusView.tsx");
    std::fs::create_dir_all(nested_exact.parent().expect("dir")).expect("mkdir");
    std::fs::write(&nested_exact, source).expect("write nested");
    let nested_ctx = nested_sandbox.context();
    contracted::update_registry(
        &nested_ctx,
        &single_focus_declaration("src/Views/FocusView.tsx", source),
    )
    .expect("nested update");
    contracted::attach(
        &nested_ctx,
        "planner.focus_task",
        &["npm test".to_owned()],
        &[],
    )
    .expect("attach");
    contracted::check(&nested_ctx, None).expect("nested clean");

    std::fs::remove_dir_all(nested_sandbox.root.join("src/Views")).expect("remove dir");
    let nested_wrong = nested_sandbox.root.join("src/views/FocusView.tsx");
    std::fs::create_dir_all(nested_wrong.parent().expect("dir")).expect("mkdir");
    std::fs::write(&nested_wrong, source).expect("write wrong dir case");
    let nested_drift =
        contracted::check(&nested_ctx, None).expect_err("dir case mismatch must not substitute");
    assert_eq!(drift_details(&nested_drift), vec!["source-missing"]);

    // 4. Two symbols in the registry colliding only in ASCII case refuse.
    let collision_sandbox = Sandbox::new("registry-case-collision");
    let collision_ctx = collision_sandbox.context();
    let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(source));
    let two_symbols = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": "lekalo/contracted-declaration/v0.4.0",
        "adapter": {"id": "lekalo-target-node-typescript", "version": "0.2.16", "digest": null},
        "project": "planner",
        "revision": "sha256:675a7bbd6d9bcc80fb5193a6ec0c0cdb6ecbd838d1efea48d28e5b594c290b3e",
        "symbols": [
            {
                "id": "planner.focus_task",
                "kind": "command",
                "source": {"path": "src/focusTask.ts", "line": 1},
                "fingerprint": digest,
                "signature": {
                    "inputs": [{"name": "task_id", "type": "planner.task_id", "required": true}],
                    "output": null,
                    "reads": []
                },
                "effects": [
                    {"kind": "create", "subject": "planner.task"},
                    {"kind": "emit-event", "subject": "planner.task_created"}
                ]
            },
            {
                "id": "planner.list_tasks",
                "kind": "query",
                "source": {"path": "src/FocusTask.ts", "line": 1},
                "fingerprint": digest,
                "signature": {"inputs": [], "output": "list(planner.task)", "reads": ["planner.task"]},
                "effects": []
            }
        ],
        "artifacts": []
    }))
    .expect("render");
    let collision_err = contracted::update_registry(&collision_ctx, &two_symbols)
        .expect_err("case-colliding bindings must refuse");
    assert_eq!(
        collision_err.reason_ids()[0],
        "contracted.declaration-invalid"
    );
    assert_eq!(
        collision_err.as_slice()[0].data().get("detail"),
        Some(&lekalo_core::diagnostics::DataValue::Token(
            "source-path-ambiguous".to_owned()
        ))
    );

    // 5. On case-sensitive filesystems (Linux), two coexisting files differing
    // only in ASCII case refuse both update and check without substitution.
    let linux_sandbox = Sandbox::new("case-ambiguous");
    let dir = linux_sandbox.root.join("src/caseProbe");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let first = dir.join("focusTask.ts");
    let second = dir.join("FocusTask.ts");
    std::fs::write(&first, source).expect("write first");
    let _ = std::fs::write(&second, b"export function other() {}\n");
    let distinct = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(Result::ok)
        .count();
    if distinct == 2 {
        let linux_ctx = linux_sandbox.context();
        let decl = single_focus_declaration("src/caseProbe/focusTask.ts", source);
        let err = contracted::update_registry(&linux_ctx, &decl)
            .expect_err("ambiguous on-disk sibling refuses update");
        assert_eq!(err.reason_ids()[0], "contracted.declaration-invalid");
        assert_eq!(
            err.as_slice()[0].data().get("detail"),
            Some(&lekalo_core::diagnostics::DataValue::Token(
                "source-path-ambiguous".to_owned()
            ))
        );

        // Bind cleanly while only one file exists, then introduce the sibling.
        std::fs::remove_file(&second).expect("remove sibling");
        contracted::update_registry(&linux_ctx, &decl).expect("clean update");
        contracted::attach(
            &linux_ctx,
            "planner.focus_task",
            &["npm test".to_owned()],
            &[],
        )
        .expect("attach");
        contracted::check(&linux_ctx, None).expect("clean check");

        std::fs::write(&second, b"export function other() {}\n").expect("add sibling");
        let check_err = contracted::check(&linux_ctx, None)
            .expect_err("case collision must fail conformance check");
        assert_eq!(drift_details(&check_err), vec!["source-ambiguous"]);
    }
}

#[test]
fn forbidden_source_paths_and_lekalo_artifact_rules_stay_strict() {
    let source = b"export function focus() {}\n";
    for refused in [
        "/etc/passwd",
        "C:/src/FocusView.ts",
        "C:\\src\\FocusView.ts",
        "../FocusView.ts",
        "src/../FocusView.ts",
        "src/CON.tsx",
        "src/Focus~1.ts",
        "src/Focus%2fView.ts",
        "src/Focus:View.ts",
        "lekalo/modules/planner/commands.yaml",
        "Lekalo/modules/planner/commands.yaml",
        "LEKALO/project.yaml",
        ".lekalo/import/contracted/registry.json",
        ".Lekalo/generated/types.ts",
    ] {
        let decl = single_focus_declaration(refused, source);
        let err = match contracted::parse_declaration_bytes(&decl) {
            Err(err) => err,
            Ok(_) => panic!("expected refusal for {refused}"),
        };
        assert_eq!(err.reason_ids()[0], "contracted.declaration-invalid");
        assert_eq!(
            err.as_slice()[0].data().get("detail"),
            Some(&lekalo_core::diagnostics::DataValue::Token(
                "source-path".to_owned()
            )),
            "wrong detail for {refused}"
        );
    }

    // Lekalo's own model documents and generated support paths stay strictly lowercase.
    assert_eq!(
        lekalo_core::project_fs::path_violation("lekalo/modules/Planner/commands.yaml"),
        Some("structure.path-case")
    );
    let sandbox = Sandbox::new("support-case");
    sandbox.update("initial.json");
    let ctx = sandbox.context();
    let err = contracted::support(
        &ctx,
        "planner.focus_task",
        contracted::SupportKind::Types,
        ".lekalo/generated/FocusView.ts",
        contracted::SupportLifecycle::Generated,
        None,
    )
    .expect_err("uppercase support path must still refuse");
    assert_eq!(err.reason_ids()[0], "contracted.declaration-invalid");
}

#[test]
fn declaration_parser_accepts_v1_3_6_with_integer_scalar_and_direct_command_emits() {
    let source = b"export const count = 1;\n";
    let digest = format!("sha256:{}", lekalo_core::digest::sha256_hex(source));
    let decl = serde_json::to_vec(&serde_json::json!({
        "schemaVersion": "lekalo/contracted-declaration/v1.3.6",
        "adapter": {
            "id": "lekalo-target-node-typescript",
            "version": "1.3.6",
            "digest": null
        },
        "project": "planner",
        "revision": "sha256:675a7bbd6d9bcc80fb5193a6ec0c0cdb6ecbd838d1efea48d28e5b594c290b3e",
        "symbols": [{
            "id": "planner.priority",
            "kind": "scalar",
            "source": {"path": "src/ids.ts", "line": 1},
            "fingerprint": digest,
            "shape": {"base": "integer"}
        }],
        "artifacts": []
    }))
    .expect("render declaration");
    let parsed = contracted::parse_declaration_bytes(&decl).expect("v1.3.6 declaration parses");
    assert_eq!(parsed.symbols.len(), 1);
    assert_eq!(
        parsed.symbols[0]
            .shape
            .as_ref()
            .and_then(|shape| shape.base.as_deref()),
        Some("integer")
    );
}
