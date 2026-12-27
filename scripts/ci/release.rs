//! Build and verify release assets from a separate checkout of the tagged source.
use lekalo_ci::{lower_hex, platform_arch, require, sha256, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[cfg(test)]
#[path = "release_test.rs"]
mod tests;

struct Target {
    name: &'static str,
    platform: &'static str,
    arch: &'static str,
    extension: &'static str,
}

const TARGETS: &[Target] = &[
    Target {
        name: "x86_64-unknown-linux-gnu",
        platform: "linux",
        arch: "x64",
        extension: ".tar.gz",
    },
    Target {
        name: "aarch64-unknown-linux-gnu",
        platform: "linux",
        arch: "arm64",
        extension: ".tar.gz",
    },
    Target {
        name: "x86_64-apple-darwin",
        platform: "darwin",
        arch: "x64",
        extension: ".tar.gz",
    },
    Target {
        name: "aarch64-apple-darwin",
        platform: "darwin",
        arch: "arm64",
        extension: ".tar.gz",
    },
    Target {
        name: "x86_64-pc-windows-msvc",
        platform: "win32",
        arch: "x64",
        extension: ".zip",
    },
];
const CHECKSUMS: &str = "SHA256SUMS.txt";
const WORKSPACE_PACKAGES: &[&str] = &["lekalo-cli", "lekalo-core"];

fn identifiers(text: &str) -> bool {
    text.split('.').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

fn version_for_tag(tag: &str) -> Result<&str> {
    let message = "Expected a v-prefixed release version";
    let version = tag.strip_prefix('v').ok_or(message)?;
    let (release, build) = version
        .split_once('+')
        .map_or((version, None), |(left, right)| (left, Some(right)));
    let (numeric, pre) = release
        .split_once('-')
        .map_or((release, None), |(left, right)| (left, Some(right)));
    let parts: Vec<_> = numeric.split('.').collect();
    require(
        parts.len() == 3
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part.bytes().all(|byte| byte.is_ascii_digit())
                    && (part.len() == 1 || !part.starts_with('0'))
            })
            && build.is_none_or(identifiers)
            && pre.is_none_or(identifiers),
        message,
    )?;
    Ok(version)
}

fn target(name: &str) -> Result<&'static Target> {
    TARGETS
        .iter()
        .find(|target| target.name == name)
        .ok_or_else(|| "Unsupported release target".into())
}

struct Names {
    stem: String,
    archive: String,
    manifest: String,
    executable: String,
}

impl Target {
    fn binary_name(&self) -> &'static str {
        if self.platform == "win32" {
            "lekalo.exe"
        } else {
            "lekalo"
        }
    }

    fn names(&self, tag: &str) -> Result<Names> {
        version_for_tag(tag)?;
        let stem = format!("lekalo-{tag}-{}", self.name);
        Ok(Names {
            archive: format!("{stem}{}", self.extension),
            manifest: format!("{stem}.build.json"),
            executable: if self.platform == "win32" {
                format!("{stem}.exe")
            } else {
                stem.clone()
            },
            stem,
        })
    }
}

fn run(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    require(
        output.status.success(),
        format!(
            "{} failed ({}): {}",
            command.get_program().to_string_lossy(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        ),
    )?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn hash(path: &Path) -> Result<String> {
    Ok(sha256(&fs::read(path)?))
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

fn source_packages(source: &Path) -> Result<Vec<Package>> {
    let raw = run(Command::new("cargo")
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .current_dir(source))?;
    Ok(serde_json::from_str::<Metadata>(&raw)?.packages)
}

fn validate_versions<'a>(tag: &'a str, packages: &[Package]) -> Result<&'a str> {
    let version = version_for_tag(tag)?;
    for name in WORKSPACE_PACKAGES {
        let package = packages
            .iter()
            .find(|package| &package.name == name)
            .ok_or_else(|| format!("Missing workspace package {name}"))?;
        require(
            package.version == version,
            format!("{name} version differs from the release tag"),
        )?;
    }
    Ok(version)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    name: String,
    draft: bool,
}

fn validate_release<'a>(
    tag: &'a str,
    release: &Release,
    packages: Option<&[Package]>,
) -> Result<&'a str> {
    let version = version_for_tag(tag)?;
    require(release.tag_name == tag, "Release tag mismatch")?;
    require(!release.draft, "Release must be published")?;
    require(
        release.name == version || release.name == tag,
        "Release title must equal the version or tag",
    )?;
    if let Some(packages) = packages {
        validate_versions(tag, packages)?;
    }
    Ok(version)
}

fn release_info(tag: &str, repository: &str) -> Result<Release> {
    let raw =
        run(Command::new("gh").args(["api", &format!("repos/{repository}/releases/tags/{tag}")]))?;
    Ok(serde_json::from_str(&raw)?)
}

fn source_commit(source: &Path) -> Result<String> {
    let status = run(Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=all"])
        .current_dir(source))?;
    require(status.is_empty(), "Release source must be clean")?;
    let commit = run(Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(source))?;
    require(lower_hex(&commit, 40), "Expected the tagged commit SHA")?;
    Ok(commit)
}

