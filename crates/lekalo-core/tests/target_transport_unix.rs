//! Hosted Unix qualification; Windows does not execute these tests.
//! Each subprocess has an independent watchdog and self-terminating owned
//! descendants, so a broken transport cannot hang the CI worker indefinitely.
#![cfg(unix)]
use lekalo_core::target_protocol::transport::{
    self, AdapterCommand, Stream, TransportFailure, TransportLimits,
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[path = "../../../tests/fixtures/target-protocol/fake-adapter/binaries.rs"]
mod adapters;

fn run_guarded(mode: &str) {
    let root = tempfile::tempdir().unwrap();
    let program = std::env::var_os("LEKALO_OWNED_UNIX_TRANSPORT_BINARY").unwrap();
    if mode == "control" {
        // Without group cleanup, the inherited pipes stay open until the
        // descendant writes its marker. Prove that the negative checks below
        // would actually detect a survivor.
        let result = std::process::Command::new(program)
            .arg("parent-exit")
            .current_dir(root.path())
            .output()
            .unwrap();
        assert!(result.status.success());
        assert_eq!(
            std::fs::read(root.path().join("descendant-survived")).unwrap(),
            b"bad"
        );
        return;
    }
    let command = AdapterCommand {
        program: program.into(),
        args: vec![mode.into()],
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let cancelling = mode == "cancel";
    let cancel_thread = std::thread::spawn(move || {
        if cancelling {
            std::thread::sleep(Duration::from_millis(500));
            flag.store(true, Ordering::Relaxed);
        }
    });
    let limits = TransportLimits {
        timeout_ms: if mode == "cancel" { 5000 } else { 800 },
        max_output_bytes: if mode == "output" { 256 } else { 8192 },
        max_stderr_bytes: if mode == "stderr" { 256 } else { 8192 },
        ..TransportLimits::default()
    };
    let begin = Instant::now();
    let result = transport::run(
        &command,
        b"private-request",
        &limits,
        root.path(),
        mode == "permission",
        Some(&cancel),
        &[],
    );
    cancel_thread.join().unwrap();
    assert!(
        begin.elapsed() < Duration::from_millis(1800),
        "{mode}: {:?}",
        begin.elapsed()
    );
    if mode == "permission" {
        let response: serde_json::Value = serde_json::from_slice(&result.unwrap().stdout).unwrap();
        assert_eq!(response["mode"], 0o600);
        assert_eq!(response["body"], "private-request");
        assert!(!Path::new(response["path"].as_str().unwrap()).exists());
        return;
    }
    let expected = match mode {
        "cancel" => TransportFailure::Cancelled,
        "output" => TransportFailure::OutputLimit {
            stream: Stream::Stdout,
        },
        "stderr" => TransportFailure::OutputLimit {
            stream: Stream::Stderr,
        },
        _ => TransportFailure::Timeout,
    };
    assert_eq!(result.unwrap_err(), expected);
    assert!(
        root.path().join("owned-child").is_file(),
        "positive child-start control"
    );
    std::thread::sleep(Duration::from_millis(1800));
    assert!(
        !root.path().join("descendant-survived").exists(),
        "{mode}: descendant survived group cleanup"
    );
}

#[test]
fn unix_timeout_cancel_output_and_descendant_pipes_are_bounded() {
    // A separate harness process is the watchdog, not the implementation's
    // own timeout. If a regression blocks it, kill only this owned test pid.
    if let Ok(mode) = std::env::var("LEKALO_OWNED_UNIX_TRANSPORT_CASE") {
        run_guarded(&mode);
        return;
    }
    // Build once, before any of the independent watchdogs start.
    let binary = adapters::binary("unix-transport");
    for mode in [
        "control",
        "timeout",
        "cancel",
        "output",
        "stderr",
        "parent-exit",
        "permission",
    ] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "unix_timeout_cancel_output_and_descendant_pipes_are_bounded",
                "--nocapture",
            ])
            .env("LEKALO_OWNED_UNIX_TRANSPORT_CASE", mode)
            .env("LEKALO_OWNED_UNIX_TRANSPORT_BINARY", binary)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{mode}: {status}");
                break;
            }
            if Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{mode}: independent watchdog elapsed");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
