//! Linux/x64 CLI, privacy checker and services handoff for Contracts CI.
use lekalo_ci::{
    checkout_sha, directory, lower_hex, plain, platform_arch, require, service_binaries,
    service_commands, service_specs, sha256, storage_provider, write_new, Result,
    MAX_EXACT_WIRE_INTEGER,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};

#[cfg(test)]
#[path = "contracts_cli_test.rs"]
mod tests;

const BINARY: &str = "lekalo";
const PRIVACY_CHECKER: &str = "privacy-contract-check";
const MANIFEST: &str = "contracts-cli.json";
const SERVICE_DIR: &str = "external-services/debug";

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Record {
    sha256: String,
    bytes: u64,
}

impl Record {
    fn for_bytes(bytes: &[u8]) -> Self {
        Self {
            sha256: sha256(bytes),
            bytes: bytes.len() as u64,
        }
    }

    fn matches(&self, bytes: &[u8]) -> bool {
        !bytes.is_empty() && self.bytes == bytes.len() as u64 && self.sha256 == sha256(bytes)
    }
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    schema_version: u32,
    source_sha: String,
    binary: String,
    #[serde(flatten)]
    record: Record,
    platform: String,
    arch: String,
    privacy_checker: Record,
    #[serde(default)]
    services: BTreeMap<String, Record>,
}

fn copy_artifact(bytes: &[u8], output: &Path, strip: bool) -> Result<Record> {
    write_new(output, bytes, 0o755)?;
    if !strip {
        return Ok(Record::for_bytes(bytes));
    }
    // Keep Cargo's executable and incremental state outside the strip command.
    let result = Command::new("strip")
        .arg("--strip-unneeded")
        .arg(output)
        .output()?;
    require(
        result.status.success(),
        format!(
            "strip failed for {}: {}",
            output.display(),
            String::from_utf8_lossy(&result.stderr).trim()
        ),
    )?;
    Ok(Record::for_bytes(&plain(output)?))
}

fn prepare(
    binary: &Path,
    services: &Path,
    artifact: &Path,
    source_sha: &str,
    platform: &str,
    arch: &str,
    strip: bool,
) -> Result<Manifest> {
    require(lower_hex(source_sha, 40), "Expected a full source SHA")?;
    require(
        platform == "linux" && arch == "x64",
        "Contracts CLI requires linux/x64",
    )?;
    let bytes = plain(binary)?;
    require(!bytes.is_empty(), "Contracts CLI is empty")?;
    let checker = plain(&binary.with_file_name(PRIVACY_CHECKER))?;
    require(!checker.is_empty(), "Contracts privacy checker is empty")?;
    let service_files = service_binaries()?
        .into_iter()
        .map(|name| {
            let bytes = plain(&services.join(&name))?;
            require(!bytes.is_empty(), format!("Empty service: {name}"))?;
            Ok((name, bytes))
        })
        .collect::<Result<Vec<_>>>()?;

    fs::create_dir_all(artifact.parent().unwrap_or_else(|| Path::new(".")))?;
    fs::create_dir(artifact)?;
    let record = copy_artifact(&bytes, &artifact.join(BINARY), strip)?;
    let privacy_checker = copy_artifact(&checker, &artifact.join(PRIVACY_CHECKER), strip)?;
    let service_dir = artifact.join(SERVICE_DIR);
    fs::create_dir_all(&service_dir)?;
    let services = service_files
        .into_iter()
        .map(|(name, bytes)| {
            let record = copy_artifact(&bytes, &service_dir.join(&name), strip)?;
            Ok((name, record))
        })
        .collect::<Result<_>>()?;
    let manifest = Manifest {
        schema_version: 3,
        source_sha: source_sha.into(),
        binary: BINARY.into(),
        record,
        platform: platform.into(),
        arch: arch.into(),
        privacy_checker,
        services,
    };
    let mut raw = serde_json::to_vec_pretty(&manifest)?;
    raw.push(b'\n');
    write_new(&artifact.join(MANIFEST), &raw, 0o666)?;
    Ok(manifest)
}

