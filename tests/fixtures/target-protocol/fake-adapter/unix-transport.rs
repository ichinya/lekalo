//! Owned processes for the Unix transport's pipe and process-group tests.
#[cfg(unix)]
fn main() -> std::io::Result<()> {
    use std::io::{self, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use std::time::Duration;
    use std::{env, fs, thread};

    let mode = env::args().nth(1).expect("transport test mode");
    match mode.as_str() {
        "permission" => {
            let path = lekalo_fake_adapter::arg("--lekalo-request-file").expect("request file");
            let response = serde_json::json!({
                "mode": fs::metadata(&path)?.permissions().mode() & 0o777,
                "body": fs::read_to_string(&path)?,
                "path": path,
            });
            return serde_json::to_writer(io::stdout(), &response).map_err(Into::into);
        }
        "descendant" => {
            thread::sleep(Duration::from_millis(1600));
            fs::write("descendant-survived", "bad")?;
            thread::sleep(Duration::from_millis(600));
            return Ok(());
        }
        _ => {}
    }

    // Both inherited pipes stay open even when the direct child exits.
    let mut child = Command::new(env::current_exe()?)
        .arg("descendant")
        .stdin(Stdio::null())
        .spawn()?;
    fs::write("owned-child", child.id().to_string())?;
    match mode.as_str() {
        "output" => io::stdout().write_all(&[b'x'; 10240])?,
        "stderr" => io::stderr().write_all(&[b'x'; 10240])?,
        "parent-exit" => return Ok(()),
        "timeout" | "cancel" => {}
        _ => panic!("unknown transport mode {mode}"),
    }
    // Bound the lifetime even if process-group termination regresses.
    thread::sleep(Duration::from_millis(2200));
    child.wait()?;
    Ok(())
}

// The shared offline fixture build includes all binaries on every platform.
#[cfg(not(unix))]
fn main() {
    unreachable!("Unix transport only")
}
