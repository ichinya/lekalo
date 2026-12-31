use super::*;
#[cfg(windows)]
use std::process::Command;
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    context: Context,
    source: PathBuf,
    artifact: PathBuf,
    destination: PathBuf,
    digest: String,
}

impl Fixture {
    fn new(platform: &str, profile: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let (image, image_os, arch) = match platform {
            "win32" => ("windows-latest", "win25", "x64"),
            "darwin" => ("macos-latest", "macos26", "arm64"),
            _ => ("ubuntu-26.04", "ubuntu26", "x64"),
        };
        let context = Context {
            source_sha: "a".repeat(40),
            run_id: "1234".into(),
            attempt: "1".into(),
            platform: platform.into(),
            image: image.into(),
            image_os: image_os.into(),
            arch: arch.into(),
            profile: profile.into(),
        };
        let source = root.path().join("source");
        let artifact = root.path().join("artifact");
        let destination = root.path().join("target");
        fs::create_dir(&destination).unwrap();
        for binary in binaries(&context).unwrap() {
            let path = source.join(binary.target);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &binary.name).unwrap();
        }
        let digest = prepare(&source, &artifact, &context).unwrap();
        Self {
            root,
            context,
            source,
            artifact,
            destination,
            digest,
        }
    }

    fn verify(&self) -> Result<Value> {
        verify(
            &self.artifact,
            &self.destination,
            &self.digest,
            &self.context,
        )
    }

    fn assert_empty_destination(&self) {
        assert!(fs::read_dir(&self.destination).unwrap().next().is_none());
    }

    fn mutate_manifest(&mut self, edit: impl FnOnce(&mut Value)) {
        let path = self.artifact.join(MANIFEST);
        let mut manifest = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut manifest);
        let raw = serde_json::to_vec(&manifest).unwrap();
        self.digest = sha256(&raw);
        fs::write(path, raw).unwrap();
    }
}

#[test]
fn installs_the_exact_set_for_each_platform_and_profile() {
    for platform in ["linux", "win32", "darwin"] {
        for profile in ["debug", "release"] {
            let fixture = Fixture::new(platform, profile);
            let manifest = fixture.verify().unwrap();
            let files = manifest["files"].as_array().unwrap();
            let expected = 1
                + service_binaries().unwrap().len()
                + lekalo_ci::service_scripts().unwrap().len()
                + if profile == "debug" { 6 } else { 0 };
            assert_eq!(files.len(), expected);
            for binary in binaries(&fixture.context).unwrap() {
                let path = fixture.destination.join(binary.target);
                assert_eq!(fs::read(&path).unwrap(), binary.name.as_bytes());
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(
                        fs::metadata(path).unwrap().permissions().mode() & 0o777,
                        0o755
                    );
                }
            }
            let dirs = fs::read_dir(&fixture.destination)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect::<BTreeSet<_>>();
            let mut expected = BTreeSet::from([profile.to_owned(), "external-services".into()]);
            if profile == "debug" {
                expected.insert("test-fixtures".into());
            }
            assert_eq!(dirs, expected);
            assert!(fixture
                .verify()
                .unwrap_err()
                .to_string()
                .contains("existing executable"));
        }
    }
}

#[test]
fn script_arguments_keep_their_filename_and_are_digest_checked_before_install() {
    for script in lekalo_ci::service_scripts().unwrap() {
        let fixture = Fixture::new("win32", "release");
        let path = fixture.artifact.join(&script);
        assert_eq!(fs::read(&path).unwrap(), script.as_bytes());
        fs::write(&path, "x".repeat(script.len())).unwrap();
        assert!(fixture
            .verify()
            .unwrap_err()
            .to_string()
            .contains("digest mismatch"));
        fixture.assert_empty_destination();
    }
}

