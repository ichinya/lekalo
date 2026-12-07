//! Native compiler runtime bundles. Only the executable entry's literal header
//! opts in; wire requests and project files confer no additional authority.
use super::{
    compiler_peer::{self, Role, Session},
    confinement::{Sandbox, SandboxPolicy},
    plan, scopes,
    transport::{AdapterCommand, TransportFailure, TransportLimits, TransportSuccess},
    TargetFailure,
};
use crate::project_fs::Fs;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::AtomicBool;

const MARKER: &[u8] = b"lekalo-runtime-bundle: runtime-bundle.json";
const SCHEMA: &str = "lekalo/compiler-runtime/v1.3.1";
const MAX_NATIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct PackageResource {
    pub path: String,
    pub digest: String,
}

/// Transitive code/data closure of a manifest-pinned runtime document. Both
/// install planning and package admission verify it without launching code.
pub(crate) fn package_files(
    root: &Path,
    manifest: &crate::adapter_package::manifest::ManifestDocument,
) -> Result<Vec<PackageResource>, TargetFailure> {
    if !declared_entry(&root.join(manifest.entry())) {
        return Ok(Vec::new());
    }
    let fs = Fs::open(root).map_err(|_| refusal())?;
    let document = pinned_document(&fs, manifest)?;
    if document.entry.path != manifest.entry()
        || !has_marker(&checked(&fs, &document.entry, MAX_ENTRY_BYTES)?)
    {
        return Err(refusal());
    }
    let compiler = select_compiler(&document)?;
    checked(&fs, &compiler.resource, MAX_NATIVE_BYTES)?;
    let mut files = vec![PackageResource {
        path: compiler.resource.path.clone(),
        digest: compiler.resource.digest.clone(),
    }];
    let mut total = 0usize;
    for library in document.libraries {
        total += checked(&fs, &library, 4 * 1024 * 1024)?.len();
        if total > 16 * 1024 * 1024 {
            return Err(refusal());
        }
        files.push(PackageResource {
            path: library.path,
            digest: library.digest,
        });
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    if files.windows(2).any(|rows| rows[0].path == rows[1].path) {
        return Err(refusal());
    }
    Ok(files)
}

fn pinned_document(
    fs: &Fs,
    manifest: &crate::adapter_package::manifest::ManifestDocument,
) -> Result<Document, TargetFailure> {
    let pin = manifest
        .files()
        .iter()
        .find(|file| file.path() == "runtime-bundle.json")
        .ok_or_else(refusal)?;
    let data = checked(
        fs,
        &Resource {
            path: pin.path().to_owned(),
            digest: pin.digest().as_str().to_owned(),
            bytes: pin.bytes() as usize,
        },
        64 * 1024,
    )?;
    let document: Document = serde_json::from_slice(&data).map_err(|_| refusal())?;
    validate_document(&document)?;
    let entry = manifest
        .files()
        .iter()
        .find(|file| file.path() == manifest.entry())
        .ok_or_else(refusal)?;
    if document.entry.path != entry.path()
        || document.entry.bytes != entry.bytes() as usize
        || document.entry.digest != entry.digest().as_str()
    {
        return Err(refusal());
    }
    Ok(document)
}

#[cfg(unix)]
pub(crate) fn installed_peer(
    root: &Path,
    manifest: &crate::adapter_package::manifest::ManifestDocument,
) -> Result<Option<String>, TargetFailure> {
    if !declared_entry(&root.join(manifest.entry())) {
        return Ok(None);
    }
    let fs = Fs::open(root).map_err(|_| refusal())?;
    let document = pinned_document(&fs, manifest)?;
    Ok(Some(select_compiler(&document)?.resource.path.clone()))
}

fn host_platform() -> String {
    format!(
        "{}-{}",
        match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            os => os,
        },
        match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            arch => arch,
        }
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    path: String,
    digest: String,
    bytes: usize,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compiler {
    kind: String,
    version: String,
    platform: String,
    resource: Resource,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema_version: String,
    entry: Resource,
    arguments: Vec<String>,
    compilers: Vec<Compiler>,
    libraries: Vec<Resource>,
}

fn select_compiler(document: &Document) -> Result<&Compiler, TargetFailure> {
    let platform = host_platform();
    document
        .compilers
        .iter()
        .find(|row| row.platform == platform)
        .ok_or_else(refusal)
}

fn resource_leaf<'a>(
    resource: &'a Resource,
    directory: &str,
    limit: usize,
) -> Result<&'a str, TargetFailure> {
    let (parent, name) = resource.path.rsplit_once('/').ok_or_else(refusal)?;
    if parent != directory
        || !scopes::is_logical_path(name)
        || resource.bytes == 0
        || resource.bytes > limit
        || !super::wire::is_sha256_digest(&resource.digest)
    {
        return Err(refusal());
    }
    Ok(name)
}

