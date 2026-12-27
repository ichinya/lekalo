//! Platform runtime handoff bound to the producer's checkout and runner.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{env, fmt};

#[cfg(test)]
#[path = "runtime_artifacts_test.rs"]
mod tests;

const MANIFEST: &str = "runtime.json";
const MAX_EXACT_WIRE_INTEGER: u64 = (1 << 53) - 1;
const FIXTURES: &[&str] = &[
    "watch-adapter",
    "watch-selective-adapter",
    "watch-cli-probe",
    "orchestration-adapter",
];
type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Context {
    source_sha: String,
    run_id: String,
    attempt: String,
    platform: String,
    arch: String,
    image: String,
    #[serde(rename = "imageOS")]
    image_os: String,
    profile: String,
}

fn require(condition: bool, message: impl Into<Box<dyn Error>>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn lower_hex(text: &str, width: usize) -> bool {
    text.len() == width
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

impl Context {
    fn validate(&self) -> Result<()> {
        require(lower_hex(&self.source_sha, 40), "Invalid source SHA")?;
        require(digits(&self.run_id), "Invalid workflow run")?;
        require(
            digits(&self.attempt) && !self.attempt.starts_with('0'),
            "Invalid producer attempt",
        )?;
        require(
            matches!(self.platform.as_str(), "linux" | "win32" | "darwin"),
            "Unsupported platform",
        )?;
        require(
            matches!(self.arch.as_str(), "x64" | "arm64"),
            "Unsupported architecture",
        )?;
        let platform = match self.image.as_str() {
            "ubuntu-26.04" => "linux",
            "windows-latest" => "win32",
            "macos-latest" => "darwin",
            _ => return Err("Unknown runner image".into()),
        };
        require(self.platform == platform, "Image/platform mismatch")?;
        require(
            (2..=64).contains(&self.image_os.len())
                && self.image_os.as_bytes()[0].is_ascii_alphanumeric()
                && self
                    .image_os
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-')),
            "Invalid hosted image family",
        )?;
        match platform {
            "linux" => require(
                self.image_os == "ubuntu26",
                "Expected Ubuntu 26.04 image family",
            )?,
            platform => {
                let prefix = if platform == "win32" { "win" } else { "macos" };
                let valid = self.image_os.strip_prefix(prefix).is_some_and(|version| {
                    let digits = version.bytes().take_while(u8::is_ascii_digit).count();
                    digits != 0
                        && version[digits..]
                            .chars()
                            .next()
                            .is_none_or(|suffix| matches!(suffix, '.' | '_' | '-'))
                });
                require(valid, "Image family/platform mismatch")?;
            }
        }
        require(
            matches!(self.profile.as_str(), "debug" | "release"),
            "Invalid profile",
        )
    }

    fn from_env(source_sha: String) -> Result<Self> {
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
        Ok(Self {
            source_sha,
            run_id: env::var("GITHUB_RUN_ID")?,
            attempt: env::var("RUNTIME_PRODUCER_ATTEMPT")
                .or_else(|_| env::var("GITHUB_RUN_ATTEMPT"))?,
            platform: platform.into(),
            arch: arch.into(),
            image: env::var("RUNTIME_IMAGE")?,
            image_os: env::var("ImageOS")?,
            profile: env::var("RUNTIME_PROFILE")?,
        })
    }
}

#[derive(Deserialize)]
struct ServiceLock {
    services: BTreeMap<String, Service>,
}

#[derive(Deserialize)]
struct Service {
    binary: Option<String>,
}

fn service_binaries() -> Result<BTreeSet<String>> {
    let lock: ServiceLock = serde_json::from_str(include_str!("../../external-tools.lock.json"))?;
    let names = lock
        .services
        .into_values()
        .filter_map(|service| service.binary);
    names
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

struct Binary {
    name: String,
    file: String,
    target: PathBuf,
}

fn binaries(context: &Context) -> Result<Vec<Binary>> {
    let suffix = if context.platform == "win32" {
        ".exe"
    } else {
        ""
    };
    let home = PathBuf::from("external-services").join("debug");
    let mut launchers = vec![("lekalo".to_owned(), PathBuf::from(&context.profile))];
    launchers.extend(
        service_binaries()?
            .into_iter()
            .map(|name| (name, home.clone())),
    );
    if context.profile == "debug" {
        let home = PathBuf::from("test-fixtures").join("debug");
        launchers.extend(FIXTURES.iter().map(|name| ((*name).into(), home.clone())));
    }
    Ok(launchers
        .into_iter()
        .map(|(name, home)| {
            let file = format!("{name}{suffix}");
            let target = home.join(&file);
            Binary { name, file, target }
        })
        .collect())
}

fn sha256(bytes: &[u8]) -> String {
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

fn link_like(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.file_type().is_symlink()
}

fn plain(path: &Path) -> Result<Vec<u8>> {
    let metadata = checked_metadata(path)?;
    require(
        metadata.is_file() && !link_like(&metadata),
        format!("Expected plain file: {}", path.display()),
    )?;
    Ok(fs::read(path)?)
}

fn directory(path: &Path) -> Result<()> {
    let metadata = checked_metadata(path)?;
    require(
        metadata.is_dir() && !link_like(&metadata),
        format!("Expected plain directory: {}", path.display()),
    )
}

fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<File> {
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    file: String,
    bytes: u64,
    sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest<'a> {
    schema_version: u32,
    #[serde(flatten)]
    context: &'a Context,
    files: Vec<Entry>,
}

fn prepare(source: &Path, artifact: &Path, context: &Context) -> Result<String> {
    context.validate()?;
    let files = binaries(context)?
        .into_iter()
        .map(|binary| {
            let bytes = plain(&source.join(binary.target))?;
            require(!bytes.is_empty(), "Empty executable")?;
            Ok((binary.name, binary.file, bytes))
        })
        .collect::<Result<Vec<_>>>()?;
    fs::create_dir_all(artifact.parent().unwrap_or_else(|| Path::new(".")))?;
    fs::create_dir(artifact)?;
    let mut entries = Vec::new();
    for (name, file, bytes) in files {
        write_new(&artifact.join(&file), &bytes, 0o755)?;
        entries.push(Entry {
            name,
            file,
            bytes: bytes.len() as u64,
            sha256: sha256(&bytes),
        });
    }
    let manifest = Manifest {
        schema_version: 1,
        context,
        files: entries,
    };
    let mut bytes = serde_json::to_vec_pretty(&manifest)?;
    bytes.push(b'\n');
    write_new(&artifact.join(MANIFEST), &bytes, 0o666)?;
    Ok(sha256(&bytes))
}

fn destination_preflight(destination: &Path, target: &Path) -> Result<()> {
    let relative_parent = target.parent().expect("target directory");
    let mut parent = destination.to_path_buf();
    for part in relative_parent {
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(metadata) => require(
                metadata.is_dir() && !link_like(&metadata),
                format!("Expected plain directory: {}", parent.display()),
            )?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    match fs::symlink_metadata(destination.join(target)) {
        Ok(_) => Err("Refusing to replace an existing executable".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn verify(
    artifact: &Path,
    destination: &Path,
    expected_digest: &str,
    context: &Context,
) -> Result<Value> {
    context.validate()?;
    directory(artifact)?;
    require(
        lower_hex(expected_digest, 64),
        "Missing producer manifest digest",
    )?;
    let raw = plain(&artifact.join(MANIFEST))?;
    require(sha256(&raw) == expected_digest, "Manifest digest mismatch")?;
    let manifest: Value = serde_json::from_slice(&raw)?;
    require(manifest["schemaVersion"] == 1, "Unknown manifest")?;
    let expected = serde_json::to_value(context)?;
    let expected = expected.as_object().unwrap();
    require(
        manifest.as_object().is_some_and(|object| {
            object.len() == expected.len() + 2
                && object.contains_key("files")
                && expected.keys().all(|key| object.contains_key(key))
        }),
        "Unexpected manifest fields",
    )?;
    for (key, value) in expected {
        require(
            manifest.get(key) == Some(value),
            format!("Runtime context mismatch: {key}"),
        )?;
    }

    let binaries = binaries(context)?;
    let files = manifest["files"]
        .as_array()
        .ok_or("Incorrect executable set")?;
    require(files.len() == binaries.len(), "Incorrect executable set")?;
    let mut validated = Vec::new();
    let mut names = BTreeSet::from([OsString::from(MANIFEST)]);
    for (value, binary) in files.iter().zip(binaries) {
        let entry: Entry = serde_json::from_value(value.clone())?;
        require(entry.name == binary.name, "Unknown executable")?;
        require(entry.file == binary.file, "Unexpected artifact path")?;
        require(
            (1..=MAX_EXACT_WIRE_INTEGER).contains(&entry.bytes),
            "Invalid executable size",
        )?;
        require(lower_hex(&entry.sha256, 64), "Invalid executable digest")?;
        let bytes = plain(&artifact.join(&binary.file))?;
        require(
            bytes.len() as u64 == entry.bytes,
            "Executable size mismatch",
        )?;
        require(sha256(&bytes) == entry.sha256, "Executable digest mismatch")?;
        names.insert(binary.file.into());
        validated.push((binary.target, bytes));
    }
    let actual = fs::read_dir(artifact)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<io::Result<BTreeSet<_>>>()?;
    require(actual == names, "Unexpected artifact contents")?;

    // Validate all contents and destinations before opening any output files.
    directory(destination)?;
    for (target, _) in &validated {
        destination_preflight(destination, target)?;
    }
    for (target, bytes) in validated {
        let path = destination.join(target);
        fs::create_dir_all(path.parent().expect("target directory"))?;
        let file = write_new(&path, &bytes, 0o600)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        #[cfg(not(unix))]
        drop(file);
    }
    Ok(manifest)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    require(
        args.len() == 2 && (args[0] == "prepare" || args[0] == "verify"),
        "Usage: ci-runtime-artifacts prepare|verify <directory>",
    )?;
    let cwd = env::current_dir()?;
    let artifact = cwd.join(&args[1]);
    let git = Command::new("git").args(["rev-parse", "HEAD"]).output()?;
    require(git.status.success(), "Cannot resolve the checkout SHA")?;
    let source_sha = String::from_utf8(git.stdout)?.trim().to_owned();
    require(
        env::var("GITHUB_SHA").as_deref() == Ok(source_sha.as_str()),
        "Checkout differs from workflow SHA",
    )?;
    let context = Context::from_env(source_sha)?;
    if args[0] == "prepare" {
        let source = cwd.join(env::var_os("CARGO_TARGET_DIR").unwrap_or_else(|| "target".into()));
        let digest = prepare(&source, &artifact, &context)?;
        if let Some(output) = env::var_os("GITHUB_OUTPUT").filter(|output| !output.is_empty()) {
            let mut file = OpenOptions::new().append(true).create(true).open(output)?;
            write!(
                file,
                "manifest-sha256={digest}\nproducer-attempt={}\n",
                context.attempt
            )?;
        }
        println!(
            "{}",
            json!({
                "prepared": true, "sourceSha": context.source_sha,
                "profile": context.profile, "manifestSha256": digest
            })
        );
    } else {
        let destination = cwd.join("target");
        fs::create_dir_all(&destination)?;
        let digest = env::var("RUNTIME_MANIFEST_SHA256").unwrap_or_default();
        verify(&artifact, &destination, &digest, &context)?;
        println!(
            "{}",
            json!({
                "verified": true, "sourceSha": context.source_sha,
                "profile": context.profile, "producerAttempt": context.attempt
            })
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run() {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
