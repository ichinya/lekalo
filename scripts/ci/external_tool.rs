//! Prepare pinned packages and their test inputs for the host checkout.
use lekalo_ci::external_cache::{physical, Cache};
use lekalo_ci::{plain, require, service_commands, sha256, storage_provider, Result, Service};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command};

const PHP: &str = "lekalo-php";
const LARAVEL: &str = "lekalo-php-laravel";

fn target(host: &Path) -> PathBuf {
    host.join("target")
}

fn relative(path: &str) -> bool {
    !path.contains(['\\', ':', '\0', '\n', '\r'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn env_output(entries: &[(&str, String)]) -> Result<()> {
    if let Some(output) = env::var_os("GITHUB_ENV").filter(|output| !output.is_empty()) {
        let mut lines = String::new();
        for (key, value) in entries {
            require(
                !value.contains(['\n', '\r']),
                format!("Invalid CI environment value for {key}"),
            )?;
            lines.push_str(&format!("{key}={value}\n"));
        }
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(output)?
            .write_all(lines.as_bytes())?;
    }
    Ok(())
}

fn link_checkout(cache: &Cache, host: &Path, name: &str) -> Result<PathBuf> {
    // cmd's mklink parses embedded forward slashes as switches. Resolve the
    // existing target and build the new path with native separators.
    let checkout = physical(&cache.source(name)?)?;
    let link = host.join("tests").join("external").join(name);
    if let Ok(existing) = physical(&link) {
        require(
            existing == checkout,
            format!("Refusing to replace existing {}", link.display()),
        )?;
    } else {
        fs::create_dir_all(link.parent().unwrap())?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&checkout, &link)?;
        #[cfg(windows)]
        {
            let result = Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .args([&link, &checkout])
                .output()?;
            require(
                result.status.success(),
                String::from_utf8_lossy(&result.stderr).trim().to_owned(),
            )?;
        }
    }
    Ok(checkout)
}

fn copy_pinned(source: &Path, destination: &Path) -> Result<()> {
    let bytes = plain(source)?;
    let parent = destination.parent().expect("fixture parent");
    fs::create_dir_all(parent)?;
    if !destination.exists() {
        let mut copy = tempfile::NamedTempFile::new_in(parent)?;
        copy.write_all(&bytes)?;
        copy.as_file()
            .set_permissions(fs::metadata(source)?.permissions())?;
        match copy.persist_noclobber(destination) {
            Ok(_) => return Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.error.into()),
        }
    }
    require(
        plain(destination)? == bytes,
        format!(
            "Host fixture differs from its pinned package: {}",
            destination.display()
        ),
    )
}

#[derive(Deserialize)]
struct PhpManifest {
    integrity: PhpIntegrity,
}

#[derive(Deserialize)]
struct PhpIntegrity {
    files: Vec<PhpEntry>,
}

#[derive(Deserialize)]
struct PhpEntry {
    path: String,
    bytes: u64,
    digest: String,
}

fn verify_php(path: &Path, entry: &PhpEntry) -> Result<()> {
    let bytes = plain(path)?;
    require(
        bytes.len() as u64 == entry.bytes && format!("sha256:{}", sha256(&bytes)) == entry.digest,
        format!(
            "PHP compatibility artifact differs from the pinned manifest: {}",
            path.display()
        ),
    )
}

fn provision_php(cache: &Cache, host: &Path) -> Result<()> {
    let runtime = link_checkout(cache, host, PHP)?;
    let rules = link_checkout(cache, host, LARAVEL)?;
    let published = "host-tests/adapters/php-laravel/adapter.manifest.json";
    let manifest: PhpManifest = serde_json::from_slice(&plain(&rules.join(published))?)?;
    let entry = manifest
        .integrity
        .files
        .iter()
        .find(|entry| entry.path == "adapter.php")
        .ok_or("Pinned PHP manifest has no adapter.php entry")?;
    let source = rules.join("compat/adapter.php");
    let destination = host.join("adapters/php-laravel").join(&entry.path);
    verify_php(&source, entry)?;
    if !destination.exists() {
        copy_pinned(&source, &destination)?;
    }
    verify_php(&destination, entry)?;

    for (from, to) in [
        (published, "adapters/php-laravel/adapter.manifest.json"),
        ("compat/build.php", "adapters/php-laravel/build.php"),
        ("compat/main.php", "adapters/php-laravel/main.php"),
        ("compat/packages.php", "adapters/php-laravel/packages.php"),
        (
            "compat/tests/process.php",
            "adapters/php-laravel/tests/process.php",
        ),
        (
            "pilots/worklog-changelog/backends.json",
            "adapters/pilots/worklog.json",
        ),
        (
            "pilots/task-links/profile.json",
            "adapters/pilots/task-links.json",
        ),
        (
            "pilots/worklog-changelog/run.php",
            "tests/fixtures/pilot/worklog-changelog/php/run.php",
        ),
        (
            "pilots/task-links/TaskLinksStore.php",
            "tests/fixtures/php-laravel/planner/app/Lekalo/TaskLinksStore.php",
        ),
        (
            "pilots/task-links/task-links-worker.php",
            "tests/fixtures/php-laravel/planner/src/task-links-worker.php",
        ),
    ] {
        copy_pinned(&rules.join(from), &host.join(to))?;
    }
    env_output(&[("LEKALO_PHP_SRC", runtime.join("src").display().to_string())])
}

fn provision_fixtures(host: &Path, owner: &Path, paths: &[String], prefix: &str) -> Result<()> {
    for path in paths {
        require(
            (path.starts_with("tests/fixtures/") || path.starts_with("examples/"))
                && relative(path)
                && !path.contains("..")
                && path
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-')),
            format!("Invalid fixture directory: {path}"),
        )?;
        let output = Command::new("git")
            .args(["ls-files", "-z", "--", &format!("{prefix}{path}/")])
            .current_dir(owner)
            .output()?;
        require(
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        )?;
        let paths = String::from_utf8(output.stdout)?;
        require(
            !paths.is_empty(),
            format!("Missing package fixtures: {path}"),
        )?;
        for entry in paths.split('\0').filter(|entry| !entry.is_empty()) {
            let output = entry
                .strip_prefix(prefix)
                .ok_or("Fixture lies outside its package prefix")?;
            require(
                relative(output),
                format!("Invalid package fixture: {output}"),
            )?;
            copy_pinned(&owner.join(entry), &host.join(output))?;
        }
    }
    Ok(())
}

fn provision(cache: &Cache, host: &Path) -> Result<()> {
    cache.prefetch()?;
    provision_php(cache, host)?;
    for (name, pin) in cache.packages() {
        let owner = cache.source(name)?;
        provision_fixtures(host, &owner, &pin.test_fixtures, "host-tests/")?;
        provision_fixtures(host, &owner, &pin.package_fixtures, "")?;
        if !matches!(name, PHP | LARAVEL) {
            link_checkout(cache, host, name)?;
        }
    }
    if env::var_os("GITHUB_ENV").is_some_and(|path| !path.is_empty()) {
        let services = service_commands(cache.services(), &target(host));
        env_output(&[
            ("LEKALO_SERVICES", services.to_string()),
            (
                "LEKALO_STORAGE_PROVIDER",
                storage_provider(&services)?.to_string(),
            ),
        ])?;
    }
    Ok(())
}

// A module can expose one executable at its root or multiple commands under cmd/.
fn go_target(source: &Path, binary: &str) -> Result<PathBuf> {
    let commands = source.join("cmd");
    if !commands.try_exists()? {
        return Ok(PathBuf::from("."));
    }
    lekalo_ci::directory(&commands)?;
    lekalo_ci::directory(&commands.join(binary))?;
    Ok(Path::new("./cmd").join(binary))
}

fn build_services(cache: &Cache, host: &Path) -> Result<()> {
    let mut built = BTreeSet::new();
    let build_target = target(host).join("external-service-build");
    let destination = target(host).join("external-services").join("debug");
    for (_, spec) in cache.services() {
        if let Service::Script {
            package, script, ..
        } = spec
        {
            if built.insert(script) {
                let root = cache.source(package)?.join("services");
                lekalo_ci::directory(&root)?;
                let bytes = plain(&root.join(script))?;
                require(!bytes.is_empty(), format!("Empty service script: {script}"))?;
                install_service(&destination, script, &bytes)?;
            }
            continue;
        }
        let Service::Native {
            package,
            manifest,
            binary,
        } = spec
        else {
            continue;
        };
        if !built.insert(binary) {
            continue;
        }
        require(
            binary
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_lowercase)
                && binary
                    .bytes()
                    .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
                && relative(manifest),
            "Invalid service build specification",
        )?;
        let source = cache.source(package)?;
        let file = format!("{binary}{}", env::consts::EXE_SUFFIX);
        let output = build_target.join("debug").join(&file);
        let mut build = if manifest == "go.mod" {
            fs::create_dir_all(build_target.join("debug"))?;
            let mut go = Command::new("go");
            go.args([
                "build",
                "-mod=readonly",
                "-trimpath",
                "-buildvcs=false",
                "-ldflags=-s -w",
                "-o",
            ])
            .arg(&output)
            .arg(go_target(&source, binary)?)
            .env("CGO_ENABLED", "0")
            .env("GOWORK", "off")
            .env("GOTOOLCHAIN", "local");
            go
        } else {
            let mut cargo = Command::new("cargo");
            cargo
                .args(["build", "--locked", "--manifest-path"])
                .arg(source.join(manifest))
                .args(["--bin", binary])
                .env("CARGO_TARGET_DIR", &build_target)
                .env("CARGO_PROFILE_DEV_DEBUG", "0")
                .env("CARGO_INCREMENTAL", "0");
            cargo
        };
        let status = build.current_dir(&source).status()?;
        require(status.success(), format!("Service build failed: {package}"))?;
        let bytes = plain(&output)?;
        install_service(&destination, &file, &bytes)?;
    }
    Ok(())
}

