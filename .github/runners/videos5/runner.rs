//! Linux listener entrypoint and job hooks, compiled into the runner image.
use std::io::{self, Error};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{env, thread};

type Result<T> = io::Result<T>;

fn required(key: &str) -> Result<String> {
    env::var(key)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::other(format!("Missing {key}")))
}

fn run(command: &mut Command) -> Result<String> {
    let output = command.stderr(Stdio::inherit()).output()?;
    if !output.status.success() {
        return Err(Error::other(format!(
            "{:?}: {}",
            command.get_program(),
            output.status
        )));
    }
    Ok(String::from_utf8(output.stdout)
        .map_err(Error::other)?
        .trim_end()
        .to_owned())
}

fn trusted(repository: &str, event: &str) -> Result<()> {
    if repository != "ichinya/lekalo" {
        return Err(Error::other("Unexpected repository"));
    }
    match event {
        "push" | "workflow_dispatch" => Ok(()),
        "pull_request" => {
            let payload = required("GITHUB_EVENT_PATH")?;
            if !Path::new(&payload).is_file() {
                return Err(Error::other("Expected an event file"));
            }
            run(Command::new("jq").args([
                "-e",
                r#".pull_request.head.repo.full_name == "ichinya/lekalo""#,
                &payload,
            ]))?;
            Ok(())
        }
        _ => Err(Error::other("Unexpected runner event")),
    }
}

fn prepare() -> Result<()> {
    trusted(
        &required("GITHUB_REPOSITORY")?,
        &required("GITHUB_EVENT_NAME")?,
    )?;
    // setup-php can disable extensions globally. Restore this worker's baseline.
    run(Command::new("sudo").args([
        "rsync",
        "-a",
        "--delete",
        "/opt/ci-php-baseline/cli/",
        "/etc/php/8.3/cli/",
    ]))?;
    for (name, path) in [
        ("php", "/usr/bin/php8.3"),
        ("php-config", "/usr/bin/php-config8.3"),
    ] {
        run(Command::new("sudo").args(["update-alternatives", "--set", name, path]))?;
    }
    Ok(())
}

fn private_daemon(expected: &str) -> Result<()> {
    if run(Command::new("docker").args(["info", "--format", "{{.Name}}"]))? != expected {
        return Err(Error::other("Unexpected Docker daemon"));
    }
    Ok(())
}

fn workspace(root: &Path, path: &Path) -> Result<PathBuf> {
    let work = root.join("_work").canonicalize()?;
    let actual = path.canonicalize()?;
    if !path.starts_with(root.join("_work"))
        || !actual.starts_with(&work)
        || actual == work
        || !actual.is_dir()
    {
        return Err(Error::other("Unexpected workspace path"));
    }
    Ok(actual)
}

fn cleanup(root: &Path, daemon: &str) -> Result<()> {
    private_daemon(daemon)?;
    for (list, remove) in [
        (
            &["ps", "-aq", "--filter", "status=exited"][..],
            ["rm", "-f"],
        ),
        (
            &["volume", "ls", "-q", "--filter", "dangling=true"][..],
            ["volume", "rm"],
        ),
    ] {
        let items = run(Command::new("docker").args(list))?;
        if !items.is_empty() {
            run(Command::new("docker").args(remove).args(items.lines()))?;
        }
    }
    if let Some(path) = env::var_os("GITHUB_WORKSPACE").filter(|p| !p.is_empty()) {
        let dir = workspace(root, Path::new(&path))?;
        let uid = run(Command::new("id").arg("-u"))?;
        let gid = run(Command::new("id").arg("-g"))?;
        run(Command::new("sudo")
            .args(["chown", "-R", &format!("{uid}:{gid}"), "--"])
            .arg(dir))?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let mode = env::args().nth(1).unwrap_or_default();
    if mode == "prepare" {
        return prepare();
    }
    let root = PathBuf::from(required("RUNNER_ROOT")?);
    let daemon = required("CI_DOCKER_NAME")?;
    match mode.as_str() {
        "start" => {
            for _ in 0..60 {
                if Command::new("docker")
                    .arg("info")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()?
                    .success()
                {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
            private_daemon(&daemon)?;
            env::set_current_dir(root)?;
            Err(Command::new("./run.sh").exec())
        }
        "cleanup" => cleanup(&root, &daemon),
        _ => Err(Error::other("Usage: lekalo-runner start|prepare|cleanup")),
    }
}

#[test]
fn rejects_untrusted_events_before_restoring_php() {
    assert!(trusted("ichinya/lekalo", "push").is_ok());
    assert!(trusted("ichinya/lekalo", "workflow_dispatch").is_ok());
    assert!(trusted("fork/lekalo", "push").is_err());
    assert!(trusted("ichinya/lekalo", "pull_request_target").is_err());
}

#[test]
fn workspace_must_stay_inside_the_worker() -> Result<()> {
    let root = env::temp_dir().join(format!("runner-test-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let work = root.join("_work");
    std::fs::create_dir_all(work.join("repo"))?;
    std::os::unix::fs::symlink(&root, work.join("external"))?;
    assert!(workspace(&root, &work.join("repo")).is_ok());
    for path in [
        &work,
        &work.join("external"),
        &work.join("repo/.."),
        &work.join(".."),
    ] {
        assert!(workspace(&root, path).is_err());
    }
    std::fs::remove_dir_all(root)
}