#[test]
fn checks_every_context_field_before_touching_destination() {
    for (field, wrong) in [
        ("sourceSha", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        ("runId", "1235"),
        ("attempt", "2"),
        ("platform", "darwin"),
        ("arch", "arm64"),
        ("image", "ubuntu-24.04"),
        ("imageOS", "ubuntu24"),
        ("profile", "release"),
    ] {
        let mut fixture = Fixture::new("linux", "debug");
        fixture.mutate_manifest(|manifest| manifest[field] = json!(wrong));
        assert!(fixture
            .verify()
            .unwrap_err()
            .to_string()
            .contains(&format!("context mismatch: {field}")));
        fixture.assert_empty_destination();
    }
}

#[test]
fn rejects_malformed_inventory_even_when_its_digest_matches() {
    let edits: [fn(&mut Value); 10] = [
        |manifest| manifest["schemaVersion"] = json!(2),
        |manifest| manifest["extra"] = json!(true),
        |manifest| manifest["files"][0]["file"] = json!("../escape"),
        |manifest| manifest["files"][0]["file"] = json!("/absolute/path"),
        |manifest| manifest["files"][0]["name"] = json!("foreign"),
        |manifest| {
            manifest["files"].as_array_mut().unwrap().pop();
        },
        |manifest| manifest["files"][0]["bytes"] = json!(999),
        |manifest| manifest["files"][0]["sha256"] = json!("b".repeat(64)),
        |manifest| manifest["files"][0]["bytes"] = json!(-1),
        |manifest| manifest["files"][0]["mode"] = json!(777),
    ];
    for change in edits {
        let mut fixture = Fixture::new("linux", "debug");
        fixture.mutate_manifest(change);
        assert!(fixture.verify().is_err());
        fixture.assert_empty_destination();
    }
}

#[test]
fn rejects_changed_missing_or_unexpected_package_files() {
    let fixture = Fixture::new("linux", "debug");
    let cli = fixture.artifact.join("lekalo");
    fs::write(&cli, "other!").unwrap();
    assert!(fixture
        .verify()
        .unwrap_err()
        .to_string()
        .contains("digest mismatch"));
    fs::write(&cli, "lekalo").unwrap();
    let unknown = fixture.artifact.join("unexpected");
    fs::write(&unknown, "").unwrap();
    assert!(fixture
        .verify()
        .unwrap_err()
        .to_string()
        .contains("contents"));
    fs::remove_file(unknown).unwrap();
    let first_service = service_binaries().unwrap().into_iter().next().unwrap();
    fs::remove_file(fixture.artifact.join(first_service)).unwrap();
    assert!(fixture.verify().is_err());
    fixture.assert_empty_destination();
    fs::write(fixture.artifact.join(MANIFEST), "{}").unwrap();
    assert!(fixture
        .verify()
        .unwrap_err()
        .to_string()
        .contains("Manifest digest"));
    fixture.assert_empty_destination();
}

#[test]
fn requires_a_valid_context_and_binds_the_producer_attempt() {
    let fixture = Fixture::new("linux", "debug");
    assert_eq!(
        verify(
            &fixture.artifact,
            &fixture.destination,
            "",
            &fixture.context
        )
        .unwrap_err()
        .to_string(),
        "Missing producer manifest digest"
    );
    let mut context = fixture.context.clone();
    context.attempt = "0".into();
    assert!(verify(
        &fixture.artifact,
        &fixture.destination,
        &fixture.digest,
        &context
    )
    .unwrap_err()
    .to_string()
    .contains("attempt"));
    context.attempt = "2".into();
    let another = fixture.root.path().join("another-artifact");
    let another_digest = prepare(&fixture.source, &another, &context).unwrap();
    assert_ne!(another_digest, fixture.digest);
    assert!(verify(
        &another,
        &fixture.destination,
        &another_digest,
        &fixture.context
    )
    .unwrap_err()
    .to_string()
    .contains("attempt"));
    fixture.assert_empty_destination();
    assert_eq!(fixture.verify().unwrap()["attempt"], "1");
}

#[test]
fn refuses_linked_directories_and_files() {
    let fixture = Fixture::new("linux", "debug");
    let outside = fixture.root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let link = fixture.destination.join("debug");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(windows)]
    {
        let command = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&link, &outside])
            .output()
            .unwrap();
        assert!(
            command.status.success(),
            "{}",
            String::from_utf8_lossy(&command.stderr)
        );
    }
    assert!(fixture
        .verify()
        .unwrap_err()
        .to_string()
        .contains("plain directory"));
    assert!(fs::read_dir(outside).unwrap().next().is_none());
    #[cfg(unix)]
    {
        fs::remove_file(link).unwrap();
        let cli = fixture.artifact.join("lekalo");
        fs::remove_file(&cli).unwrap();
        std::os::unix::fs::symlink(fixture.source.join("debug/lekalo"), &cli).unwrap();
        assert!(fixture
            .verify()
            .unwrap_err()
            .to_string()
            .contains("plain file"));
        fixture.assert_empty_destination();
    }
}
