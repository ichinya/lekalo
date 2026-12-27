mod support;

use lekalo_ci::external_cache::physical;
use lekalo_ci::fixture_process::{git, isolate_git, run};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;
use support::binary;

const ATTRIBUTES: &str = "tests/fixtures/binary/** -text !eol\n";
const OWNER: &str = "tests/fixtures/fixture-provenance.json";

fn gate(
    executable: &Path,
    repository: &Path,
    scratch: &Path,
    foreign: &Path,
    original: &[u8],
) -> Output {
    let foreign_index = foreign.join("foreign-index");
    let mut command = Command::new(executable);
    isolate_git(&mut command);
    let output = run(
        command
            .current_dir(repository)
            .env("GIT_DIR", foreign.join("foreign-git"))
            .env("GIT_COMMON_DIR", foreign.join("foreign-common"))
            .env("GIT_WORK_TREE", foreign)
            .env("GIT_INDEX_FILE", &foreign_index)
            .env("GIT_OBJECT_DIRECTORY", foreign.join("foreign-objects"))
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                foreign.join("foreign-alternates"),
            )
            .env("TMPDIR", scratch)
            .env("TEMP", scratch)
            .env("TMP", scratch),
        Duration::from_secs(90),
    )
    .unwrap();
    assert!(
        scratch.read_dir().unwrap().next().is_none(),
        "provenance canary leaked after child exit"
    );
    assert_eq!(
        fs::read(repository.join("tests/fixtures/binary/large.sqlite")).unwrap(),
        original,
        "provenance modified the source fixture"
    );
    assert_eq!(
        fs::read(foreign_index).unwrap(),
        b"unrelated caller index bytes"
    );
    output
}

fn assert_passed(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["binaryFixtures"], 1);
}

fn assert_refusal(output: Output, diagnostic: &str) {
    assert!(!output.status.success());
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(errors.contains(diagnostic), "{errors}");
}

#[test]
fn provenance_preserves_the_private_index_and_git_filtered_bytes() {
    let root = tempfile::Builder::new()
        .prefix("lekalo-fixture-git-test-")
        .tempdir()
        .unwrap();
    let repository = root.path().join("repository");
    let fixture_dir = repository.join("tests/fixtures/binary");
    fs::create_dir_all(&fixture_dir).unwrap();
    let attributes = repository.join(".gitattributes");
    fs::write(&attributes, ATTRIBUTES).unwrap();
    let mut original = vec![0; 256 * 1024];
    original.extend_from_slice(b"\r\nbinary\r\n");
    fs::write(fixture_dir.join("large.sqlite"), &original).unwrap();
    fs::write(
        repository.join(OWNER),
        json!({
            "manifestId": "dev.lekalo.fixture-provenance",
            "version": "test",
            "families": [{"family": "binary", "origin": "synthetic"}],
        })
        .to_string(),
    )
    .unwrap();
    git(&repository, &["init", "--quiet"], "test-init").unwrap();
    git(
        &repository,
        &["add", "--", ".gitattributes", "tests/fixtures"],
        "test-index",
    )
    .unwrap();
    fs::write(
        root.path().join("foreign-index"),
        b"unrelated caller index bytes",
    )
    .unwrap();
    let scratch = root.path().join("tmp");
    fs::create_dir(&scratch).unwrap();
    let executable = physical(&binary(
        "ci-fixture-provenance",
        option_env!("CARGO_BIN_EXE_ci-fixture-provenance"),
    ))
    .unwrap();
    let state = || gate(&executable, &repository, &scratch, root.path(), &original);

    // Repeated synchronous invocations cover input larger than a pipe buffer.
    for _ in 0..5 {
        assert_passed(state());
    }
    let index = repository.join(".git/index");
    let saved = fs::read(&index).unwrap();
    fs::write(&index, b"invalid-index").unwrap();
    assert_refusal(state(), "fixture Git failed: inventory");
    fs::write(&index, saved).unwrap();

    fs::write(&attributes, "tests/fixtures/binary/** text eol=lf\n").unwrap();
    assert_refusal(state(), "binary fixture must be -text");
    fs::write(
        &attributes,
        format!("{} filter=custody\n", ATTRIBUTES.trim_end()),
    )
    .unwrap();
    let executable_for_git = executable
        .to_str()
        .unwrap()
        .replace('\\', "/")
        .replace('\'', "'\"'\"'");
    let filter = format!("'{executable_for_git}' --test-corrupt-filter");
    git(
        &repository,
        &["config", "filter.custody.clean", &filter],
        "test-filter",
    )
    .unwrap();
    git(
        &repository,
        &["config", "filter.custody.required", "true"],
        "test-filter-required",
    )
    .unwrap();
    assert_refusal(state(), "clean filtering rewrites binary fixture bytes");

    fs::write(&attributes, ATTRIBUTES).unwrap();
    assert_passed(state());
    fs::rename(repository.join(".git"), repository.join(".git-held")).unwrap();
    assert_refusal(state(), "fixture Git failed: inventory");
}
