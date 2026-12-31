use super::*;
use serde_json::{json, Value};
use std::path::PathBuf;
use tempfile::TempDir;

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Fixture {
    root: TempDir,
    binary: PathBuf,
    services: PathBuf,
    artifact: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("built-cli");
        let services = root.path().join("services");
        let artifact = root.path().join("artifact");
        fs::write(&binary, "fixture executable bytes").unwrap();
        fs::write(root.path().join(PRIVACY_CHECKER), "fixture privacy checker").unwrap();
        fs::create_dir(&services).unwrap();
        for name in service_binaries()
            .unwrap()
            .union(&lekalo_ci::service_scripts().unwrap())
        {
            fs::write(services.join(name), "fixture service bytes").unwrap();
        }
        Self {
            root,
            binary,
            services,
            artifact,
        }
    }

    fn prepare(&self, strip: bool) -> Result<Manifest> {
        prepare(
            &self.binary,
            &self.services,
            &self.artifact,
            SHA,
            "linux",
            "x64",
            strip,
        )
    }

    fn verify(&self) -> Result<Manifest> {
        verify(&self.artifact, SHA, "linux", "x64")
    }

    fn edit_manifest(&self, edit: impl FnOnce(&mut Value)) {
        let path = self.artifact.join(MANIFEST);
        let mut manifest = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut manifest);
        fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    }
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn restores_permissions_after_checking_the_binary_and_every_service() {
    let fixture = Fixture::new();
    let manifest = fixture.prepare(false).unwrap();
    #[cfg(unix)]
    for path in [BINARY, PRIVACY_CHECKER]
        .map(|name| fixture.artifact.join(name))
        .into_iter()
        .chain(
            manifest
                .services
                .keys()
                .map(|name| fixture.artifact.join(SERVICE_DIR).join(name)),
        )
    {
        set_mode(&path, 0o644);
    }
    assert_eq!(fixture.verify().unwrap(), manifest);
    #[cfg(unix)]
    for path in [BINARY, PRIVACY_CHECKER]
        .map(|name| fixture.artifact.join(name))
        .into_iter()
        .chain(
            manifest
                .services
                .keys()
                .map(|name| fixture.artifact.join(SERVICE_DIR).join(name)),
        )
    {
        assert_eq!(mode(&path), 0o755);
    }
}

