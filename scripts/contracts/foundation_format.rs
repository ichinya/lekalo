use crate::schema_names_at;
use lekalo_contract_gates::diagnostic_registry::{entries, id, Registry};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, read_json_at, repository, sha256, snapshot_files,
    Result,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Deserialize)]
struct Portability {
    files: Vec<Pin>,
}

#[derive(Deserialize)]
struct Pin {
    path: String,
    sha256: String,
}

pub fn pinned_bytes() -> Result<()> {
    pinned_bytes_at(repository())
}

fn pinned_bytes_at(root: &Path) -> Result<()> {
    let source = fs::read(root.join("tests/fixtures/format/portability/manifest.json"))?;
    let manifest: Portability = serde_json::from_slice(&source)?;
    assert_eq!(manifest.files.len(), 2, "portability manifest size");
    for file in manifest.files {
        let expected = format!("sha256:{}", file.sha256);
        assert_eq!(
            sha256(fs::read(root.join(&file.path))?),
            expected,
            "committed bytes drifted: {}",
            file.path
        );
    }
    Ok(())
}

fn run(binary: &Path, project: &Path) -> Result<()> {
    let output = capture_for(
        Command::new(binary).current_dir(project).arg("format"),
        1024 * 1024,
        Duration::from_secs(120),
    )?;
    check_status(&output, &["format"], 0)
}

pub fn copy_fixture(source: &Path, project: &Path) -> Result<()> {
    for name in snapshot_files(source)?.keys() {
        let destination = project.join(name);
        fs::create_dir_all(destination.parent().unwrap())?;
        fs::copy(source.join(name), destination)?;
    }
    Ok(())
}

pub fn portability() -> Result<Value> {
    let binary = checkout_binary()?;
    if !binary.is_file() {
        return Err(format!("binary-missing: {}", binary.display()).into());
    }
    pinned_bytes()?;
    let fixtures = repository().join("tests/fixtures/format");
    let working = tempfile::Builder::new()
        .prefix("lekalo-format-portability-")
        .tempdir()?;
    for (seed, expected) in [
        ("crlf-seed", "crlf-expected"),
        ("unicode-seed", "unicode-expected"),
    ] {
        let project = working.path().join(seed);
        copy_fixture(&fixtures.join("portability").join(seed), &project)?;
        run(&binary, &project)?;
        let produced = project.join("lekalo/project.yaml");
        let bytes = fs::read(&produced)?;
        let expected = fixtures
            .join("portability")
            .join(expected)
            .join("lekalo/project.yaml");
        assert!(
            bytes == fs::read(expected)?,
            "{seed}: output differs from the reviewed bytes"
        );
        assert!(
            !bytes.windows(2).any(|window| window == b"\r\n"),
            "output must use LF"
        );
        assert_eq!(bytes.last(), Some(&b'\n'), "missing final newline");
        let modified = fs::metadata(&produced)?.modified()?;
        run(&binary, &project)?;
        assert_eq!(
            fs::metadata(&produced)?.modified()?,
            modified,
            "repeat run is a no-op"
        );
    }
    let project = working.path().join("golden");
    copy_fixture(&fixtures.join("planner-canonical"), &project)?;
    let writer_lock = Path::new(".lekalo/cache/writer.lock");
    let mut before = snapshot_files(&project)?;
    before.remove(writer_lock);
    run(&binary, &project)?;
    let mut after = snapshot_files(&project)?;
    after.remove(writer_lock);
    assert!(
        after == before,
        "the committed golden is a fixed point on this platform"
    );

    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        name => name,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "x86" => "ia32",
        "aarch64" => "arm64",
        other => other,
    };
    Ok(
        json!({"ok": true, "gate": "format-portability", "platform": format!("{os}-{arch}"), "cases": 3}),
    )
}

fn live_registry(root: &Path) -> Result<()> {
    let base = std::env::var("LEKALO_UNION_BASE").unwrap_or_default();
    if base.starts_with('-') {
        return Err(
            "registry union guard: invalid LEKALO_UNION_BASE: expected a non-option ref".into(),
        );
    }
    let mut command = if let Some(binary) =
        std::env::var_os("LEKALO_REGISTRY_UNION_BIN").filter(|path| !path.is_empty())
    {
        Command::new(std::path::absolute(PathBuf::from(binary))?)
    } else {
        let mut cargo = Command::new("cargo");
        cargo.args([
            "run",
            "--quiet",
            "--locked",
            "--manifest-path",
            "scripts/ci/Cargo.toml",
            "--bin",
            "ci-registry-union",
            "--",
        ]);
        cargo
    };
    if !base.is_empty() {
        command.args(["--base", &base]);
    }
    let output = capture_for(
        command.current_dir(root),
        1024 * 1024,
        Duration::from_secs(180),
    )?;
    check_status(&output, &["ci-registry-union"], 0)
}

