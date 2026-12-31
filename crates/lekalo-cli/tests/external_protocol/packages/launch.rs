//! Classify failures at process startup and keep any accepted lock intact.
use super::*;

#[test]
fn runtime_lock_distinguishes_missing_executables_and_provider_exits() {
    let mut p = app("startup-fixture");
    let file = p.root.join(LOCKFILE);
    let valid = p.config.clone();
    let mut before = None;
    for locked in [false, true] {
        if locked {
            p.config = valid.clone();
            p.provider.as_object_mut().unwrap().remove("exit_code");
            p.save();
            p.lock();
            before = Some(fs::read(&file).unwrap());
        }
        for (detail, code) in [
            ("executable-missing", None),
            ("runtime-exit-failed", Some(7)),
            #[cfg(windows)]
            ("runtime-dll-not-found", Some(0xC000_0135_u32 as i32)),
        ] {
            p.config = valid.clone();
            if let Some(code) = code {
                p.provider["exit_code"] = json!(code);
            } else {
                p.config["components"]["app"]["runtime"]["command"] =
                    json!([p.dir.path().join("missing-executable")]);
            }
            p.save();
            diagnostic(&mut p.cli(LOCK), detail, Some(1));
            if let Some(bytes) = &before {
                assert_eq!(&fs::read(&file).unwrap(), bytes);
            } else {
                assert!(!file.exists());
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn without_bubblewrap(p: &Project) -> Command {
    // Hide the fixed backend path in a private mount namespace, leaving
    // the machine and other concurrently running tests untouched.
    let cli = env!("CARGO_BIN_EXE_lekalo");
    let mut cmd = if Path::new("/usr/bin/bwrap").exists() {
        let mut wrapper = Command::new("/usr/bin/bwrap");
        wrapper
            .args(["--ro-bind", "/", "/", "--bind"])
            .arg(p.dir.path())
            .arg(p.dir.path())
            .args([
                "--tmpfs", "/usr/bin", "--dev", "/dev", "--proc", "/proc", "--", cli,
            ]);
        wrapper
    } else {
        Command::new(cli)
    };
    cmd.current_dir(&p.root)
        .env("TMPDIR", p.dir.path())
        .env("BB_THREAD_STORAGE", p.dir.path())
        .env_remove("LEKALO_SERVICES")
        .env_remove("LEKALO_PROJECT")
        .env("LEKALO_PACKAGE_HOME", p.dir.path().join("cache"));
    cmd
}

#[cfg(target_os = "linux")]
#[test]
fn missing_bubblewrap_preserves_runtime_locks() {
    let p = app("startup-fixture");
    let lock = p.root.join(LOCKFILE);
    let check = || {
        diagnostic(
            without_bubblewrap(&p).arg("--json").args(LOCK),
            "runtime-bubblewrap-missing",
            Some(1),
        );
    };
    check();
    assert!(!lock.exists());
    fs::write(&lock, "existing lock bytes").unwrap();
    check();
    assert_eq!(fs::read(lock).unwrap(), b"existing lock bytes");
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_and_scan_explain_missing_bubblewrap() {
    let p = Project::empty("project");
    copy_tree(&fixture("loader/valid-direct-visibility"), &p.root);
    let doctor = ["doctor", "--project", "."];
    let report = ok(without_bubblewrap(&p).arg("--json").args(doctor));
    let platform = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "platform.limits")
        .unwrap();
    assert_eq!(platform["state"], "degraded");
    assert_eq!(platform["reason"], "bubblewrap-missing");
    assert_eq!(platform["nextAction"], "resolve-adapters");
    let output = run(without_bubblewrap(&p).args(doctor));
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    for word in ["/usr/bin/bwrap", "bubblewrap"] {
        assert!(text.contains(word), "{text}");
    }

    let scan = [
        "scan",
        "--target",
        "typescript",
        "--project",
        ".",
        "--",
        p.executable.to_str().unwrap(),
    ];
    let output = run(without_bubblewrap(&p).arg("--json").args(scan));
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = &report["diagnostics"][0];
    assert_eq!(error["data"]["detail"], "bubblewrap-missing");
    assert_eq!(error["code"], "LEK-TGT-011");
    assert_eq!(error["id"], "target.transport-failed");
    let output = run(without_bubblewrap(&p).args(scan));
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    for word in ["LEK-TGT-011", "/usr/bin/bwrap", "bubblewrap", "prlimit"] {
        assert!(text.contains(word), "{text}");
    }
}
