use super::*;
use serde_json::{json, Value};
use tempfile::TempDir;

const TAG: &str = "v1.2.3";
const COMMIT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn release_fixture() -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    for target in TARGETS {
        let names = target.names(TAG).unwrap();
        let archive = temp.path().join(&names.archive);
        let executable = temp.path().join(&names.executable);
        fs::write(&archive, format!("archive fixture for {}", target.name)).unwrap();
        fs::write(
            &executable,
            format!("executable fixture for {}", target.name),
        )
        .unwrap();
        let record = json!({
            "tag": TAG,
            "version": "1.2.3",
            "target": target.name,
            "sourceCommit": COMMIT,
            "archive": names.archive,
            "archiveSha256": hash(&archive).unwrap(),
            "executable": names.executable,
            "binarySha256": hash(&executable).unwrap(),
        });
        fs::write(
            temp.path().join(names.manifest),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
    }
    temp
}

#[test]
fn published_release_and_both_cargo_package_versions_must_agree() {
    let mut release = Release {
        tag_name: TAG.into(),
        name: "1.2.3".into(),
        draft: false,
    };
    let mut packages: Vec<_> = WORKSPACE_PACKAGES
        .iter()
        .map(|name| Package {
            name: (*name).into(),
            version: "1.2.3".into(),
        })
        .collect();
    assert_eq!(
        validate_release(TAG, &release, Some(&packages)).unwrap(),
        "1.2.3"
    );
    release.name = TAG.into();
    assert_eq!(
        validate_release(TAG, &release, Some(&packages)).unwrap(),
        "1.2.3"
    );
    for i in 0..packages.len() {
        packages[i].version = "1.2.2".into();
        assert!(validate_release(TAG, &release, Some(&packages))
            .unwrap_err()
            .to_string()
            .contains("version differs"));
        packages[i].version = "1.2.3".into();
        assert!(validate_release(TAG, &release, Some(&packages[i..=i]))
            .unwrap_err()
            .to_string()
            .contains("Missing workspace package"));
    }
    release.draft = true;
    assert!(validate_release(TAG, &release, None)
        .unwrap_err()
        .to_string()
        .contains("published"));
    release.draft = false;
    release.tag_name = "v1.2.2".into();
    assert!(validate_release(TAG, &release, None)
        .unwrap_err()
        .to_string()
        .contains("tag mismatch"));
    release.tag_name = TAG.into();
    release.name = "1.2.2".into();
    assert!(validate_release(TAG, &release, None)
        .unwrap_err()
        .to_string()
        .contains("title"));
}

#[test]
fn validates_prerelease_tags_and_refuses_malformed_names() {
    assert_eq!(version_for_tag("v1.2.3-rc.1").unwrap(), "1.2.3-rc.1");
    assert_eq!(
        version_for_tag("v1.2.3-rc.1+build.2").unwrap(),
        "1.2.3-rc.1+build.2"
    );
    for invalid in [
        "1.2.3",
        "v01.2.3",
        "v1.2",
        "../v1.2.3",
        "v1.2.3\nextra",
        "--latest",
        "v1.2.3+",
        "v1.2.3-rc..1",
    ] {
        assert!(version_for_tag(invalid).is_err(), "{invalid:?}");
    }
    assert!(target("../unsupported").is_err());
}

#[test]
fn writes_a_repeatable_checksum_list_for_the_complete_five_target_set() {
    let fixture = release_fixture();
    let names = collect_assets(fixture.path(), TAG, COMMIT).unwrap();
    assert_eq!(names.len(), 16);
    let checksums = fs::read_to_string(fixture.path().join(CHECKSUMS)).unwrap();
    assert_eq!(checksums.lines().count(), 15);
    for name in names.iter().filter(|name| *name != CHECKSUMS) {
        assert!(checksums.contains(&format!(
            "{}  {name}\n",
            hash(&fixture.path().join(name)).unwrap()
        )));
    }
    assert_eq!(collect_assets(fixture.path(), TAG, COMMIT).unwrap(), names);
    assert_eq!(
        fs::read_to_string(fixture.path().join(CHECKSUMS)).unwrap(),
        checksums
    );
}