const FORMAT_RULES: [(&str, &[&str]); 11] = [
    ("diff", &["denied"]),
    ("comments-loss", &["denied", "valid"]),
    ("semantic-change", &["invalid"]),
    ("selection-invalid", &["invalid"]),
    ("source-changed", &["denied"]),
    ("write-failed", &["invalid"]),
    ("recovery-required", &["invalid"]),
    ("limit-exceeded", &["invalid"]),
    ("unsupported-surface", &["unsupported"]),
    ("locked", &["denied"]),
    ("stdin-loss", &["denied"]),
];

pub fn contracts(root: &Path) -> Result<Value> {
    live_registry(root)?;
    let schemas = schema_names_at(
        root,
        &[
            ("policy", "format-policy.schema.v0.8.0.json"),
            ("report", "format-report.schema.v0.8.0.json"),
            ("registry", "diagnostic-registry.schema.v0.8.0.json"),
        ],
    )?;
    let policy = read_json_at(root, "contracts/format-policy.v0.8.0.json")?;
    schemas.validate("policy", &policy)?;
    assert_eq!(policy["schema_version"], "lekalo/format-policy/v0.8.0");
    assert_eq!(policy["identity"], "dev.lekalo.format-policy@0.8.0");
    let mut body = policy.clone();
    body.as_object_mut().unwrap().shift_remove("policyDigest");
    body.sort_all_objects();
    assert_eq!(policy["policyDigest"], sha256(body.to_string()));
    assert_eq!(policy["modelVersion"], "0.2.16");
    assert_eq!(policy["limits"]["maxDocumentBytes"], 8 * 1024 * 1024);
    let sets = policy["ordering"]["setLists"].as_array().unwrap();
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0]["member"], "modules[].imports");

    let registry = Registry::load_at(root)?;
    let successor = &registry.successor;
    schemas.validate("registry", successor)?;
    assert_eq!(
        successor["schema_version"],
        "lekalo/diagnostic-registry/v0.8.0"
    );
    assert_eq!(
        successor["identity"],
        "dev.lekalo.diagnostic-registry@0.8.0"
    );
    assert_eq!(successor["registry_version"], "0.8.0");
    assert_eq!(successor["closed"], true);
    registry.assert_admitted_family("format.", FORMAT_RULES.len())?;
    for (index, (suffix, statuses)) in FORMAT_RULES.into_iter().enumerate() {
        let name = format!("format.{suffix}");
        let entry = entries(successor)
            .iter()
            .find(|row| id(row) == name)
            .expect("format diagnostic");
        assert_eq!(entry["code"], format!("LEK-FORMAT-{:03}", index + 1));
        assert_eq!(entry["allowed_statuses"], json!(statuses), "{name}");
        assert_eq!(entry["lifecycle"], "active");
        assert_eq!(entry["message_id"], entry["id"]);
    }

    let report = json!({
        "schema_version": "lekalo/format-report/v0.8.0", "identity": "dev.lekalo.format-report@0.8.0",
        "mode": "check", "complete": true, "policy": {"version": "0.8.0", "digest": policy["policyDigest"]},
        "model": {"version": "0.2.16"}, "ir": {"version": "0.2.16"}, "scope": {"kind": "all", "selector": null},
        "files": [{"path": "lekalo/project.yaml", "syntax": "yaml", "action": "changed",
            "bytesBefore": 5, "bytesAfter": 7, "sha256Before": "a".repeat(64), "sha256After": "b".repeat(64), "equal": true}],
        "summary": {"selected": 1, "changed": 1, "unchanged": 0, "applied": 0, "lossCount": 0},
    });
    schemas.validate("report", &report)?;
    pinned_bytes_at(root)?;
    Ok(json!({
        "ok": true, "gate": "format-contracts", "policyDigest": policy["policyDigest"],
        "registryEntries": entries(successor).len(), "formatFamily": FORMAT_RULES.len(),
    }))
}