fn verify(artifact: &Path, source_sha: &str, platform: &str, arch: &str) -> Result<Manifest> {
    require(lower_hex(source_sha, 40), "Expected a full source SHA")?;
    directory(artifact).map_err(|error| format!("Expected a plain artifact directory: {error}"))?;
    let raw = plain(&artifact.join(MANIFEST))?;
    let mismatch = "Contracts CLI manifest does not match this checkout or runtime";
    let manifest: Manifest =
        serde_json::from_slice(&raw).map_err(|error| format!("{mismatch}: {error}"))?;
    require(
        manifest.schema_version == 3
            && manifest.binary == BINARY
            && manifest.source_sha == source_sha
            && manifest.platform == "linux"
            && manifest.platform == platform
            && manifest.arch == "x64"
            && manifest.arch == arch
            && (1..=MAX_EXACT_WIRE_INTEGER).contains(&manifest.record.bytes)
            && lower_hex(&manifest.record.sha256, 64),
        mismatch,
    )?;
    let binary = artifact.join(BINARY);
    require(
        manifest.record.matches(&plain(&binary)?),
        "Contracts CLI digest or size mismatch",
    )?;
    let checker = artifact.join(PRIVACY_CHECKER);
    require(
        manifest.privacy_checker.matches(&plain(&checker)?),
        "Contracts privacy checker digest or size mismatch",
    )?;
    require(
        manifest.services.keys().eq(service_binaries()?.iter()),
        "Contracts service manifest mismatch",
    )?;
    let mut executables = vec![binary, checker];
    for (name, record) in &manifest.services {
        let path = artifact.join(SERVICE_DIR).join(name);
        require(
            record.matches(&plain(&path)?),
            format!("Contracts service digest or size mismatch: {name}"),
        )?;
        executables.push(path);
    }
    // Artifact downloads normalize permissions. Restore only after verification.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in executables {
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(manifest)
}

fn service_environment(artifact: &Path) -> Result<Value> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repository root");
    let checkouts = root.join("tests/external");
    service_commands(&service_specs()?, artifact, &checkouts, false)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let valid = args.get(1).is_some_and(|path| !path.is_empty());
    let strip = args.len() == 3 && args[0] == "prepare" && args[2] == "--strip";
    require(
        valid && (strip || (args.len() == 2 && (args[0] == "prepare" || args[0] == "verify"))),
        "Usage: ci-contracts-cli prepare <artifact-directory> [--strip] | verify <artifact-directory>",
    )?;
    let source_sha = checkout_sha()?;
    require(lower_hex(&source_sha, 40), "Expected a full source SHA")?;
    if let Ok(expected) = env::var("GITHUB_SHA") {
        require(
            expected.is_empty() || expected == source_sha,
            "Checkout SHA differs from GITHUB_SHA",
        )?;
    }
    let cwd = env::current_dir()?;
    let artifact = cwd.join(&args[1]);
    let (platform, arch) = platform_arch();
    let manifest = if args[0] == "prepare" {
        let source = cwd.join(
            env::var_os("CARGO_TARGET_DIR")
                .filter(|target| !target.is_empty())
                .unwrap_or_else(|| "target".into()),
        );
        prepare(
            &source.join("debug").join(BINARY),
            &cwd.join("target").join(SERVICE_DIR),
            &artifact,
            &source_sha,
            platform,
            arch,
            strip,
        )?
    } else {
        let manifest = verify(&artifact, &source_sha, platform, arch)?;
        if let Some(output) = env::var_os("GITHUB_ENV").filter(|output| !output.is_empty()) {
            let mut file = OpenOptions::new().append(true).create(true).open(output)?;
            let services = service_environment(&artifact)?;
            writeln!(file, "LEKALO_SERVICES={services}")?;
            writeln!(
                file,
                "LEKALO_STORAGE_PROVIDER={}",
                storage_provider(&services)?
            )?;
        }
        manifest
    };
    println!(
        "Contracts CLI {}: {} sha256:{}",
        args[0].to_string_lossy(),
        manifest.source_sha,
        manifest.record.sha256
    );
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
