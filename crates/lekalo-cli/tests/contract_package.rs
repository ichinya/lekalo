//! Portable contract packages through the workspace CLI (issue #365): a
//! standalone document builds and verifies offline, one tree gives one
//! digest in any root, and every refusal names its reason.
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DIGEST: &str = "sha256:db00f6c66989b289611572953b77d440dda1ba1b5d78b8e0a45fdca36f742651";
const BUILD: &[&str] = &[
    "workspace",
    "package",
    "build",
    "openapi.yaml",
    "--id",
    "weather-api",
    "--version",
    "1.2.0",
    "--publisher",
    "example",
    "--license-spdx",
    "MIT",
    "--license-file",
    "license.txt",
];

fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/contract-package")
        .join(relative)
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A private copy of the synthetic service tree the test may edit.
struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

fn tree() -> Tree {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("weather-api");
    copy_tree(&fixture("weather-api"), &root);
    Tree { _dir: dir, root }
}

fn lekalo(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lekalo"))
        .arg("--json")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run checkout CLI")
}

fn ok(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("stdout JSON")
}

fn refused(output: Output) -> (String, String) {
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let value: Value = serde_json::from_slice(if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    })
    .expect("failure JSON");
    let detail = value["diagnostics"][0]["data"]["detail"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let id = value["diagnostics"][0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    (id, detail)
}

fn names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
        .collect();
    names.sort();
    names
}

fn write(root: &Path, relative: &str, text: &str) {
    fs::write(root.join(relative), text).unwrap();
}

#[test]
fn a_standalone_document_builds_and_verifies_offline() {
    let tree = tree();
    let out = tree.root.parent().unwrap().join("pkg");
    let receipt = ok(lekalo(
        &tree.root,
        &[BUILD, &["--out", out.to_str().unwrap()]].concat(),
    ));
    assert_eq!(receipt["kind"], "contract");
    assert_eq!(receipt["digest"], DIGEST);
    assert_eq!(receipt["contract"]["contract"]["version"], "1.2.0");
    assert_eq!(
        names(&out),
        vec!["license.txt", "manifest.json", "openapi.yaml", "schemas"]
    );
    // Exactly the listed files and nothing else from the tree.
    let manifest: Value =
        serde_json::from_slice(&fs::read(out.join("manifest.json")).unwrap()).unwrap();
    let mut listed: Vec<&str> = manifest["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    listed.push("manifest.json");
    listed.sort_unstable();
    assert_eq!(
        listed,
        vec![
            "license.txt",
            "manifest.json",
            "openapi.yaml",
            "schemas/order.yaml",
            "schemas/user.yaml"
        ]
    );

    // The source tree goes away; the package stands on its own.
    fs::remove_dir_all(&tree.root).unwrap();
    let report = ok(lekalo(
        Path::new("."),
        &["workspace", "package", "verify", out.to_str().unwrap()],
    ));
    assert_eq!(report["contractPackage"]["verifiedFiles"], 4);
    assert_eq!(
        report["contractPackage"]["manifest"]["packageDigest"],
        DIGEST
    );
    let pinned = ok(lekalo(
        Path::new("."),
        &[
            "workspace",
            "package",
            "verify",
            out.to_str().unwrap(),
            "--digest",
            DIGEST,
        ],
    ));
    assert_eq!(pinned["status"], "valid");
}

#[test]
fn one_tree_gives_one_digest_in_any_root() {
    let first = tree();
    let second = tree();
    let out = |root: &Path| root.parent().unwrap().join("pkg");
    let a = ok(lekalo(
        &first.root,
        &[BUILD, &["--out", out(&first.root).to_str().unwrap()]].concat(),
    ));
    let b = ok(lekalo(
        &second.root,
        &[BUILD, &["--out", out(&second.root).to_str().unwrap()]].concat(),
    ));
    assert_ne!(first.root, second.root);
    assert_eq!(a["digest"], DIGEST);
    assert_eq!(a["digest"], b["digest"]);
    assert_eq!(a["contract"], b["contract"]);
    let text = fs::read_to_string(out(&first.root).join("manifest.json")).unwrap();
    assert!(
        !text.contains(first.root.to_str().unwrap()),
        "no local path in {text}"
    );
    // CRLF sources are the same package: line endings are normalized.
    for relative in ["openapi.yaml", "schemas/order.yaml"] {
        let text = fs::read_to_string(second.root.join(relative)).unwrap();
        write(&second.root, relative, &text.replace('\n', "\r\n"));
    }
    let crlf = ok(lekalo(&second.root, BUILD));
    assert_eq!(crlf["digest"], DIGEST);
}

#[test]
fn a_nested_schema_change_moves_the_digest() {
    let tree = tree();
    let before = ok(lekalo(&tree.root, BUILD))["digest"].clone();
    write(
        &tree.root,
        "schemas/user.yaml",
        &fs::read_to_string(tree.root.join("schemas/user.yaml"))
            .unwrap()
            .replace("maxLength: 80", "maxLength: 40"),
    );
    let after = ok(lekalo(&tree.root, BUILD))["digest"].clone();
    assert_eq!(before, DIGEST);
    assert_ne!(after, DIGEST);
}

#[test]
fn every_refusal_names_its_reason_and_its_channel() {
    const ENTRY: &str = "openapi.yaml";
    let cases: Vec<(String, &str, &str)> = vec![
        (
            fs::read_to_string(fixture("weather-api/openapi.yaml"))
                .unwrap()
                .replace("    get:\n", "    responses: {}\n    get:\n"),
            "openapi.input-invalid",
            "contract-package.structure-path-item-key:file:openapi.yaml:pointer:/paths/~1weather/responses",
        ),
        (
            fs::read_to_string(fixture("weather-api/openapi.yaml"))
                .unwrap()
                .replacen("'schemas/order.yaml#Order'", "'https://cdn.example.com/order.yaml#Order'", 1),
            "openapi.input-invalid",
            "contract-package.ref-not-local:file:openapi.yaml:pointer:/paths/~1orders/post/requestBody/content/application~1json/schema",
        ),
        (
            fs::read_to_string(fixture("weather-api/openapi.yaml"))
                .unwrap()
                .replacen("'schemas/order.yaml#Order'", "'schemas/absent.yaml#Order'", 1),
            "openapi.input-invalid",
            "contract-package.ref-unresolved:file:openapi.yaml:pointer:/paths/~1orders/post/requestBody/content/application~1json/schema",
        ),
        (
            fs::read_to_string(fixture("weather-api/openapi.yaml"))
                .unwrap()
                .replace("openapi: 3.1.0", "openapi: 3.1.1"),
            "openapi.input-invalid",
            "contract-package.format-unsupported:file:openapi.yaml:pointer:/openapi",
        ),
        (
            format!(
                "{}info: {{title: again, version: '1'}}\n",
                fs::read_to_string(fixture("weather-api/openapi.yaml")).unwrap()
            ),
            "openapi.input-invalid",
            "contract-package.document-duplicate-key:info:file:openapi.yaml",
        ),
    ];
    for (entry, id, detail) in cases {
        let tree = tree();
        write(&tree.root, ENTRY, &entry);
        let (actual_id, actual_detail) = refused(lekalo(&tree.root, BUILD));
        assert_eq!(actual_id, id, "{detail}");
        assert!(
            actual_detail.starts_with(detail),
            "expected {detail:?}, got {actual_detail:?}"
        );
    }

    // Package problems ride the workspace refusal channel. The portable
    // grammar refuses the name before any lookup, so the entry needs no
    // file of that case — which a case-insensitive host could not hold
    // beside the lowercase one anyway.
    let upper = tree();
    let mut uppercase = BUILD.to_vec();
    uppercase[3] = "OpenAPI.yaml";
    assert_eq!(
        refused(lekalo(&upper.root, &uppercase)),
        (
            "runtime.refused".into(),
            "contract-package.path-denied:OpenAPI.yaml".into()
        )
    );
    let absent = tree();
    fs::remove_file(absent.root.join(ENTRY)).unwrap();
    assert_eq!(
        refused(lekalo(&absent.root, BUILD)),
        (
            "runtime.refused".into(),
            "contract-package.file-missing:openapi.yaml".into()
        )
    );
    let occupied = tree();
    let out = occupied.root.parent().unwrap().join("pkg");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("leftover.txt"), "occupied").unwrap();
    assert_eq!(
        refused(lekalo(
            &occupied.root,
            &[BUILD, &["--out", out.to_str().unwrap()]].concat()
        )),
        (
            "runtime.refused".into(),
            "contract-package.output-not-empty".into()
        )
    );
    let mut version = BUILD.to_vec();
    version[7] = "1.2";
    assert_eq!(
        refused(lekalo(&occupied.root, &version)),
        (
            "runtime.refused".into(),
            "contract-package.version:1.2".into()
        )
    );
    let mut license = BUILD.to_vec();
    license.drain(10..12);
    assert_eq!(
        refused(lekalo(&occupied.root, &license)),
        (
            "runtime.refused".into(),
            "workspace-package-license-spdx".into()
        )
    );
}

