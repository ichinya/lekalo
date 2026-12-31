//! A verifier and its one child share the sandbox's writable private stage.
use std::io;
use std::process::{self, Command};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let mode = args.next().expect("verifier mode");
    let marker = args.next().expect("test-owned marker path");
    if mode == "--child" {
        if fs::write(marker, "escaped").is_ok() {
            process::exit(9);
        }
        print!("CHILD-OK");
        return Ok(());
    }

    assert_eq!(mode, "--verify");
    let program = env::current_exe()?;
    fs::write("src/before", program.to_string_lossy().as_bytes())?;
    let mut child = Command::new(program).arg("--child").arg(marker).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait()?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    // Output goes directly to the inherited pipes. Keep the child's status
    // in the private project for diagnostics if the harness fails.
    let result = serde_json::json!({"status":status.code(), "stdout":null, "stderr":null});
    fs::write("src/result", result.to_string())?;
    if !status.success() {
        process::exit(1);
    }
    print!("VERIFIER-OK");
    Ok(())
}
