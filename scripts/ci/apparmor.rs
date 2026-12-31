//! Temporarily replace Ubuntu's competing bubblewrap attachment on disposable CI VMs.
use lekalo_ci::{require, Result};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

const SYSTEM: &str = "/etc/apparmor.d/bwrap-userns-restrict";
const POLICY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../.github/ci/bwrap.apparmor"
);
const MARKER: &str = "restore-system-profile";

trait Backend {
    fn profiles(&self) -> Result<String>;
    fn apply(&self, mode: &str, path: &str) -> Result<()>;
}

struct Ubuntu;

impl Backend for Ubuntu {
    fn profiles(&self) -> Result<String> {
        let output = Command::new("sudo")
            .args(["cat", "/sys/kernel/security/apparmor/profiles"])
            .output()?;
        require(output.status.success(), "Cannot read AppArmor profiles")?;
        Ok(String::from_utf8(output.stdout)?)
    }

    fn apply(&self, mode: &str, path: &str) -> Result<()> {
        require(Path::new(path).is_file(), format!("Missing policy {path}"))?;
        let status = Command::new("sudo")
            .args(["apparmor_parser", "--skip-cache", mode, path])
            .status()?;
        require(status.success(), format!("Failed to {mode} {path}"))
    }
}

fn attached(profiles: &str) -> bool {
    profiles.lines().any(|line| {
        line.starts_with("lekalo-ci-bwrap ") || line.starts_with("lekalo-ci-bwrap-child ")
    })
}

fn cleanup(backend: &impl Backend, state: &Path) -> Result<()> {
    if !state.try_exists()? {
        return Ok(());
    }
    let removal = backend.profiles().and_then(|current| {
        if attached(&current) {
            backend.apply("--remove", POLICY)?;
        }
        Ok(())
    });
    let marker = state.join(MARKER);
    // Always try to restore the packaged policy, including after a partial removal.
    if marker.try_exists()? {
        backend.apply("--replace", SYSTEM)?;
        fs::remove_file(marker)?;
    }
    removal?;
    fs::remove_dir(state)?;
    Ok(())
}

fn load(backend: &impl Backend, state: &Path) -> Result<()> {
    let current = backend.profiles()?;
    require(
        !attached(&current),
        "Refusing to replace an existing Lekalo CI policy",
    )?;
    fs::create_dir(state)?;
    let result = (|| -> Result<()> {
        if current.lines().any(|line| line.starts_with("bwrap ")) {
            fs::File::create_new(state.join(MARKER))?;
            backend.apply("--remove", SYSTEM)?;
        }
        backend.apply("--add", POLICY)?;
        let profiles = backend.profiles()?;
        for name in ["lekalo-ci-bwrap", "lekalo-ci-bwrap-child"] {
            let expected = format!("{name} (enforce)");
            require(
                profiles.lines().any(|line| line == expected),
                format!("Not enforced: {name}"),
            )?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        cleanup(backend, state).map_err(|other| format!("{error}, rollback failed: {other}"))?;
        return Err(error);
    }
    Ok(())
}

fn main() -> Result<()> {
    require(
        env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted"),
        "Only for disposable GitHub-hosted runners",
    )?;
    let setting = fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")?;
    require(setting.trim() == "1", "Unexpected user namespace policy")?;
    let temp = env::var("RUNNER_TEMP")?;
    require(
        Path::new(&temp).is_absolute(),
        "Expected an absolute RUNNER_TEMP",
    )?;
    let state = Path::new(&temp).join("lekalo-ci-bwrap-apparmor");
    match env::args().nth(1).as_deref() {
        Some("load") => load(&Ubuntu, &state),
        Some("remove") => cleanup(&Ubuntu, &state),
        _ => Err("Usage: ci-apparmor load|remove".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Mock {
        profiles: RefCell<String>,
        failure: Cell<Option<&'static str>>,
        calls: RefCell<Vec<String>>,
    }

    impl Backend for Mock {
        fn profiles(&self) -> Result<String> {
            Ok(self.profiles.borrow().clone())
        }
        fn apply(&self, mode: &str, path: &str) -> Result<()> {
            let action = format!("{mode} {}", if path == SYSTEM { "system" } else { "ci" });
            self.calls.borrow_mut().push(action.clone());
            let mut profiles = self.profiles.borrow_mut();
            *profiles = match (mode, path) {
                ("--remove", _) => String::new(),
                ("--replace", SYSTEM) => "bwrap (enforce)".to_owned(),
                ("--add", POLICY) => {
                    "lekalo-ci-bwrap (enforce)\nlekalo-ci-bwrap-child (enforce)".to_owned()
                }
                _ => panic!("Unexpected action: {action}"),
            };
            if self.failure.get() == Some(&action) {
                self.failure.set(None);
                return Err("interrupted parser".into());
            }
            Ok(())
        }
    }

    #[test]
    fn checks_both_profiles_and_refuses_a_second_load() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = dir.path().join("state");
        let backend = Mock::default();
        cleanup(&backend, &state)?;
        load(&backend, &state)?;
        assert!(load(&backend, &state).is_err());
        cleanup(&backend, &state)?;
        assert_eq!(*backend.calls.borrow(), ["--add ci", "--remove ci"]);
        assert!(!state.exists());
        Ok(())
    }

    #[test]
    fn restores_after_partial_failures_and_retries_failed_restoration() -> Result<()> {
        for failure in [
            "--remove system",
            "--add ci",
            "--remove ci",
            "--replace system",
        ] {
            let dir = tempfile::tempdir()?;
            let state = dir.path().join("state");
            let backend = Mock::default();
            backend.profiles.replace("bwrap (enforce)".to_owned());
            backend.failure.set(Some(failure));
            let result = load(&backend, &state);
            if matches!(failure, "--remove system" | "--add ci") {
                assert!(result.is_err());
            } else {
                result?;
                assert!(cleanup(&backend, &state).is_err());
                assert!(state.exists());
                cleanup(&backend, &state)?;
            }
            assert_eq!(backend.profiles()?, "bwrap (enforce)");
            assert!(!state.exists());
        }
        Ok(())
    }
}
