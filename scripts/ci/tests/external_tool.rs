mod support;

use lekalo_ci::external_cache::physical;
use lekalo_ci::sha256;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use support::{binary, git};
use tempfile::TempDir;

struct Fixture {
    _root: TempDir,
    source: PathBuf,
    host: PathBuf,
    cache: PathBuf,
    output: PathBuf,
    executable: PathBuf,
}

fn write(root: &Path, path: &str, data: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .trim()
        .into()
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let host = root.path().join("host");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&host).unwrap();
        git(&source, &["init", "--quiet"]);
        write(&source, "payload.txt", "pinned bytes\n");
        write(&source, "host-tests/tests/fixtures/demo/model.json", "{}\n");
        write(&source, "examples/demo/package.json", "{}\n");
        let adapter = "synthetic PHP entry\n";
        write(&source, "compat/adapter.php", adapter);
        write(
            &source,
            "host-tests/adapters/php-laravel/adapter.manifest.json",
            json!({
                "integrity": {"files": [{"path":"adapter.php", "bytes":adapter.len(),
                   "digest":format!("sha256:{}", sha256(adapter.as_bytes()))}]}
            })
            .to_string(),
        );
        for fixture in [
            "compat/build.php",
            "compat/main.php",
            "compat/packages.php",
            "compat/tests/process.php",
            "pilots/worklog-changelog/backends.json",
            "pilots/task-links/profile.json",
            "pilots/worklog-changelog/run.php",
            "pilots/task-links/TaskLinksStore.php",
            "pilots/task-links/task-links-worker.php",
        ] {
            write(&source, fixture, fixture);
        }
        write(
            &source,
            "Cargo.toml",
            "[package]\nname = \"fixture-service\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        );
        write(
            &source,
            "Cargo.lock",
            "version = 4\n\n[[package]]\nname = \"fixture-service\"\nversion = \"0.0.0\"\n",
        );
        write(
            &source,
            "src/main.rs",
            "fn main() { println!(\"native service\"); }\n",
        );
        write(&source, "services/demo.php", "script fixture");
        git(&source, &["add", "."]);
        git(&source, &["commit", "--quiet", "-m", "Pinned package"]);
        let commit = git(&source, &["rev-parse", "HEAD"]);
        let pin = json!({"repository": source, "commit": commit});
        let mut fixture_pin = pin.clone();
        fixture_pin["testFixtures"] = json!(["tests/fixtures/demo"]);
        fixture_pin["packageFixtures"] = json!(["examples/demo"]);
        write(&host, "external-tools.lock.json", json!({
            "packages": {
                "fixture": fixture_pin, "lekalo-php": pin, "lekalo-php-laravel": pin,
                "lekalo-sql": pin, "lekalo-typescript": pin
            },
            "services":{
                "fixture/native": {"package":"fixture","manifest":"Cargo.toml","binary":"fixture-service"},
                "storage-catalog/mysql": {"package":"fixture","manifest":"Cargo.toml","binary":"fixture-service"},
                "fixture/script": {"package":"fixture","interpreter":"php","script":"demo.php"},
                "fixture/package": {"package":"fixture"}
            }
        }).to_string());
        Self {
            // Exercise a mixed-separator cache override on Windows.
            cache: root.path().join("cache/pinned"),
            output: root.path().join("workflow-output"),
            executable: binary(
                "lekalo-external-tool",
                option_env!("CARGO_BIN_EXE_lekalo-external-tool"),
            ),
            _root: root,
            source,
            host,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .current_dir(&self.host)
            .env("LEKALO_EXTERNAL_TOOL_CACHE", &self.cache)
            .env("LEKALO_EXTERNAL_TOOLS", "{}")
            .env_remove("GITHUB_ENV")
            .env_remove("LEKALO_BIN")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("RUNTIME_PROFILE");
        command
    }
}