#[test]
fn rejects_mismatched_sha_runtime_and_malformed_manifests() {
    let fixture = Fixture::new();
    fixture.prepare(false).unwrap();
    for (sha, platform, arch) in [
        ("short", "linux", "x64"),
        ("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "linux", "x64"),
        (SHA, "darwin", "x64"),
        (SHA, "linux", "arm64"),
    ] {
        assert!(verify(&fixture.artifact, sha, platform, arch).is_err());
    }
    for (field, invalid) in [
        ("binary", json!("../built-cli")),
        ("schemaVersion", json!(2)),
        ("platform", json!("win32")),
        ("arch", json!("arm64")),
        ("bytes", json!(0)),
        ("bytes", json!("24")),
        ("sha256", json!("bad")),
    ] {
        let fixture = Fixture::new();
        fixture.prepare(false).unwrap();
        fixture.edit_manifest(|manifest| manifest[field] = invalid);
        assert!(fixture
            .verify()
            .unwrap_err()
            .to_string()
            .contains("manifest"));
    }
}

#[test]
fn refuses_tampered_and_truncated_binaries() {
    let fixture = Fixture::new();
    fixture.prepare(false).unwrap();
    for content in ["fixture executable byte!", "short"] {
        fs::write(fixture.artifact.join(BINARY), content).unwrap();
        assert!(fixture
            .verify()
            .unwrap_err()
            .to_string()
            .contains("digest or size"));
    }
}

#[test]
fn refuses_missing_malformed_and_linked_artifacts() {
    let fixture = Fixture::new();
    fixture.prepare(false).unwrap();
    let manifest = fixture.artifact.join(MANIFEST);
    fs::write(&manifest, "{").unwrap();
    assert!(fixture.verify().is_err());
    fs::remove_file(&manifest).unwrap();
    assert!(fixture.verify().is_err());
    let link = fixture.root.path().join("linked-artifact");
    for (original, link) in [(&fixture.artifact, &link), (&fixture.artifact, &manifest)] {
        #[cfg(unix)]
        std::os::unix::fs::symlink(original, link).unwrap();
        #[cfg(windows)]
        assert!(Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([link, original])
            .status()
            .unwrap()
            .success());
    }
    assert!(verify(&link, SHA, "linux", "x64")
        .unwrap_err()
        .to_string()
        .contains("plain artifact directory"));
    assert!(fixture
        .verify()
        .unwrap_err()
        .to_string()
        .contains("plain file"));
}

#[test]
fn refuses_existing_destinations_wrong_producers_and_empty_cargo_output() {
    let fixture = Fixture::new();
    fixture.prepare(false).unwrap();
    assert!(fixture.prepare(false).is_err());
    assert!(fixture.artifact.join(BINARY).is_file());
    let another = fixture
        .root
        .path()
        .join("new-checkout-target/contracts-cli");
    assert!(prepare(
        &fixture.binary,
        &fixture.services,
        &another,
        SHA,
        "darwin",
        "x64",
        false
    )
    .is_err());
    let prepared = prepare(
        &fixture.binary,
        &fixture.services,
        &another,
        SHA,
        "linux",
        "x64",
        false,
    )
    .unwrap();
    assert_eq!(verify(&another, SHA, "linux", "x64").unwrap(), prepared);
    fs::write(&fixture.binary, "").unwrap();
    let empty = fixture.root.path().join("empty");
    assert!(prepare(
        &fixture.binary,
        &fixture.services,
        &empty,
        SHA,
        "linux",
        "x64",
        false
    )
    .unwrap_err()
    .to_string()
    .contains("empty"));
}

#[test]
fn validates_the_whole_service_set_before_restoring_execution() {
    for kind in [
        "missing",
        "tampered",
        "extra-manifest-entry",
        "tampered-checker",
    ] {
        let fixture = Fixture::new();
        let manifest = fixture.prepare(false).unwrap();
        let name = manifest.services.keys().next().unwrap();
        let service = fixture.artifact.join(SERVICE_DIR).join(name);
        #[cfg(unix)]
        let binary = fixture.artifact.join(BINARY);
        #[cfg(unix)]
        set_mode(&binary, 0o644);
        match kind {
            "missing" => fs::remove_file(service).unwrap(),
            "tampered" => fs::write(service, "tampered").unwrap(),
            "tampered-checker" => {
                fs::write(fixture.artifact.join(PRIVACY_CHECKER), "tampered").unwrap()
            }
            _ => fixture.edit_manifest(|manifest| {
                manifest["services"]["foreign-service"] = manifest["services"][name].clone();
            }),
        }
        assert!(fixture.verify().is_err(), "{kind}");
        #[cfg(unix)]
        assert_eq!(mode(&binary), 0o644, "{kind}");
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn strips_only_the_packaged_copy_and_preserves_its_behavior() {
    let fixture = Fixture::new();
    let source = fixture.root.path().join("main.c");
    fs::write(
        &source,
        "#include <stdio.h>\nint main(void) { puts(\"contracts CLI fixture\"); return 0; }\n",
    )
    .unwrap();
    let cc = Command::new("cc")
        .arg("-g")
        .arg(source)
        .arg("-o")
        .arg(&fixture.binary)
        .output()
        .unwrap();
    assert!(
        cc.status.success(),
        "{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let original = fs::read(&fixture.binary).unwrap();
    fs::write(fixture.binary.with_file_name(PRIVACY_CHECKER), &original).unwrap();
    for name in service_binaries().unwrap() {
        fs::write(fixture.services.join(name), &original).unwrap();
    }
    let expected = Command::new(&fixture.binary).output().unwrap().stdout;
    let manifest = fixture.prepare(true).unwrap();
    for script in lekalo_ci::service_scripts().unwrap() {
        assert_eq!(
            fs::read(fixture.artifact.join(SERVICE_DIR).join(script)).unwrap(),
            b"fixture service bytes"
        );
    }
    assert!(manifest.record.bytes < original.len() as u64);
    assert!(manifest.privacy_checker.bytes < original.len() as u64);
    assert_eq!(fs::read(&fixture.binary).unwrap(), original);
    assert_eq!(
        fs::read(fixture.binary.with_file_name(PRIVACY_CHECKER)).unwrap(),
        original
    );
    let packaged = fixture.artifact.join(BINARY);
    set_mode(&packaged, 0o644);
    assert_eq!(fixture.verify().unwrap(), manifest);
    assert_eq!(Command::new(&packaged).output().unwrap().stdout, expected);
    assert_eq!(
        Command::new(fixture.artifact.join(PRIVACY_CHECKER))
            .output()
            .unwrap()
            .stdout,
        expected
    );
    fs::write(packaged, "tampered stripped executable").unwrap();
    assert!(fixture.verify().is_err());
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn failed_strip_publishes_no_manifest_or_source_changes() {
    let fixture = Fixture::new();
    let original = fs::read(&fixture.binary).unwrap();
    assert!(fixture.prepare(true).is_err());
    assert!(!fixture.artifact.join(MANIFEST).exists());
    assert_eq!(fs::read(&fixture.binary).unwrap(), original);
    assert!(fixture.verify().is_err());
}
