//! Install the pinned Windows search comparator without shell archive handling.
use lekalo_ci::{require, sha256, Result};
use std::fs::{File, OpenOptions};
use std::io::{self, Cursor, Write};
use std::path::Path;
use std::process::Command;
use std::{env, fs};
use zip::ZipArchive;

const VERSION: &str = "15.2.0";
const SHA256: &str = "71b2fef860abe467217a538ff31de02f5258807c0129f771846f87bd029aafc5";

fn unpack(bytes: &[u8], name: &str, expected: &str, dir: &Path) -> Result<()> {
    require(
        sha256(bytes) == expected,
        "ripgrep archive SHA-256 mismatch",
    )?;
    let mut zip = ZipArchive::new(Cursor::new(bytes))?;
    let mut entry = zip.by_name(&format!("{name}/rg.exe"))?;
    let mut file = File::create_new(dir.join("rg.exe"))?;
    io::copy(&mut entry, &mut file)?;
    Ok(())
}

fn main() -> Result<()> {
    require(
        cfg!(all(windows, target_arch = "x86_64")),
        "Expected a Windows x64 runner",
    )?;
    let temp = env::var("RUNNER_TEMP")?;
    let github_path = env::var_os("GITHUB_PATH").ok_or("Missing GITHUB_PATH")?;
    let install = tempfile::Builder::new()
        .prefix("lekalo-rg-")
        .tempdir_in(temp)?;
    let dir = install.path();
    let name = format!("ripgrep-{VERSION}-x86_64-pc-windows-msvc");
    let url =
        format!("https://github.com/BurntSushi/ripgrep/releases/download/{VERSION}/{name}.zip");
    let archive = dir.join("rg.zip");
    require(
        Command::new("curl.exe")
            .args([
                "--fail",
                "--location",
                "--retry",
                "3",
                "--retry-delay",
                "2",
                "--output",
            ])
            .arg(&archive)
            .arg(url)
            .status()?
            .success(),
        "ripgrep download failed",
    )?;
    unpack(&fs::read(&archive)?, &name, SHA256, dir)?;
    fs::remove_file(archive)?;
    require(
        Command::new(dir.join("rg.exe"))
            .arg("--version")
            .status()?
            .success(),
        "Cannot run ripgrep",
    )?;
    let path = dir.to_str().ok_or("Invalid runner path")?;
    require(!path.contains(['\r', '\n']), "Invalid runner path")?;
    writeln!(
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(github_path)?,
        "{path}"
    )?;
    let _ = install.keep();
    Ok(())
}

#[test]
fn verifies_bytes_before_extracting_only_the_expected_binary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for path in ["test/rg.exe", "another/rg.exe", "test/other"] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())?;
        zip.write_all(path.as_bytes())?;
    }
    let bytes = zip.finish()?.into_inner();
    assert!(unpack(&bytes, "test", SHA256, dir.path()).is_err());
    assert!(unpack(&bytes, "wrong", &sha256(&bytes), dir.path()).is_err());
    assert_eq!(fs::read_dir(dir.path())?.count(), 0);
    unpack(&bytes, "test", &sha256(&bytes), dir.path())?;
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    assert_eq!(fs::read(dir.path().join("rg.exe"))?, b"test/rg.exe");
    Ok(())
}