#[test]
fn clones_pinned_bytes_reuses_clean_checkouts_and_allows_explicit_overrides() {
    let fixture = Fixture::new();
    let source = fixture.command(&["fixture"]).output().unwrap();
    let checkout = PathBuf::from(stdout(&source));
    assert_eq!(
        fs::read(checkout.join("payload.txt")).unwrap(),
        b"pinned bytes\n"
    );
    assert_eq!(
        stdout(&source),
        stdout(&fixture.command(&["fixture"]).output().unwrap())
    );
    fs::write(checkout.join("payload.txt"), "changed\n").unwrap();
    let dirty = fixture.command(&["fixture"]).output().unwrap();
    assert!(!dirty.status.success());
    assert!(String::from_utf8_lossy(&dirty.stderr).contains("not the pinned clean checkout"));
    let override_path = fixture
        .command(&["fixture"])
        .env(
            "LEKALO_EXTERNAL_TOOLS",
            json!({"fixture": fixture.source}).to_string(),
        )
        .output()
        .unwrap();
    assert_eq!(
        Path::new(&stdout(&override_path)),
        physical(&fixture.source).unwrap()
    );
    assert!(!fixture.command(&["missing"]).status().unwrap().success());
}

#[test]
fn provisions_fixtures_and_builds_independent_native_service_files() {
    let fixture = Fixture::new();
    let provision = || {
        fixture
            .command(&["--provision"])
            .env("GITHUB_ENV", &fixture.output)
            .output()
            .unwrap()
    };
    stdout(&provision());
    stdout(&provision());
    assert_eq!(
        fs::read(fixture.host.join("tests/fixtures/demo/model.json")).unwrap(),
        b"{}\n"
    );
    assert_eq!(
        fs::read(fixture.host.join("examples/demo/package.json")).unwrap(),
        b"{}\n"
    );
    assert_eq!(
        fs::read(fixture.host.join("adapters/php-laravel/adapter.php")).unwrap(),
        b"synthetic PHP entry\n"
    );
    assert_eq!(
        physical(&fixture.host.join("tests/external/fixture")).unwrap(),
        physical(Path::new(&stdout(
            &fixture.command(&["fixture"]).output().unwrap()
        )))
        .unwrap()
    );
    let env = fs::read_to_string(&fixture.output).unwrap();
    assert!(env.lines().any(|line| line.starts_with("LEKALO_PHP_SRC=")));
    let storage: Value = serde_json::from_str(
        env.lines()
            .find_map(|line| line.strip_prefix("LEKALO_STORAGE_PROVIDER="))
            .unwrap(),
    )
    .unwrap();
    let services = env
        .lines()
        .find_map(|line| line.strip_prefix("LEKALO_SERVICES="))
        .unwrap();
    let services: Value = serde_json::from_str(services).unwrap();
    assert_eq!(storage, services["storage-catalog/mysql"]);
    assert_eq!(storage, services["fixture/native"]);
    let explicit: Value = serde_json::from_str(&stdout(
        &fixture
            .command(&["--service-environment"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(services, explicit);
    assert!(services.get("fixture/package").is_none());
    let mut all: Value = serde_json::from_str(&stdout(
        &fixture
            .command(&["--service-environment", "--with-packages"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    let owner = stdout(&fixture.command(&["fixture"]).output().unwrap());
    assert_eq!(
        all.as_object_mut()
            .unwrap()
            .remove("fixture/package")
            .unwrap(),
        format!("path:{owner}")
    );
    assert_eq!(services, all);

    stdout(&fixture.command(&["--build-services"]).output().unwrap());
    let script = fixture.host.join("target/external-services/debug/demo.php");
    let args = services["fixture/script"]["command"].as_array().unwrap();
    assert_eq!(args.len(), 2);
    assert_eq!(args[0], "php");
    let selected = Path::new(args[1].as_str().unwrap());
    assert!(selected.is_absolute());
    // Windows may spell the temporary directory using an 8.3 alias.
    assert_eq!(physical(selected).unwrap(), physical(&script).unwrap());
    assert_eq!(fs::read(&script).unwrap(), b"script fixture");
    let bin = fixture
        .host
        .join("target/external-services/debug")
        .join(format!("fixture-service{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(
        stdout(&Command::new(&bin).output().unwrap()),
        "native service"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(bin).unwrap().nlink(), 1);
    }

    let destination = fixture.host.join("tests/fixtures/demo/model.json");
    fs::write(&destination, "local edit").unwrap();
    assert!(!provision().status.success());
    assert_eq!(fs::read(destination).unwrap(), b"local edit");
}

#[test]
fn rejects_owner_script_execution_and_ambiguous_service_entries() {
    let fixture = Fixture::new();
    let output = fixture
        .command(&["fixture", "scripts/probe.mjs"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Usage:"));
    let file = fixture.host.join("external-tools.lock.json");
    let mut lock: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for bad in [
        json!({"script":"scripts/probe.mjs"}),
        json!({"script":"../demo.php","interpreter":"php"}),
        json!({"script":"demo.php","interpreter":"../php"}),
        json!({"script":"demo.php","interpreter":"other"}),
        json!({"script":"demo.exe","interpreter":"php"}),
        json!({"manifest":"Cargo.toml"}),
        json!({"binary":"incomplete"}),
    ] {
        let mut entry = bad;
        entry["package"] = json!("fixture");
        lock["services"]["fixture/package"] = entry;
        fs::write(&file, lock.to_string()).unwrap();
        assert!(!fixture
            .command(&["--service-environment"])
            .output()
            .unwrap()
            .status
            .success());
    }
}

#[test]
fn stages_the_index_and_external_packages_outside_the_checkout() {
    let fixture = Fixture::new();
    git(&fixture.host, &["init", "--quiet"]);
    // checkout-index applies the host's line-ending rules, including core.autocrlf.
    write(&fixture.host, ".gitattributes", "src/tool.rs text eol=lf\n");
    write(&fixture.host, "src/tool.rs", "staged\n");
    git(
        &fixture.host,
        &[
            "add",
            ".gitattributes",
            "src/tool.rs",
            "external-tools.lock.json",
        ],
    );
    write(&fixture.host, "src/tool.rs", "edited\n");
    write(&fixture.host, "private.txt", "untracked\n");
    let run = |parent: &Path| {
        fixture
            .command(&["--stage"])
            .env("BB_THREAD_STORAGE", parent)
            .output()
            .unwrap()
    };
    assert!(!run(&fixture.host).status.success());
    let root = PathBuf::from(stdout(&run(fixture._root.path())));
    assert_eq!(
        root.parent().unwrap(),
        physical(fixture._root.path()).unwrap()
    );
    assert_eq!(fs::read(root.join("src/tool.rs")).unwrap(), b"staged\n");
    assert!(!root.join("private.txt").exists());
    assert!(root.join("tests/external/fixture/payload.txt").is_file());
    assert!(root.join("examples/demo/package.json").is_file());
    assert!(root.join("adapters/php-laravel/adapter.php").is_file());
    assert!(!fixture.host.join("tests").exists());
    assert!(!fixture.host.join("examples").exists());
    assert!(!fixture.host.join("adapters").exists());
    #[cfg(unix)]
    {
        let parent = fixture._root.path().join(r"folder\with spaces");
        fs::create_dir(&parent).unwrap();
        let other = PathBuf::from(stdout(&run(&parent)));
        assert_eq!(other.parent().unwrap(), physical(&parent).unwrap());
        assert_eq!(fs::read(other.join("src/tool.rs")).unwrap(), b"staged\n");
        std::os::unix::fs::symlink("src/tool.rs", fixture.host.join("link")).unwrap();
        git(&fixture.host, &["add", "link"]);
        assert!(!run(&parent).status.success());
        assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    }
}