fn install_service(destination: &Path, file: &str, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(destination)?;
    let mut copy = tempfile::NamedTempFile::new_in(destination)?;
    copy.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        copy.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    // Never hardlink to a checkout or to Cargo's shared build outputs.
    copy.persist(destination.join(file))
        .map_err(|error| error.error)?;
    Ok(())
}

fn entry_text(arg: &OsString) -> Result<&str> {
    arg.to_str()
        .ok_or_else(|| "Invalid external tool argument".into())
}

fn service_environment(cache: &Cache, host: &Path, with_packages: bool) -> Result<()> {
    let mut services = service_commands(cache.services(), &target(host));
    if with_packages {
        for (role, spec) in cache.services() {
            if let Service::Package { package } = spec {
                let root = cache.source(package)?;
                services[role] = format!("path:{}", root.display()).into();
            }
        }
    }
    println!("{services}");
    Ok(())
}

/// Keep foreign sources out of a developer checkout. Use the Git index so
/// ignored build products and local credentials never enter the snapshot.
fn stage(host: &Path) -> Result<()> {
    let parent = env::var_os("BB_THREAD_STORAGE")
        .filter(|value| !value.is_empty())
        .map_or_else(env::temp_dir, PathBuf::from);
    let parent = physical(&parent)?;
    require(
        !parent.starts_with(host),
        "Use a temporary directory outside the host",
    )?;
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-integration-")
        .tempdir_in(parent)?;
    let root = scratch.path();
    let entries =
        lekalo_ci::fixture_process::git(host, &["ls-files", "--stage", "-z"], "stage inputs")?;
    require(
        entries
            .split(|b| *b == 0)
            .filter(|e| !e.is_empty())
            .all(|e| e.starts_with(b"100644 ") || e.starts_with(b"100755 ")),
        "Only regular files can enter the integration snapshot",
    )?;
    let prefix = root.to_str().ok_or("Expected a UTF-8 staging path")?;
    // On Unix a backslash is a literal part of the scratch directory name.
    #[cfg(windows)]
    let prefix = prefix.replace('\\', "/");
    lekalo_ci::fixture_process::git(
        host,
        &["checkout-index", "--all", &format!("--prefix={prefix}/")],
        "stage checkout",
    )?;
    let cache = Cache::from_env(root)?;
    provision(&cache, root)?;
    println!("{}", scratch.keep().display());
    Ok(())
}

