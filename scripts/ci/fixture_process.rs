use crate::Result;
use serde_json::json;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};
use wait_timeout::ChildExt;

const LOCATIONS: &[&str] = &[
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];
const OUTPUT_LIMIT: u64 = 32 * 1024 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(100);

pub fn isolate_git(command: &mut Command) {
    for (name, _) in env::vars_os() {
        let spelling = name.to_string_lossy();
        if LOCATIONS
            .iter()
            .any(|key| spelling.eq_ignore_ascii_case(key))
        {
            command.env_remove(name);
        }
    }
}

fn output_limit_error(limit: u64) -> io::Error {
    io::Error::other(format!(
        "process output exceeds {} MiB",
        limit / (1024 * 1024)
    ))
}

fn capture(file: &mut fs::File, limit: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(output_limit_error(limit));
    }
    Ok(bytes)
}

pub fn run(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    run_with_limit(command, timeout, OUTPUT_LIMIT)
}

pub fn run_with_limit(command: &mut Command, timeout: Duration, limit: u64) -> io::Result<Output> {
    // File-backed output prevents a synchronous caller or an inherited
    // descriptor from blocking a reader after the child has exited.
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout.try_clone()?))
        .stderr(Stdio::from(stderr.try_clone()?))
        .spawn()?;
    let started = Instant::now();
    let status = (|| loop {
        let remaining = timeout.saturating_sub(started.elapsed());
        if let Some(status) = child.wait_timeout(remaining.min(POLL_INTERVAL))? {
            break Ok(status);
        }
        if stdout.metadata()?.len() > limit || stderr.metadata()?.len() > limit {
            break Err(output_limit_error(limit));
        }
        if remaining.is_zero() {
            break Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "process exceeded its timeout",
            ));
        }
    })();
    if status.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(Output {
        status: status?,
        stdout: capture(&mut stdout, limit)?,
        stderr: capture(&mut stderr, limit)?,
    })
}

pub fn git(cwd: &Path, args: &[&str], stage: &str) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    git_with(
        command.current_dir(cwd).args(args),
        Duration::from_secs(30),
        stage,
    )
}

pub fn git_with(command: &mut Command, timeout: Duration, stage: &str) -> Result<Vec<u8>> {
    isolate_git(command);
    let result = run(command, timeout);
    match result {
        Ok(output) if output.status.success() => Ok(output.stdout),
        result => {
            let exit = result.as_ref().ok().and_then(|output| output.status.code());
            let code = result.err().map(|error| {
                if error.kind() == io::ErrorKind::TimedOut {
                    "ETIMEDOUT"
                } else {
                    "process-error"
                }
            });
            eprintln!(
                "{}",
                json!({
                    "gate": "fixture-git", "stage": stage, "exit": exit,
                    "signal": if code == Some("ETIMEDOUT") { Some("SIGKILL") } else { None },
                    "code": code,
                })
            );
            Err(format!("fixture Git failed: {stage}").into())
        }
    }
}