#[test]
fn a_substituted_file_and_a_wrong_digest_are_caught() {
    let tree = tree();
    let out = tree.root.parent().unwrap().join("pkg");
    ok(lekalo(
        &tree.root,
        &[BUILD, &["--out", out.to_str().unwrap()]].concat(),
    ));
    let verify = |extra: &[&str]| -> (String, String) {
        let mut args = vec!["workspace", "package", "verify", out.to_str().unwrap()];
        args.extend_from_slice(extra);
        refused(lekalo(Path::new("."), &args))
    };
    assert_eq!(
        verify(&["--digest", &format!("sha256:{}", "a".repeat(64))]),
        (
            "runtime.refused".into(),
            "workspace-package-digest-mismatch".into()
        )
    );
    let user = out.join("schemas/user.yaml");
    fs::write(
        &user,
        fs::read_to_string(&user)
            .unwrap()
            .replace("maxLength: 80", "maxLength: 40"),
    )
    .unwrap();
    assert_eq!(
        verify(&[]),
        (
            "runtime.refused".into(),
            "contract-package.file-digest-mismatch:schemas/user.yaml".into()
        )
    );
}

#[test]
fn only_contract_exports_accept_an_output_directory() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("api");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("lekalo.workspace.yaml"),
        "schema: lekalo/workspace/v1\nexports:\n  tasks:\n    kind: module-api\n    api: module-api.json\n    module: tasks\n",
    )
    .unwrap();
    let out = dir.path().join("out");
    assert_eq!(
        refused(lekalo(
            &project,
            &[
                "workspace",
                "export",
                "tasks",
                "--out",
                out.to_str().unwrap()
            ]
        )),
        (
            "runtime.refused".into(),
            "workspace-export-output-unsupported".into()
        )
    );
    assert!(!out.exists());
    // An unknown export keeps its own refusal.
    assert_eq!(
        refused(lekalo(&project, &["workspace", "export", "weather-api"])),
        ("runtime.refused".into(), "workspace-export-unknown".into())
    );
}