fn run() -> Result<()> {
    let host = physical(&env::current_dir()?)?;
    let args: Vec<_> = env::args_os().skip(1).collect();
    if matches!(args.as_slice(), [arg] if arg == "--stage") {
        return stage(&host);
    }
    let cache = Cache::from_env(&host)?;
    match args.as_slice() {
        [arg] if arg == "--provision" => provision(&cache, &host)?,
        [arg] if arg == "--provision-php" => provision_php(&cache, &host)?,
        [arg] if arg == "--build-services" => build_services(&cache, &host)?,
        [arg] if arg == "--service-environment" => service_environment(&cache, &host, false)?,
        [arg, option] if arg == "--service-environment" && option == "--with-packages" => {
            service_environment(&cache, &host, true)?
        }
        [name] => println!("{}", cache.source(entry_text(name)?)?.display()),
        _ => return Err("Usage: lekalo-external-tool --stage|--provision|--provision-php|--build-services|--service-environment [--with-packages]|<package>".into()),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_services_select_the_declared_command_in_multi_binary_modules() {
        let module = tempfile::tempdir().unwrap();
        let root = module.path();
        assert_eq!(go_target(root, "single").unwrap(), Path::new("."));
        for binary in ["first", "second"] {
            fs::create_dir_all(root.join("cmd").join(binary)).unwrap();
            assert_eq!(
                go_target(root, binary).unwrap(),
                Path::new("./cmd").join(binary)
            );
        }
        assert!(go_target(root, "absent").is_err());
    }
}