fn validate_document(document: &Document) -> Result<(), TargetFailure> {
    use std::collections::BTreeSet;
    if document.schema_version != SCHEMA
        || document.entry.path.contains('/')
        || !scopes::is_logical_path(&document.entry.path)
        || document.compilers.is_empty()
        || document.compilers.len() > 32
        || document.libraries.len() > 256
        || document.arguments.len() > 32
        || document.arguments.iter().any(|arg| {
            arg.is_empty()
                || arg.len() > 256
                || !arg.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        })
    {
        return Err(refusal());
    }
    let mut platforms = BTreeSet::new();
    let mut binaries = BTreeSet::new();
    for compiler in &document.compilers {
        if !scopes::is_token(&compiler.kind)
            || !scopes::is_token(&compiler.platform)
            || compiler.version.is_empty()
            || compiler.version.len() > 64
            || !compiler
                .version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
            || !platforms.insert(&compiler.platform)
        {
            return Err(refusal());
        }
        binaries.insert(resource_leaf(
            &compiler.resource,
            &format!("runtime/{}", compiler.platform),
            MAX_NATIVE_BYTES,
        )?);
    }
    let mut names = BTreeSet::new();
    let mut total = 0;
    for library in &document.libraries {
        let name = resource_leaf(library, "runtime/libraries", 4 * 1024 * 1024)?;
        total += library.bytes;
        if binaries.contains(name) || !names.insert(name) || total > 16 * 1024 * 1024 {
            return Err(refusal());
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct Context<'a> {
    schema_version: &'static str,
    kind: &'a str,
    version: &'a str,
    platform: &'a str,
    digest: &'a str,
    libraries_digest: String,
}
#[derive(Serialize)]
struct LibraryPin {
    path: String,
    sha256: String,
    bytes: usize,
}

fn refusal() -> TargetFailure {
    TargetFailure::TransportFailed {
        detail: "runtime-bundle",
    }
}
fn read(fs: &Fs, path: &str, bound: usize) -> Result<Vec<u8>, TargetFailure> {
    if !scopes::is_logical_path(path) {
        return Err(refusal());
    }
    let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
    fs.read_file_opt(directory, name, bound)
        .map_err(|_| refusal())?
        .ok_or_else(refusal)
}
fn checked(fs: &Fs, resource: &Resource, bound: usize) -> Result<Vec<u8>, TargetFailure> {
    if resource.bytes == 0 || resource.bytes > bound {
        return Err(refusal());
    }
    let bytes = read(fs, &resource.path, bound)?;
    if bytes.len() != resource.bytes
        || resource.digest != format!("sha256:{}", plan::sha256_hex(&bytes))
    {
        return Err(refusal());
    }
    Ok(bytes)
}
fn has_marker(bytes: &[u8]) -> bool {
    let mut lines = bytes.split(|&byte| byte == b'\n');
    if !lines.next().is_some_and(|line| line.starts_with(b"#!")) {
        return false;
    }
    lines.next().and_then(|line| {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        line.strip_prefix(b"// ")
            .or_else(|| line.strip_prefix(b"# "))
    }) == Some(MARKER)
}

fn declared_entry(path: &Path) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut header = Vec::new();
    file.take(512).read_to_end(&mut header).is_ok() && has_marker(&header)
}

pub(super) fn declared(command: &AdapterCommand) -> bool {
    command
        .args
        .first()
        .is_some_and(|path| declared_entry(Path::new(path)))
}

/// Stage verified bytes before either peer starts. The compiler gets an empty
/// project view, no application read roots, and no granted environment pairs.
pub(super) fn run(
    sandbox: &Sandbox,
    command: &AdapterCommand,
    request: &[u8],
    limits: &TransportLimits,
    cancel: Option<&AtomicBool>,
    env: &[(String, String)],
) -> Result<TransportSuccess, TargetFailure> {
    if !sandbox.policy.children_denied
        || sandbox.policy.native_execution
        || sandbox.policy.network_allowlist
    {
        return Err(refusal());
    }
    let entry = Path::new(command.args.first().ok_or_else(refusal)?);
    let parent = entry.parent().ok_or_else(refusal)?;
    let fs = Fs::open(parent).map_err(|_| refusal())?;
    let manifest = crate::adapter_package::manifest::ManifestDocument::from_bytes(&read(
        &fs,
        "adapter.manifest.json",
        1024 * 1024,
    )?)
    .map_err(|_| refusal())?;
    let document = pinned_document(&fs, &manifest)?;
    if Some(document.entry.path.as_str()) != entry.file_name().and_then(|name| name.to_str()) {
        return Err(refusal());
    }
    let entry_bytes = checked(&fs, &document.entry, MAX_ENTRY_BYTES)?;
    if !has_marker(&entry_bytes) {
        return Err(refusal());
    }
    let compiler = select_compiler(&document)?;
    let native_bytes = checked(&fs, &compiler.resource, MAX_NATIVE_BYTES)?;
    let compiler_sandbox = Sandbox::new(
        &sandbox.project,
        &[],
        &[],
        false,
        SandboxPolicy::strict().with_bounded_resources(sandbox.policy.bounded_resources),
    )?;
    let native_name = compiler
        .resource
        .path
        .rsplit('/')
        .next()
        .ok_or_else(refusal)?;
    let executable = compiler_sandbox.runtime.join(native_name);
    std::fs::write(&executable, native_bytes).map_err(|_| refusal())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o500))
            .map_err(|_| refusal())?;
    }
    let mut library_pins = Vec::new();
    let mut library_bytes = 0usize;
    for library in &document.libraries {
        let name = library
            .path
            .strip_prefix("runtime/libraries/")
            .ok_or_else(refusal)?;
        let data = checked(&fs, library, 4 * 1024 * 1024)?;
        library_bytes += data.len();
        if library_bytes > 16 * 1024 * 1024 {
            return Err(refusal());
        }
        std::fs::write(compiler_sandbox.runtime.join(name), data).map_err(|_| refusal())?;
        library_pins.push(LibraryPin {
            path: name.to_owned(),
            sha256: library.digest[7..].to_owned(),
            bytes: library.bytes,
        });
    }
    library_pins.sort_by(|left, right| left.path.cmp(&right.path));
    if library_pins
        .windows(2)
        .any(|rows| rows[0].path == rows[1].path)
    {
        return Err(refusal());
    }
    let libraries_digest = format!(
        "sha256:{}",
        plan::sha256_hex(&serde_json::to_vec(&library_pins).map_err(|_| refusal())?)
    );
    let staged_entry = sandbox.runtime.join(&document.entry.path);
    std::fs::write(&staged_entry, entry_bytes).map_err(|_| refusal())?;
    let context_value = serde_json::to_value(Context {
        schema_version: SCHEMA,
        kind: &compiler.kind,
        version: &compiler.version,
        platform: &compiler.platform,
        digest: &compiler.resource.digest,
        libraries_digest,
    })
    .map_err(|_| refusal())?;
    let context = serde_json::to_string(&context_value).map_err(|_| refusal())?;
    let mut producer = command.clone();
    producer.args[0] = staged_entry.to_string_lossy().into_owned();
    if producer
        .args
        .iter()
        .any(|value| value == "--lekalo-compiler-session-json")
    {
        return Err(refusal());
    }
    producer
        .args
        .extend(["--lekalo-compiler-session-json".into(), context]);
    let native = AdapterCommand {
        program: executable,
        args: document.arguments.clone(),
    };
    let session = Session::new(limits);
    std::thread::scope(|scope| {
        let native_session = session.clone();
        let session_ref = &session;
        let compiler_ref = &compiler_sandbox;
        let native_job = scope.spawn(move || {
            let result = compiler_peer::with(native_session, Role::Compiler, || {
                compiler_ref.run_inner(
                    &native,
                    b"",
                    limits,
                    false,
                    cancel,
                    &[("GOMAXPROCS".into(), "2".into())],
                )
            });
            if !session_ref.is_stopped() {
                session_ref.fail(match &result {
                    Err(TargetFailure::Timeout) => TransportFailure::Timeout,
                    Err(TargetFailure::Cancelled) => TransportFailure::Cancelled,
                    Err(TargetFailure::OutputLimit { stream }) => {
                        TransportFailure::OutputLimit { stream: *stream }
                    }
                    _ => TransportFailure::Spawn,
                });
            }
            result
        });
        let result = compiler_peer::with(session.clone(), Role::Producer, || {
            sandbox.run_inner(&producer, request, limits, true, cancel, env)
        });
        let verified = if result.is_ok() {
            session.verify(cancel)
        } else {
            Ok(())
        };
        session.stop();
        let native_result = native_job.join();
        session.join_relays();
        if native_result.is_err() {
            return Err(refusal());
        }
        if cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)) {
            return Err(TargetFailure::Cancelled);
        }
        if let Some(failure) = session.failure() {
            return Err(super::transport_failure(failure));
        }
        verified.map_err(super::transport_failure)?;
        if let Ok(success) = &result {
            if let Ok(response) = serde_json::from_slice::<serde_json::Value>(&success.stdout) {
                if response
                    .get("protocol_version")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(super::version::supports_compiler_runtime)
                    && response
                        .get("evidence")
                        .and_then(|e| e.get("compiler_runtime"))
                        != Some(&context_value)
                {
                    return Err(refusal());
                }
            }
            sandbox.record_runtime(
                serde_json::from_value(context_value.clone()).map_err(|_| refusal())?,
            );
        }
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn script_entries_declare_the_bundle_in_their_own_comment_syntax() {
        assert!(has_marker(
            b"#!/bin/sh\r\n# lekalo-runtime-bundle: runtime-bundle.json\r\n"
        ));
        assert!(has_marker(
            b"#!/usr/bin/env runner\n// lekalo-runtime-bundle: runtime-bundle.json\n"
        ));
        assert!(!has_marker(
            b"# lekalo-runtime-bundle: runtime-bundle.json\n"
        ));
    }

    #[test]
    fn package_owns_its_compiler_identity_and_library_layout() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let mut document = json!({
            "schema_version": SCHEMA,
            "entry": {"path":"driver","digest":digest,"bytes":1},
            "compilers":[{"kind":"sample","version":"2.1","platform":"test-arch",
                "resource":{"path":"runtime/test-arch/sample","digest":digest,"bytes":1}}],
            "arguments":["analyze","--stdio"],
            "libraries":[{"path":"runtime/libraries/base.data","digest":digest,"bytes":1}]
        });
        let accepted = |value| validate_document(&serde_json::from_value(value).unwrap()).is_ok();
        assert!(accepted(document.clone()));
        document["schema_version"] = json!("lekalo/compiler-runtime/v1.3.0");
        assert!(!accepted(document.clone()));
        document["schema_version"] = json!(SCHEMA);
        document["libraries"][0]["path"] = json!("runtime/libraries/sample");
        assert!(!accepted(document));
    }
}