fn create_archive(stage: &Path, output: &Path, tag: &str, target: &Target) -> Result<PathBuf> {
    let names = target.names(tag)?;
    let path = output.join(&names.archive);
    fs::create_dir_all(output)?;
    if target.platform == "win32" {
        require(
            platform_arch().0 == "win32",
            "Windows archives must be built on Windows",
        )?;
        run(Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference = \"Stop\"; Compress-Archive -LiteralPath $env:LEKALO_ARCHIVE_SOURCE -DestinationPath $env:LEKALO_ARCHIVE_DESTINATION"])
            .env("LEKALO_ARCHIVE_SOURCE", stage.join(&names.stem))
            .env("LEKALO_ARCHIVE_DESTINATION", &path))?;
    } else {
        run(Command::new("tar")
            .arg("-czf")
            .arg(&path)
            .arg("-C")
            .arg(stage)
            .arg(names.stem))?;
    }
    Ok(path)
}

fn extract_archive(archive: &Path, destination: &Path, target: &Target) -> Result<()> {
    fs::create_dir_all(destination)?;
    if target.platform == "win32" {
        run(Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference = \"Stop\"; Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory($env:LEKALO_ARCHIVE_SOURCE, $env:LEKALO_ARCHIVE_DESTINATION)"])
            .env("LEKALO_ARCHIVE_SOURCE", archive)
            .env("LEKALO_ARCHIVE_DESTINATION", destination))?;
    } else {
        run(Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(destination))?;
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct BuildRecord {
    tag: String,
    version: String,
    target: String,
    source_commit: String,
    workflow_commit: Option<String>,
    build_run: Option<String>,
    #[serde(default)]
    rustc: String,
    #[serde(default)]
    cargo_lock_sha256: String,
    executable: String,
    binary_sha256: String,
    archive: String,
    archive_sha256: String,
}

fn collect_assets(directory: &Path, tag: &str, commit: &str) -> Result<Vec<String>> {
    require(lower_hex(commit, 40), "Expected the tagged commit SHA")?;
    let version = version_for_tag(tag)?;
    let mut expected = BTreeSet::new();
    for target in TARGETS {
        let names = target.names(tag)?;
        let record: BuildRecord =
            serde_json::from_slice(&fs::read(directory.join(&names.manifest))?)?;
        require(record.tag == tag, "Build tag mismatch")?;
        require(record.version == version, "Build version mismatch")?;
        require(
            record.source_commit == commit,
            "Build source commit mismatch",
        )?;
        require(record.target == target.name, "Build target mismatch")?;
        require(
            record.archive == names.archive,
            "Build archive name mismatch",
        )?;
        require(
            record.archive_sha256 == hash(&directory.join(&names.archive))?,
            "Archive checksum mismatch",
        )?;
        require(
            record.executable == names.executable,
            "Build executable name mismatch",
        )?;
        require(
            record.binary_sha256 == hash(&directory.join(&names.executable))?,
            "Executable checksum mismatch",
        )?;
        expected.extend([names.archive, names.manifest, names.executable]);
    }
    let mut actual = BTreeSet::new();
    for entry in fs::read_dir(directory)? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| "Non-UTF-8 release file name")?;
        if name != CHECKSUMS {
            actual.insert(name);
        }
    }
    require(
        actual == expected,
        "Release must contain exactly all five executables, archives and build records",
    )?;
    let mut checksums = String::new();
    for name in &expected {
        checksums.push_str(&format!("{}  {name}\n", hash(&directory.join(name))?));
    }
    fs::write(directory.join(CHECKSUMS), checksums)?;
    Ok(expected.into_iter().chain([CHECKSUMS.into()]).collect())
}

fn verify_downloaded(local: &Path, downloaded: &Path, names: &[String]) -> Result<()> {
    for name in names {
        require(
            hash(&downloaded.join(name))? == hash(&local.join(name))?,
            format!("Uploaded asset differs: {name}"),
        )?;
    }
    Ok(())
}