#[test]
fn missing_corrupt_and_extra_assets_block_collection() {
    let incomplete = tempfile::tempdir().unwrap();
    assert!(collect_assets(incomplete.path(), TAG, COMMIT).is_err());
    let names = TARGETS[0].names(TAG).unwrap();
    for (name, reason) in [
        (names.archive, "Archive checksum mismatch"),
        (names.executable, "Executable checksum mismatch"),
        ("unexpected.txt".into(), "exactly all five"),
    ] {
        let fixture = release_fixture();
        fs::write(fixture.path().join(name), "changed").unwrap();
        assert!(collect_assets(fixture.path(), TAG, COMMIT)
            .unwrap_err()
            .to_string()
            .contains(reason));
        assert!(!fixture.path().join(CHECKSUMS).exists());
    }
}

#[test]
fn rejects_build_records_with_mixed_tags_commits_targets_or_file_names() {
    for (field, invalid) in [
        ("sourceCommit", "cccccccccccccccccccccccccccccccccccccccc"),
        ("version", "1.2.2"),
        ("tag", "v1.2.2"),
        ("target", "unsupported"),
        ("archive", "../other"),
        ("executable", "../other"),
        ("binarySha256", "bad"),
    ] {
        let fixture = release_fixture();
        let path = fixture.path().join(TARGETS[0].names(TAG).unwrap().manifest);
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record[field] = json!(invalid);
        fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(
            collect_assets(fixture.path(), TAG, COMMIT).is_err(),
            "{field}"
        );
    }
}

#[test]
fn archives_contain_the_public_readme_and_exact_executable_bytes() {
    let (platform, arch) = platform_arch();
    let target = TARGETS
        .iter()
        .find(|target| target.platform == platform && target.arch == arch)
        .unwrap();
    check_archive(target);
}

#[test]
fn windows_zip_round_trips_on_every_build_host() {
    check_archive(target("x86_64-pc-windows-msvc").unwrap());
}

fn check_archive(target: &Target) {
    let stage = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let extracted = tempfile::tempdir().unwrap();
    let names = target.names(TAG).unwrap();
    let contents = stage.path().join(&names.stem);
    fs::create_dir(&contents).unwrap();
    let binary = target.binary_name();
    fs::write(contents.join(binary), b"executable fixture\0").unwrap();
    fs::write(contents.join("README.md"), "public readme").unwrap();
    fs::write(stage.path().join("unrelated.env"), "outside archive").unwrap();
    let archive = create_archive(stage.path(), output.path(), TAG, target).unwrap();
    extract_archive(&archive, extracted.path(), target).unwrap();
    let subdir = extracted.path().join(&names.stem);
    assert_eq!(fs::read_dir(extracted.path()).unwrap().count(), 1);
    let files = fs::read_dir(&subdir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(files, BTreeSet::from(["README.md".into(), binary.into()]));
    assert_eq!(
        hash(&subdir.join(binary)).unwrap(),
        hash(&contents.join(binary)).unwrap()
    );
}

#[test]
fn verifies_uploaded_bytes_against_local_release_assets() {
    let local = release_fixture();
    let downloaded = release_fixture();
    let names = collect_assets(local.path(), TAG, COMMIT).unwrap();
    collect_assets(downloaded.path(), TAG, COMMIT).unwrap();
    verify_downloaded(local.path(), downloaded.path(), &names).unwrap();
    fs::write(downloaded.path().join(&names[0]), "corrupted upload").unwrap();
    assert!(verify_downloaded(local.path(), downloaded.path(), &names)
        .unwrap_err()
        .to_string()
        .contains("Uploaded asset differs"));
    let empty = tempfile::tempdir().unwrap();
    assert!(verify_downloaded(local.path(), empty.path(), &names).is_err());
}
