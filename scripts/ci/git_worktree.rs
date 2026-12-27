use lekalo_ci::Result;
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub fn git(root: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new("git")
        .arg("--literal-pathspecs")
        .args(args)
        .current_dir(root)
        .output()?)
}

pub fn git_success(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = git(root, args)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

pub fn root() -> Result<PathBuf> {
    let bytes = git_success(&env::current_dir()?, &["rev-parse", "--show-toplevel"])?;
    let path = std::str::from_utf8(&bytes)?.trim_end_matches(['\n', '\r']);
    Ok(PathBuf::from(path))
}
