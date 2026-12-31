use lekalo_ci::{external_cache::physical, Result};
use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

#[cfg(windows)]
fn temporary_directory() -> PathBuf {
    ["TEMP", "TMP"]
        .into_iter()
        .find_map(nonempty)
        .map(PathBuf::from)
        .or_else(|| {
            ["SystemRoot", "windir"]
                .into_iter()
                .find_map(nonempty)
                .map(|path| PathBuf::from(path).join("temp"))
        })
        .unwrap_or_else(env::temp_dir)
}

#[cfg(not(windows))]
fn temporary_directory() -> PathBuf {
    ["TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .find_map(nonempty)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn nonempty(name: &str) -> Option<std::ffi::OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

pub fn write() -> Result<()> {
    let output = env::var_os("GITHUB_ENV").ok_or("Missing GITHUB_ENV")?;
    let path = physical(&temporary_directory())?;
    let path = path.to_str().ok_or("Temporary directory must be UTF-8")?;
    if path.contains(['\n', '\r']) {
        return Err("Temporary directory contains a line break".into());
    }
    let mut file = OpenOptions::new().create(true).append(true).open(output)?;
    write!(file, "TEMP={path}\nTMP={path}\nTMPDIR={path}\n")?;
    Ok(())
}
