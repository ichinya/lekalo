//! File custody shared by the CI artifact handoffs.
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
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
#[serde(untagged, deny_unknown_fields)]
pub enum Service {
    Native {
        package: String,
        manifest: String,
        binary: String,
    },
    // A standalone file under the pinned owner's services/ directory.
    Script {
        package: String,
        interpreter: String,
        script: String,
        #[serde(default)]
        platforms: Option<Vec<String>>,
        #[serde(default, rename = "macosCacheMajor")]
        macos_cache_major: Option<std::num::NonZeroU16>,
    },
    // The owner supplies its own command via lekalo.package.json.
    Package {
        package: String,
    },
}

pub fn service_specs() -> Result<Vec<(String, Service)>> {
    let lock: Value = serde_json::from_str(include_str!("../../external-tools.lock.json"))?;
    let services = lock["services"]
        .as_object()
        .ok_or("Missing service catalog")?;
    parse_services(services)
}

fn parse_services(services: &Map<String, Value>) -> Result<Vec<(String, Service)>> {
    let token = |text: &str| {
        text.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let mut scripts = std::collections::BTreeMap::new();
    let mut specs = Vec::new();
    for (name, value) in services {
        let spec = serde_json::from_value(value.clone())?;
        if let Service::Script {
            package,
            interpreter,
            script,
            platforms,
            macos_cache_major,
        } = &spec
        {
            require(
                token(interpreter)
                    && script
                        .split_once('.')
                        .is_some_and(|(stem, ext)| token(stem) && token(ext) && ext != "exe"),
                "Invalid service script or interpreter",
            )?;
            if let Some(platforms) = platforms {
                require(
                    !platforms.is_empty()
                        && platforms
                            .iter()
                            .all(|p| matches!(p.as_str(), "linux" | "win32" | "darwin")),
                    "Invalid service platforms",
                )?;
            }
            // Two roles may share a file, but cannot select different owners for it.
            let owner = (package.clone(), interpreter.clone(), *macos_cache_major);
            let previous = scripts.insert(script.clone(), owner.clone());
            require(
                previous.is_none_or(|existing| existing == owner),
                "Conflicting service script",
            )?;
        }
        // The build, command map and artifact inventory must agree on every host.
        if let Service::Script {
            platforms: Some(allowed),
            ..
        } = &spec
        {
            if !allowed.iter().any(|p| p == platform_arch().0) {
                continue;
            }
        }
        specs.push((name.clone(), spec));
    }
    Ok(specs)
}

// The default macOS runner interpreter is linked against Homebrew libraries.
// The sandbox copies just the executable and deliberately denies those paths.
// Prefer the runner's relocatable distribution for the external TypeScript services.
fn service_interpreter(
    name: &str,
    major: Option<std::num::NonZeroU16>,
    (platform, arch): (&str, &str),
    cache: Option<&Path>,
) -> PathBuf {
    let fallback = PathBuf::from(name);
    let Some(major) = major.filter(|_| platform == "darwin") else {
        return fallback;
    };
    let prefix = format!("{major}.");
    let Some(cache) = cache.filter(|dir| dir.is_absolute()) else {
        return fallback;
    };
    let Ok(versions) = fs::read_dir(cache.join(name)) else {
        return fallback;
    };
    versions
        .flatten()
        .filter_map(|dir| {
            let version = dir.file_name();
            let (minor, patch) = version.to_str()?.strip_prefix(&prefix)?.split_once('.')?;
            let key = (minor.parse::<u32>().ok()?, patch.parse::<u32>().ok()?);
            let binary = dir.path().join(arch).join("bin").join(name);
            binary.is_file().then_some((key, binary))
        })
        .max()
        .map(|(_, path)| path)
        .unwrap_or(fallback)
}

pub fn service_commands(specs: &[(String, Service)], output: &Path) -> Value {
    let suffix = env::consts::EXE_SUFFIX;
    let cache = env::var_os("RUNNER_TOOL_CACHE").map(PathBuf::from);
    let mut services = Map::new();
    for (name, spec) in specs {
        let dir = output.join("external-services/debug");
        let command = match spec {
            Service::Native { binary, .. } => json!([dir.join(format!("{binary}{suffix}"))]),
            Service::Script {
                interpreter,
                script,
                macos_cache_major,
                ..
            } => json!([
                service_interpreter(
                    interpreter,
                    *macos_cache_major,
                    platform_arch(),
                    cache.as_deref()
                ),
                dir.join(script)
            ]),
            Service::Package { .. } => continue,
        };
        services.insert(name.clone(), json!({"command":command}));
    }
    Value::Object(services)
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
        .filter_map(|(_, service)| match service {
            Service::Native { binary, .. } => Some(binary),
            Service::Package { .. } | Service::Script { .. } => None,
        })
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

pub fn service_scripts() -> Result<BTreeSet<String>> {
    Ok(service_specs()?
        .into_iter()
        .filter_map(|(_, service)| match service {
            Service::Script { script, .. } => Some(script),
            _ => None,
        })
        .collect())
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

#[test]
fn macos_services_use_the_newest_matching_relocatable_interpreter() {
    let cache = tempfile::tempdir().unwrap();
    let root = cache.path();
    let mac = ("darwin", "arm64");
    let major = std::num::NonZeroU16::new(24);
    let select = |platform| service_interpreter("runner", major, platform, Some(root));
    assert_eq!(select(mac), Path::new("runner"));
    for (version, arch) in [
        ("24.9.9", "arm64"),
        ("24.10.2", "arm64"),
        ("24.11.0", "x64"),
        ("24.20.1-rc", "arm64"),
        ("25.0.0", "arm64"),
    ] {
        let bin = root.join("runner").join(version).join(arch).join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("runner"), b"fixture").unwrap();
    }
    assert_eq!(select(mac), root.join("runner/24.10.2/arm64/bin/runner"));
    assert_eq!(select(("linux", "arm64")), Path::new("runner"));
    assert_eq!(select(("win32", "x64")), Path::new("runner"));
    assert_eq!(
        service_interpreter("runner", None, mac, Some(root)),
        Path::new("runner")
    );
    assert_eq!(
        service_interpreter("runner", major, mac, None),
        Path::new("runner")
    );
}

#[test]
fn script_platforms_restrict_both_build_and_selection() {
    let host = platform_arch().0;
    let other = if host == "linux" { "darwin" } else { "linux" };
    let spec = |platforms: Value| json!({"package":"owner", "script":"check.py", "interpreter":"python3", "platforms":platforms});
    let catalog = json!({"local":spec(json!([host])), "foreign":spec(json!([other]))});
    let active = parse_services(catalog.as_object().unwrap()).unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].0, "local");
    let commands = service_commands(&active, Path::new("target"));
    assert!(commands.get("local").is_some());
    assert!(commands.get("foreign").is_none());
    for invalid in [json!([]), json!(["linx"])] {
        let catalog = json!({"invalid":spec(invalid)});
        assert!(parse_services(catalog.as_object().unwrap()).is_err());
    }
}
