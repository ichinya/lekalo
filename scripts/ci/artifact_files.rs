//! File custody shared by the CI artifact handoffs.
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::{env, fmt};

pub mod external_cache;
pub mod fixture_process;
pub mod workflow;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub const MAX_EXACT_WIRE_INTEGER: u64 = (1 << 53) - 1;

pub fn checkout_sha() -> Result<String> {
    let output = Command::new("git").args(["rev-parse", "HEAD"]).output()?;
    require(output.status.success(), "Cannot resolve the checkout SHA")?;
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn platform_arch() -> (&'static str, &'static str) {
    let platform = match env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    (platform, arch)
}

#[derive(Deserialize)]
pub struct Service {
    pub package: String,
    pub binary: Option<String>,
    pub script: Option<String>,
    pub manifest: Option<String>,
}

pub fn service_specs() -> Result<Vec<(String, Service)>> {
    let lock: Value = serde_json::from_str(include_str!("../../external-tools.lock.json"))?;
    let services = lock["services"]
        .as_object()
        .ok_or("Missing service catalog")?;
    parse_services(services)
}

fn parse_services(services: &Map<String, Value>) -> Result<Vec<(String, Service)>> {
    services
        .iter()
        .map(|(name, spec)| Ok((name.clone(), serde_json::from_value(spec.clone())?)))
        .collect()
}

pub fn service_commands(
    specs: &[(String, Service)],
    output: &Path,
    checkouts: &Path,
    include_scripts: bool,
) -> Result<Value> {
    let suffix = env::consts::EXE_SUFFIX;
    let services = specs
        .iter()
        .filter(|(_, spec)| include_scripts || spec.script.is_none())
        .map(|(name, spec)| {
            let command = if let Some(script) = &spec.script {
                json!(["node", checkouts.join(&spec.package).join(script)])
            } else {
                let binary = spec.binary.as_deref().ok_or("Missing service executable")?;
                json!([output
                    .join("external-services/debug")
                    .join(format!("{binary}{suffix}"))])
            };
            Ok((name.clone(), json!({"command": command})))
        })
        .collect::<Result<Map<String, Value>>>()?;
    Ok(Value::Object(services))
}

/// Use the same verified SQL executable for legacy and configured consumers.
pub fn storage_provider(services: &Value) -> Result<&Value> {
    services
        .get("storage-catalog/mysql")
        .ok_or_else(|| "Missing native SQL service".into())
}

pub fn service_binaries() -> Result<BTreeSet<String>> {
    service_specs()?
        .into_iter()
        .filter_map(|(_, service)| service.binary)
        .map(|name| {
            require(
                !name.is_empty()
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
                format!("Invalid service binary name: {name}"),
            )?;
            Ok(name)
        })
        .collect()
}

pub fn require(condition: bool, message: impl Into<Box<dyn Error>>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

pub fn lower_hex(text: &str, width: usize) -> bool {
    text.len() == width
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub fn sha256(bytes: &[u8]) -> String {
    use fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    hex
}

fn checked_metadata(path: &Path) -> Result<fs::Metadata> {
    fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()).into())
}

pub fn link_like(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

pub fn plain(path: &Path) -> Result<Vec<u8>> {
    let metadata = checked_metadata(path)?;
    require(
        metadata.is_file() && !link_like(&metadata),
        format!("Expected plain file: {}", path.display()),
    )?;
    Ok(fs::read(path)?)
}

pub fn directory(path: &Path) -> Result<()> {
    let metadata = checked_metadata(path)?;
    require(
        metadata.is_dir() && !link_like(&metadata),
        format!("Expected plain directory: {}", path.display()),
    )
}

pub fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    Ok(file)
}
