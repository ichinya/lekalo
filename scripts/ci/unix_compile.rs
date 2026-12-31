//! Compile the Unix code paths natively or in the local Windows WSL toolchain.
use lekalo_ci::platform_arch;
use serde_json::{json, Value};
use std::env;
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, ExitCode};

const CARGO_CHECK: &[&str] = &["check", "--workspace", "--all-targets", "--locked"];
const WSL_CHECK: &str = r#"set -eu
cd "$1"
CARGO_TARGET_DIR="$HOME/lekalo-unix-check-target" cargo check --workspace --all-targets --locked"#;

struct Failure {
    reason: &'static str,
    detail: String,
}

fn failure(reason: &'static str, detail: impl Into<String>) -> Failure {
    Failure {
        reason,
        detail: detail.into(),
    }
}

fn success(host: &str) -> Value {
    json!({"ok": true, "gate": "unix-compile", "host": host})
}

fn exit_code(status: std::process::ExitStatus) -> String {
    status
        .code()
        .map_or_else(|| "null".into(), |code| code.to_string())
}

fn unix(host: &str, cargo: &OsStr) -> Result<Value, Failure> {
    let output = Command::new(cargo)
        .args(CARGO_CHECK)
        .status()
        .map_err(|error| failure("cargo-unreadable", error.to_string()))?;
    if !output.success() {
        return Err(failure(
            "unix-compile-failed",
            format!("cargo exited {}", exit_code(output)),
        ));
    }
    Ok(success(host))
}

fn wsl_path(root: &str) -> String {
    let root = root.replace('\\', "/");
    let bytes = root.as_bytes();
    if bytes.first().is_some_and(|byte| byte.is_ascii_alphabetic()) && bytes.get(1) == Some(&b':') {
        return format!(
            "/mnt/{}{}",
            char::from(bytes[0].to_ascii_lowercase()),
            &root[2..]
        );
    }
    root
}

fn windows(root: &str, hosted: bool, wsl: &OsStr) -> Result<Value, Failure> {
    let present = Command::new(wsl)
        .args(["-e", "bash", "-lc", "command -v cargo"])
        .output()
        .is_ok_and(|probe| probe.status.success());
    if !present && hosted {
        return Ok(json!({
            "ok": true, "gate": "unix-compile", "host": "win32+ci",
            "skipped": "unix-toolchain-not-applicable",
            "detail": "hosted windows runner has no WSL rust toolchain; the unix cfg path is compiled natively on the ubuntu/macos matrix legs",
        }));
    }
    if !present {
        return Err(failure("unix-toolchain-missing", "WSL with cargo is required for the unix-target compile gate (install WSL Debian and rustup, then rerun)"));
    }
    // Pass the mapped checkout as a positional argument to preserve spaces
    // and quotes in the same path seen by the Unix build.
    let output = Command::new(wsl)
        .args(["-e", "bash", "-lc", WSL_CHECK, "bash", &wsl_path(root)])
        .status()
        .map_err(|error| failure("wsl-unreadable", error.to_string()))?;
    if !output.success() {
        return Err(failure(
            "unix-compile-failed",
            format!("WSL cargo exited {}", exit_code(output)),
        ));
    }
    Ok(success("win32+wsl"))
}

fn run() -> Result<Value, Failure> {
    let host = platform_arch().0;
    match host {
        "linux" | "darwin" => unix(host, OsStr::new("cargo")),
        "win32" => {
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .ancestors()
                .nth(2)
                .unwrap();
            let hosted = env::var("GITHUB_ACTIONS").is_ok_and(|value| value == "true")
                && env::var_os("RUNNER_NAME").is_some_and(|name| !name.is_empty());
            windows(&root.to_string_lossy(), hosted, OsStr::new("wsl.exe"))
        }
        _ => Err(failure(
            "unsupported-host",
            format!("no unix-target compile route for {host}"),
        )),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::SUCCESS
        }
        Err(error) => {
            let report = json!({"ok": false, "gate": "unix-compile", "reason": error.reason, "detail": error.detail});
            eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wsl_maps_drive_letters_and_preserves_checkout_spelling() {
        assert_eq!(
            wsl_path(r"D:\Developer's Work\lekalo"),
            "/mnt/d/Developer's Work/lekalo"
        );
        assert_eq!(wsl_path("/home/agent/lekalo"), "/home/agent/lekalo");
    }

    #[test]
    fn absent_wsl_reports_the_ci_skip_and_local_failure() {
        let missing = tempfile::tempdir().unwrap().path().join("no-wsl-here");
        let hosted = windows(r"C:\lekalo", true, missing.as_os_str())
            .ok()
            .unwrap();
        assert_eq!(hosted["skipped"], "unix-toolchain-not-applicable");
        let local = windows(r"C:\lekalo", false, missing.as_os_str())
            .err()
            .unwrap();
        assert_eq!(local.reason, "unix-toolchain-missing");
    }

    #[cfg(unix)]
    #[test]
    fn wsl_present_runs_the_check_with_a_literal_checkout_argument() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let work = tempfile::tempdir().unwrap();
        let wsl = work.path().join("wsl");
        fs::write(
            &wsl,
            r#"#!/bin/sh
[ "$1" = -e ] && [ "$2" = bash ] && [ "$3" = -lc ] || exit 10
if [ "$4" = 'command -v cargo' ]; then
    exit 0
fi
[ "$5" = bash ] && [ "$6" = "/mnt/d/Developer's Work/lekalo" ] || exit 20
case "$4" in
    *'cd "$1"'*'cargo check --workspace --all-targets --locked') exit 0 ;;
    *) exit 30 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&wsl, fs::Permissions::from_mode(0o755)).unwrap();
        let report = windows(r"D:\Developer's Work\lekalo", false, wsl.as_os_str())
            .ok()
            .unwrap();
        assert_eq!(report["host"], "win32+wsl");
    }
}