fn package_binary(
    source: &Path,
    output: &Path,
    tag: &str,
    target: &Target,
    commit: &str,
) -> Result<()> {
    let version = version_for_tag(tag)?;
    let names = target.names(tag)?;
    let (platform, arch) = platform_arch();
    require(
        platform == target.platform,
        "Build must run on the target OS",
    )?;
    require(
        arch == target.arch,
        "Build must run on the target architecture",
    )?;
    require(source_commit(source)? == commit, "Source commit changed")?;
    validate_versions(tag, &source_packages(source)?)?;
    let binary = source
        .join("target")
        .join(target.name)
        .join("release")
        .join(target.binary_name());
    let expected_version = format!("lekalo {version}");
    require(
        run(Command::new(&binary).arg("--version"))? == expected_version,
        "Compiled executable version mismatch",
    )?;
    run(Command::new(&binary).arg("--help"))?;

    let stage = tempfile::Builder::new()
        .prefix("lekalo-release-stage-")
        .tempdir()?;
    let contents = stage.path().join(&names.stem);
    fs::create_dir(&contents)?;
    let copy = contents.join(target.binary_name());
    fs::copy(&binary, &copy)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o755))?;
    }
    fs::copy(source.join("README.md"), contents.join("README.md"))?;
    let archive_path = create_archive(stage.path(), output, tag, target)?;
    let extracted = tempfile::Builder::new()
        .prefix("lekalo-release-smoke-")
        .tempdir()?;
    extract_archive(&archive_path, extracted.path(), target)?;
    let executable = extracted
        .path()
        .join(&names.stem)
        .join(target.binary_name());
    require(
        hash(&executable)? == hash(&binary)?,
        "Extracted executable differs",
    )?;
    require(
        run(Command::new(&executable)
            .arg("--version")
            .current_dir(extracted.path()))?
            == expected_version,
        "Extracted executable version mismatch",
    )?;
    for arg in ["--help", "compatibility"] {
        run(Command::new(&executable)
            .arg(arg)
            .current_dir(extracted.path()))?;
    }
    fs::copy(&executable, output.join(&names.executable))?;
    require(
        source_commit(source)? == commit,
        "Build modified release source",
    )?;
    let build_run = env::var("GITHUB_RUN_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .map(|id| {
            let server = env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "undefined".into());
            let repo = env::var("GITHUB_REPOSITORY").unwrap_or_else(|_| "undefined".into());
            format!("{server}/{repo}/actions/runs/{id}")
        });
    let record = BuildRecord {
        tag: tag.into(),
        version: version.into(),
        target: target.name.into(),
        source_commit: commit.into(),
        workflow_commit: env::var("GITHUB_WORKFLOW_SHA").ok(),
        build_run,
        rustc: run(Command::new("rustc").args(["--version", "--verbose"]))?,
        cargo_lock_sha256: hash(&source.join("Cargo.lock"))?,
        executable: names.executable,
        binary_sha256: hash(&binary)?,
        archive: names.archive,
        archive_sha256: hash(&archive_path)?,
    };
    let mut raw = serde_json::to_vec_pretty(&record)?;
    raw.push(b'\n');
    fs::write(output.join(names.manifest), raw)?;
    println!("Verified {}", record.archive);
    Ok(())
}

fn publish(source: &Path, output: &Path, tag: &str, commit: &str) -> Result<()> {
    require(
        source_commit(source)? == commit,
        "Release tag moved during the build",
    )?;
    let repo = env::var("GITHUB_REPOSITORY")?;
    validate_release(tag, &release_info(tag, &repo)?, None)?;
    let files = collect_assets(output, tag, commit)?;
    run(Command::new("gh")
        .args(["release", "upload", tag, "--repo", &repo, "--clobber"])
        .args(files.iter().map(|name| output.join(name))))?;
    let downloaded = tempfile::Builder::new()
        .prefix("lekalo-release-download-")
        .tempdir()?;
    run(Command::new("gh")
        .args(["release", "download", tag, "--repo", &repo, "--dir"])
        .arg(downloaded.path())
        .args(files.iter().flat_map(|name| ["--pattern", name])))?;
    verify_downloaded(output, downloaded.path(), &files)?;
    println!(
        "Uploaded and downloaded all {} verified assets for {tag}",
        files.len()
    );
    Ok(())
}

fn main_command() -> Result<()> {
    let tag = env::var("RELEASE_TAG").unwrap_or_default();
    version_for_tag(&tag)?;
    let cwd = env::current_dir()?;
    let source = cwd.join(env::var_os("RELEASE_SOURCE_DIR").unwrap_or_else(|| "source".into()));
    let output = cwd.join("dist");
    let commit = env::var("SOURCE_COMMIT").unwrap_or_default();
    match env::args().nth(1).as_deref() {
        Some("check-version") => {
            validate_versions(&tag, &source_packages(&source)?)?;
            println!("Cargo package versions match {tag}");
        }
        Some("prepare") => {
            let source_sha = source_commit(&source)?;
            let release = release_info(&tag, &env::var("GITHUB_REPOSITORY")?)?;
            validate_release(&tag, &release, Some(&source_packages(&source)?))?;
            let mut file = OpenOptions::new().append(true).create(true).open(
                env::var_os("GITHUB_OUTPUT")
                    .ok_or("GITHUB_OUTPUT is required for release preparation")?,
            )?;
            writeln!(file, "source-commit={source_sha}")?;
            println!("Release {tag} will build source commit {source_sha}");
        }
        Some("package") => package_binary(
            &source,
            &output,
            &tag,
            target(&env::var("RELEASE_TARGET").unwrap_or_default())?,
            &commit,
        )?,
        Some("collect") => {
            collect_assets(&output, &tag, &commit)?;
        }
        Some("publish") => publish(&source, &output, &tag, &commit)?,
        _ => {
            return Err(
                "Usage: lekalo-release check-version|prepare|package|collect|publish".into(),
            )
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = main_command() {
        eprintln!("{error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
