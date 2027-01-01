//! Portable contract packages (issue #365, epic #364).
//!
//! A package is a directory: `manifest.json` plus the OpenAPI entry
//! document and every local `$ref` dependency it reaches, each at its
//! source-relative path. Files ride byte-for-byte (line endings
//! normalized to LF) and references are never rewritten, so any OpenAPI
//! tool opens the entry document inside the package exactly as it did in
//! the source tree. The package digest is the SHA-256 of the canonical
//! manifest under the package digest domain; it depends on neither the
//! build root, the build time nor the host OS.
//!
//! Build and verify read bytes only: nothing in a package is executed,
//! no network is touched, and remote references are refused rather than
//! fetched. See `docs/contract-package.md` for the specification.

pub mod document;
pub mod manifest;
pub mod refs;
pub mod structure;

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

use serde_json::{json, Value as Json};

use crate::project_fs::{EntryType, Fs, FsErrorKind};
use crate::result::DomainResult;

use manifest::{Contract, Document, FileEntry, Format, License, Provenance, Publisher};

/// The manifest contract identity.
pub const SCHEMA: &str = "lekalo/contract-package/v1.3.9";
pub const IDENTITY: &str = "dev.lekalo.contract-package@1.3.9";
/// The digest domain of `packageDigest`.
pub const DIGEST_DOMAIN: &str = "lekalo/contract-package/1";
pub const GENERATOR_ID: &str = "lekalo-core/contract-package";
pub const GENERATOR_VERSION: &str = "1.3.9";
pub const FORMAT_NAME: &str = "openapi";
/// The accepted OpenAPI dialects, the main one first.
pub const DIALECTS: [&str; 2] = ["3.1.0", "3.0.0"];
pub const MANIFEST_FILE: &str = "manifest.json";
/// The per-file bound (the OpenAPI document bound).
pub const MAX_FILE_BYTES: usize = crate::openapi::DOCUMENT_BYTES;
pub const MAX_FILES: usize = 256;
pub const MAX_PACKAGE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// The license text bound.
pub const MAX_LICENSE_BYTES: usize = 64 * 1024;
const MAX_PROJECTION_BYTES: usize = 4096;
const DETAIL_BYTES: usize = 240;
const DOCUMENT_EXTENSIONS: [&str; 3] = ["json", "yaml", "yml"];

/// One stable refusal. A document problem rides the registered
/// `openapi.input-invalid` rule; a package problem rides
/// `runtime.refused` through [`crate::runtime::outcome`]. Either way the
/// detail is one `contract-package.<rule>` token, extended with the file
/// and the JSON Pointer of the offending member when a document names one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Problem {
    detail: String,
    document: bool,
}

pub type Result<T> = std::result::Result<T, Problem>;

impl Problem {
    fn document(rule: &str, file: &str, pointer: Option<&str>) -> Self {
        let mut detail = format!("contract-package.{rule}:file:{file}");
        if let Some(pointer) = pointer.filter(|pointer| !pointer.is_empty()) {
            detail.push_str(":pointer:");
            detail.push_str(pointer);
        }
        Self {
            detail: bound(detail),
            document: true,
        }
    }

    fn package(rule: &str, detail: &str) -> Self {
        let detail = if detail.is_empty() {
            format!("contract-package.{rule}")
        } else {
            format!("contract-package.{rule}:{detail}")
        };
        Self {
            detail: bound(detail),
            document: false,
        }
    }

    /// The `contract-package.<rule>…` detail token.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Whether the refusal is the given package rule.
    fn is_rule(&self, rule: &str) -> bool {
        self.detail == format!("contract-package.{rule}")
            || self
                .detail
                .starts_with(&format!("contract-package.{rule}:"))
    }

    /// Project the refusal onto the shared CLI diagnostic and exit contract.
    pub fn to_result(&self) -> DomainResult {
        if self.document {
            DomainResult::invalid(crate::openapi::io_failure(&self.detail))
        } else {
            crate::runtime::outcome(Err(crate::runtime::error(&self.detail)))
        }
    }
}

/// Keep the detail inside the wire token bound, on a char boundary.
fn bound(mut detail: String) -> String {
    if detail.len() <= DETAIL_BYTES {
        return detail;
    }
    let mut cut = DETAIL_BYTES;
    while !detail.is_char_boundary(cut) {
        cut -= 1;
    }
    detail.truncate(cut);
    detail
}

/// What one package is built from.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    /// The directory that becomes the package root: the entry document's
    /// directory.
    pub root: &'a Path,
    /// The entry document, relative to the root with `/` separators.
    pub entry: &'a str,
    pub publisher: &'a str,
    pub contract_id: &'a str,
    /// The publication version (SemVer).
    pub version: &'a str,
    pub license: Option<LicenseRequest<'a>>,
}

/// The license a publisher declares.
#[derive(Clone, Copy, Debug)]
pub struct LicenseRequest<'a> {
    pub spdx: &'a str,
    /// The license text, relative to the root; packaged when given.
    pub file: Option<&'a str>,
}

/// One built package: the manifest and the LF-normalized bytes of every
/// listed file.
#[derive(Clone, Debug)]
pub struct Package {
    pub manifest: manifest::Manifest,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Package {
    /// The package digest.
    pub fn digest(&self) -> &str {
        &self.manifest.package_digest
    }

    pub fn manifest_value(&self) -> Json {
        self.manifest.to_value()
    }

    /// Write exactly `manifest.json` plus the listed files into
    /// `directory`, which must not exist or be empty.
    pub fn write_to(&self, directory: &Path) -> Result<()> {
        match std::fs::read_dir(directory) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return Err(Problem::package("output-not-empty", ""));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir_all(directory)
                    .map_err(|_| Problem::package("output-unwritable", ""))?;
            }
            Err(_) => return Err(Problem::package("output-unwritable", "")),
        }
        // Every listed path passed the portable grammar: relative, no
        // traversal, so the join cannot leave the output directory.
        for (path, bytes) in &self.files {
            let target = directory.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|_| Problem::package("output-unwritable", path))?;
            }
            std::fs::write(&target, bytes)
                .map_err(|_| Problem::package("output-unwritable", path))?;
        }
        let mut text = serde_json::to_string_pretty(&self.manifest).expect("manifest serializes");
        text.push('\n');
        std::fs::write(directory.join(MANIFEST_FILE), text)
            .map_err(|_| Problem::package("output-unwritable", MANIFEST_FILE))?;
        Ok(())
    }
}

/// Build one package in memory from the entry document's directory.
pub fn build(input: &Input<'_>) -> Result<Package> {
    if !is_identifier(input.publisher) {
        return Err(Problem::package("identifier", input.publisher));
    }
    if !is_identifier(input.contract_id) {
        return Err(Problem::package("identifier", input.contract_id));
    }
    let version = match semver::Version::parse(input.version) {
        Ok(version) => version.to_string(),
        Err(_) => return Err(Problem::package("version", input.version)),
    };
    if let Some(license) = input.license {
        if !is_spdx(license.spdx) {
            return Err(Problem::package("license-spdx", license.spdx));
        }
    }
    let reader = Reader::open(input.root)?;
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut documents: BTreeMap<String, Json> = BTreeMap::new();
    let entry = input.entry;
    let (bytes, parsed) = reader.document(entry)?;
    files.insert(entry.to_owned(), bytes);
    documents.insert(entry.to_owned(), parsed);
    let facts = structure::check_entry(&documents[entry])
        .map_err(|finding| Problem::document(finding.rule, entry, Some(&finding.pointer)))?;
    // A reference to a file the tree does not have is an unresolved
    // reference, reported where it is written. The package limits are
    // enforced before each further read, so a wide reference graph stops
    // at the bound instead of being read whole first.
    let within_limits = |files: &BTreeMap<String, Vec<u8>>| -> Result<()> {
        if files.len() >= MAX_FILES {
            return Err(Problem::package("package-limit", "files"));
        }
        if files.values().map(Vec::len).sum::<usize>() > MAX_PACKAGE_BYTES {
            return Err(Problem::package("package-limit", "bytes"));
        }
        Ok(())
    };
    walk_references(entry, &mut documents, |target| {
        within_limits(&files)?;
        match reader.document(target) {
            Ok((bytes, parsed)) => {
                files.insert(target.to_owned(), bytes);
                Ok(Some(parsed))
            }
            Err(problem) if problem.is_rule("file-missing") => Ok(None),
            Err(problem) => Err(problem),
        }
    })?;
    if let Some(file) = input.license.and_then(|license| license.file) {
        if file == MANIFEST_FILE {
            return Err(Problem::package("license-file", file));
        }
        if !files.contains_key(file) {
            files.insert(file.to_owned(), reader.read(file, MAX_LICENSE_BYTES)?);
        }
    }
    if files.len() > MAX_FILES {
        return Err(Problem::package("package-limit", "files"));
    }
    if files.values().map(Vec::len).sum::<usize>() > MAX_PACKAGE_BYTES {
        return Err(Problem::package("package-limit", "bytes"));
    }
    let entries: Vec<FileEntry> = files
        .iter()
        .map(|(path, bytes)| FileEntry {
            path: path.clone(),
            digest: file_digest(bytes),
            bytes: bytes.len() as u64,
        })
        .collect();
    let license = input.license.map(|license| {
        let file = license.file.map(str::to_owned);
        let file_digest = file.as_ref().and_then(|file| {
            entries
                .iter()
                .find(|entry| &entry.path == file)
                .map(|entry| entry.digest.clone())
        });
        License {
            spdx: license.spdx.to_owned(),
            file,
            file_digest,
        }
    });
    let manifest = manifest::Manifest {
        schema_version: SCHEMA.into(),
        identity: IDENTITY.into(),
        format: Format {
            name: FORMAT_NAME.into(),
            dialect: facts.dialect.wire_str().to_owned(),
        },
        publisher: Publisher {
            id: input.publisher.to_owned(),
        },
        contract: Contract {
            id: input.contract_id.to_owned(),
            version: version.to_string(),
        },
        document: Document {
            info_version: documents[entry]["info"]["version"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        },
        entry: entry.to_owned(),
        license,
        provenance: Provenance {
            generator: GENERATOR_ID.into(),
            generator_version: GENERATOR_VERSION.into(),
            projection: projection(&documents[entry]),
        },
        files: entries,
        package_digest: String::new(),
    };
    let mut manifest = manifest;
    manifest.package_digest = manifest.computed_digest();
    // A built package is one `verify` admits: the published shape is
    // checked here too, so a document whose provenance block or
    // `info.version` does not fit it is refused instead of packaged.
    manifest::Manifest::from_value(&manifest.to_value())
        .map_err(|rule| Problem::package(rule, ""))?;
    Ok(Package { manifest, files })
}

/// Verify one package directory offline: the manifest's closed shape and
/// digest, every listed file's bytes, and that the entry document still
/// opens — structure accepted, every reference resolving inside the
/// package. Returns the manifest and the number of verified files.
pub fn verify(root: &Path) -> Result<Json> {
    let reader = Reader::open(root)?;
    let bytes = reader.read(MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
    let value = document::parse_json(&bytes)
        .map_err(|error| Problem::package("manifest-closed-shape", &document_rule(&error)))?;
    let manifest = verify_manifest(&value)?;
    let mut listed: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in &manifest.files {
        let bytes = reader.read(&entry.path, MAX_FILE_BYTES)?;
        if bytes.len() as u64 != entry.bytes || file_digest(&bytes) != entry.digest {
            return Err(Problem::package("file-digest-mismatch", &entry.path));
        }
        listed.insert(entry.path.clone(), bytes);
    }
    // Only the documents the entry reaches are parsed: a license text
    // rides as bytes and never meets the YAML frontend.
    let entry = manifest.entry.clone();
    let mut documents = BTreeMap::from([(entry.clone(), parse(&entry, &listed[&entry])?)]);
    structure::check_entry(&documents[&entry])
        .map_err(|finding| Problem::document(finding.rule, &entry, Some(&finding.pointer)))?;
    walk_references(&entry, &mut documents, |target| {
        listed
            .get(target)
            .map(|bytes| parse(target, bytes))
            .transpose()
    })?;
    Ok(json!({"manifest": manifest.to_value(), "verifiedFiles": listed.len()}))
}

/// Follow every reference from `start` breadth-first. `documents` holds
/// the parsed documents met so far; `load` supplies a target document
/// not met yet, or `None` when the package has no such file — the walk
/// then reports the reference as unresolved where it is written. The
/// visited set makes cycles terminate instead of loop.
fn walk_references(
    start: &str,
    documents: &mut BTreeMap<String, Json>,
    mut load: impl FnMut(&str) -> Result<Option<Json>>,
) -> Result<()> {
    let mut queue = VecDeque::from([start.to_owned()]);
    while let Some(path) = queue.pop_front() {
        let document = documents[&path].clone();
        let directory = directory_of(&path);
        for site in refs::collect(&document) {
            let unresolved =
                |pointer: &str| Problem::document("ref-unresolved", &path, Some(pointer));
            match refs::classify(&site.target)
                .map_err(|rule| Problem::document(rule, &path, Some(&site.pointer)))?
            {
                refs::Reference::Local { fragment } => {
                    if !refs::fragment_exists(&document, &fragment) {
                        return Err(unresolved(&site.pointer));
                    }
                }
                refs::Reference::File {
                    path: target,
                    fragment,
                } => {
                    let target = refs::resolve(directory, &target)
                        .map_err(|rule| Problem::document(rule, &path, Some(&site.pointer)))?;
                    if !documents.contains_key(&target) {
                        let Some(parsed) = load(&target)? else {
                            return Err(unresolved(&site.pointer));
                        };
                        documents.insert(target.clone(), parsed);
                        queue.push_back(target.clone());
                    }
                    if !refs::fragment_exists(&documents[&target], &fragment) {
                        return Err(unresolved(&site.pointer));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Validate one manifest value as a package pin: the closed shape and
/// the recomputed package digest, without the package's files.
pub fn verify_manifest(value: &Json) -> Result<manifest::Manifest> {
    let manifest =
        manifest::Manifest::from_value(value).map_err(|rule| Problem::package(rule, ""))?;
    if manifest::digest_of(value) != manifest.package_digest {
        return Err(Problem::package("package-digest-mismatch", ""));
    }
    Ok(manifest)
}

/// The digest references a rendered document records under
/// `x-lekalo-provenance`, when the entry is a projection (issue #46).
fn projection(entry: &Json) -> Option<Json> {
    let provenance = entry.get("x-lekalo-provenance")?.as_object()?;
    let mut kept = serde_json::Map::new();
    for key in manifest::PROJECTION_KEYS {
        if let Some(value) = provenance.get(key) {
            kept.insert(key.to_owned(), value.clone());
        }
    }
    let value = Json::Object(kept);
    serde_json::to_string(&value)
        .is_ok_and(|text| text.len() <= MAX_PROJECTION_BYTES)
        .then_some(value)
}

/// The publisher and contract identifier grammar: 1–48 bytes of
/// `[A-Za-z0-9._-]`, the workspace export-name grammar.
pub fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 48
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

/// A strict SemVer publication version.
pub fn is_version(text: &str) -> bool {
    semver::Version::parse(text).is_ok()
}

/// An SPDX license identifier: 1–64 bytes of `[A-Za-z0-9.+-]`, the grammar
/// of the published manifest and workspace shapes.
pub fn is_spdx(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".+-".contains(&byte))
}

/// `sha256:` followed by 64 lowercase hex digits.
pub fn is_sha256(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn file_digest(bytes: &[u8]) -> String {
    format!("sha256:{}", crate::digest::sha256_hex(bytes))
}

fn directory_of(path: &str) -> &str {
    path.rsplit_once('/')
        .map(|(directory, _)| directory)
        .unwrap_or("")
}

/// The stable rule of one parse failure.
fn document_rule(error: &document::ParseError) -> String {
    use document::ParseError;
    match error {
        ParseError::Empty => "document-empty".to_owned(),
        ParseError::Syntax(detail) => format!("document-syntax:{detail}"),
        ParseError::DuplicateKey(key) => format!("document-duplicate-key:{key}"),
        ParseError::Unsupported(detail) => format!("document-unsupported:{detail}"),
        ParseError::Limit(detail) => format!("document-limit:{detail}"),
    }
}

/// Normalize one file's bytes: UTF-8 text without a BOM or NUL, every
/// line ending LF. The digest is taken over these bytes at build *and* at
/// verify, so a CRLF re-encoding in transit never changes a digest.
fn normalize(bytes: &[u8], path: &str) -> Result<Vec<u8>> {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) || bytes.contains(&0) {
        return Err(Problem::document("document-encoding", path, None));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Problem::document("document-encoding", path, None))?;
    if !text.contains('\r') {
        return Ok(bytes.to_vec());
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n").into_bytes())
}

fn parse(path: &str, bytes: &[u8]) -> Result<Json> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Problem::document("document-encoding", path, None))?;
    let trimmed = text.trim_start();
    let parsed = if trimmed.starts_with('{') || trimmed.starts_with('[') {
        document::parse_json(bytes)
    } else {
        document::parse_yaml(text)
    };
    parsed.map_err(|error| Problem::document(&document_rule(&error), path, None))
}

/// Confined reads under the package root: regular files only, reached
/// through the portable path grammar, no links, no special files.
struct Reader {
    fs: Fs,
}

impl Reader {
    fn open(root: &Path) -> Result<Self> {
        Fs::open(root)
            .map(|fs| Self { fs })
            .map_err(|_| Problem::package("root-unreadable", ""))
    }

    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>> {
        if crate::project_fs::path_violation(path).is_some() {
            return Err(Problem::package("path-denied", path));
        }
        let (directory, name) = path.rsplit_once('/').unwrap_or(("", path));
        match self.fs.entry_type(directory, name) {
            Ok(EntryType::File) => {}
            Ok(EntryType::Directory) => return Err(Problem::package("file-type", path)),
            Ok(EntryType::Symlink | EntryType::Special) => {
                return Err(Problem::package("file-unreadable", path));
            }
            Err(FsErrorKind::NotFound) => return Err(Problem::package("file-missing", path)),
            Err(_) => return Err(Problem::package("file-unreadable", path)),
        }
        let bytes = self
            .fs
            .read_file_opt(directory, name, max)
            .map_err(|kind| match kind {
                FsErrorKind::Limit { .. } => Problem::package("file-bytes", path),
                FsErrorKind::NotFound => Problem::package("file-missing", path),
                FsErrorKind::Io => Problem::package("file-unreadable", path),
            })?
            .ok_or_else(|| Problem::package("file-missing", path))?;
        normalize(&bytes, path)
    }

    /// Read and parse one document of the package.
    fn document(&self, path: &str) -> Result<(Vec<u8>, Json)> {
        if !is_document(path) {
            return Err(Problem::package("file-type", path));
        }
        let bytes = self.read(path, MAX_FILE_BYTES)?;
        let parsed = parse(path, &bytes)?;
        Ok((bytes, parsed))
    }
}

fn is_document(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    extension.is_some_and(|extension| DOCUMENT_EXTENSIONS.contains(&extension))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const ENTRY: &str = "openapi: 3.1.0\ninfo:\n  title: Weather\n  version: \"2.3.1\"\npaths:\n  /weather:\n    get:\n      operationId: weather\n      responses:\n        '200':\n          description: ok\n          content:\n            application/json:\n              schema: {$ref: 'schemas/order.yaml#Order'}\n";
    const ORDER: &str = "components:\n  schemas:\n    Order:\n      $anchor: Order\n      type: object\n      properties:\n        customer: {$ref: 'user.yaml#User'}\n";
    const USER: &str = "components:\n  schemas:\n    User:\n      $anchor: User\n      type: object\n      properties:\n        id: {type: string}\n";

    fn fixture(root: &Path) {
        fs::create_dir_all(root.join("schemas")).unwrap();
        fs::write(root.join("openapi.yaml"), ENTRY).unwrap();
        fs::write(root.join("schemas/order.yaml"), ORDER).unwrap();
        fs::write(root.join("schemas/user.yaml"), USER).unwrap();
        fs::write(root.join("license.txt"), "MIT License\n").unwrap();
        // Neighbours the package must never pick up.
        fs::write(root.join("schemas/unused.yaml"), "orphan: true\n").unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        fs::write(root.join("node_modules/index.js"), "console.log(1)\n").unwrap();
    }

    fn input<'a>(root: &'a Path) -> Input<'a> {
        Input {
            root,
            entry: "openapi.yaml",
            publisher: "example",
            contract_id: "weather-api",
            version: "1.2.0",
            license: Some(LicenseRequest {
                spdx: "MIT",
                file: Some("license.txt"),
            }),
        }
    }

    fn write(root: &Path, path: &str, text: &str) {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }

    fn build_rule(root: &Path, entry: &str) -> String {
        match build(&Input {
            entry,
            ..input(root)
        }) {
            Ok(_) => panic!("expected a refusal for {entry}"),
            Err(problem) => problem.detail().to_owned(),
        }
    }

    #[test]
    fn the_same_fixture_in_different_roots_gives_one_digest() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        fixture(first.path());
        fixture(second.path());
        let a = build(&input(first.path())).expect("builds");
        let b = build(&input(second.path())).expect("builds");
        assert_eq!(a.digest(), b.digest());
        let text = serde_json::to_string(&a.manifest_value()).unwrap();
        assert!(!text.contains(first.path().to_str().unwrap()));
        let value = a.manifest_value();
        let mut keys: Vec<&str> = value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        // No timestamp, path or host fact has a member to live in.
        assert_eq!(
            keys,
            vec![
                "contract",
                "document",
                "entry",
                "files",
                "format",
                "identity",
                "license",
                "packageDigest",
                "provenance",
                "publisher",
                "schemaVersion"
            ]
        );
        assert_eq!(
            a.files.keys().collect::<Vec<_>>(),
            vec![
                "license.txt",
                "openapi.yaml",
                "schemas/order.yaml",
                "schemas/user.yaml"
            ]
        );
        assert_eq!(a.manifest.document.info_version, "2.3.1");
        assert_eq!(a.manifest.contract.version, "1.2.0");
        assert_eq!(a.manifest.files.len(), 4);
    }

    #[test]
    fn line_endings_and_a_nested_change_move_the_digest_only_for_content() {
        let lf = tempfile::tempdir().unwrap();
        let crlf = tempfile::tempdir().unwrap();
        fixture(lf.path());
        fixture(crlf.path());
        for path in ["openapi.yaml", "schemas/order.yaml", "schemas/user.yaml"] {
            let text = fs::read_to_string(lf.path().join(path)).unwrap();
            write(crlf.path(), path, &text.replace('\n', "\r\n"));
        }
        let a = build(&input(lf.path())).expect("builds");
        let b = build(&input(crlf.path())).expect("builds");
        assert_eq!(
            a.digest(),
            b.digest(),
            "CRLF and LF sources are one package"
        );
        assert!(!b.files["openapi.yaml"].contains(&b'\r'));
        write(
            lf.path(),
            "schemas/user.yaml",
            &USER.replace("type: object", "type: string"),
        );
        let c = build(&input(lf.path())).expect("builds");
        assert_ne!(
            c.digest(),
            a.digest(),
            "a nested schema change changes the digest"
        );
    }

    #[test]
    fn every_refusal_names_a_distinct_reason() {
        let cases: Vec<(&str, String)> = vec![
            (
                "ref-unresolved",
                ENTRY.replace("'schemas/order.yaml#Order'", "'schemas/order.yaml#Missing'"),
            ),
            (
                "ref-unresolved",
                ENTRY.replace("'schemas/order.yaml#Order'", "'schemas/absent.yaml'"),
            ),
            (
                "ref-not-local",
                ENTRY.replace(
                    "'schemas/order.yaml#Order'",
                    "'https://cdn.example.com/order.yaml'",
                ),
            ),
            (
                "ref-outside-root",
                ENTRY.replace(
                    "'schemas/order.yaml#Order'",
                    "'../outside/order.yaml#Order'",
                ),
            ),
            (
                "format-unsupported",
                ENTRY.replace("openapi: 3.1.0", "openapi: 3.1.1"),
            ),
            (
                "structure-path-item-key",
                ENTRY.replace("    get:\n", "    responses: {}\n    get:\n"),
            ),
            (
                "document-duplicate-key",
                format!("{ENTRY}info: {{title: again, version: '1'}}\n"),
            ),
            ("document-unsupported", "openapi: !!str 3.1.0\n".to_owned()),
            ("document-encoding", "\u{FEFF}openapi: 3.1.0\n".to_owned()),
        ];
        for (expected, text) in cases {
            let root = tempfile::tempdir().unwrap();
            fixture(root.path());
            write(root.path(), "openapi.yaml", &text);
            let detail = build_rule(root.path(), "openapi.yaml");
            assert!(
                detail.starts_with(&format!("contract-package.{expected}:")),
                "{expected}: {detail}"
            );
            assert!(
                detail.contains(":file:openapi.yaml"),
                "{expected}: {detail}"
            );
        }
    }

    #[test]
    fn package_rules_cover_paths_types_and_limits() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        assert_eq!(
            build_rule(root.path(), "Schemas/User.yaml"),
            "contract-package.path-denied:Schemas/User.yaml"
        );
        assert_eq!(
            build_rule(root.path(), "node_modules/index.js"),
            "contract-package.file-type:node_modules/index.js"
        );
        assert_eq!(
            build_rule(root.path(), "schemas"),
            "contract-package.file-type:schemas"
        );
        assert_eq!(
            build_rule(root.path(), "absent.yaml"),
            "contract-package.file-missing:absent.yaml"
        );
        fs::write(root.path().join("binary.yaml"), b"a: \0\0").unwrap();
        assert_eq!(
            build_rule(root.path(), "binary.yaml"),
            "contract-package.document-encoding:file:binary.yaml"
        );
        let mut bad = input(root.path());
        bad.version = "1.2";
        assert_eq!(
            build(&bad).expect_err("refuses").detail(),
            "contract-package.version:1.2"
        );
        let mut bad = input(root.path());
        bad.publisher = "bad id";
        assert_eq!(
            build(&bad).expect_err("refuses").detail(),
            "contract-package.identifier:bad id"
        );
    }

    #[test]
    fn a_wide_reference_graph_stops_at_the_file_bound() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("d")).unwrap();
        let mut entry = String::from(
            "openapi: 3.1.0\ninfo: {title: Wide, version: \"1\"}\npaths: {}\ncomponents:\n  schemas:\n",
        );
        for index in 0..300 {
            entry.push_str(&format!("    s{index}: {{$ref: 'd/d{index}.yaml#X'}}\n"));
            write(
                &root.path().join("d"),
                &format!("d{index}.yaml"),
                "definitions:\n  X: {type: string}\n",
            );
        }
        write(root.path(), "openapi.yaml", &entry);
        assert_eq!(
            build_rule(root.path(), "openapi.yaml"),
            "contract-package.package-limit:files"
        );
    }

    #[test]
    fn a_document_outside_the_published_shape_is_not_packaged() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let long = ENTRY.replace(
            "version: \"2.3.1\"",
            &format!("version: \"{}\"", "9".repeat(65)),
        );
        write(root.path(), "openapi.yaml", &long);
        assert_eq!(
            build_rule(root.path(), "openapi.yaml"),
            "contract-package.manifest-closed-shape"
        );
        write(
            root.path(),
            "openapi.yaml",
            &format!("{ENTRY}x-lekalo-provenance:\n  modelRef: sha256:aaaa\n"),
        );
        assert_eq!(
            build_rule(root.path(), "openapi.yaml"),
            "contract-package.manifest-provenance"
        );
    }

    #[test]
    fn uppercase_targets_and_escaping_refs_are_document_refusals() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        write(root.path(), "schemas/user.yaml", USER);
        // A reference spelled with a different case names a path the
        // portable grammar refuses.
        write(
            root.path(),
            "openapi.yaml",
            &ENTRY.replace("'schemas/order.yaml#Order'", "'schemas/User.yaml#User'"),
        );
        assert_eq!(
            build_rule(root.path(), "openapi.yaml"),
            "contract-package.path-denied:schemas/User.yaml"
        );
    }

    #[test]
    fn a_reference_climbing_out_of_the_root_is_refused() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let entry = ENTRY.replace(
            "'schemas/order.yaml#Order'",
            "'../../../../../../../../tmp/secret.yaml'",
        );
        write(root.path(), "openapi.yaml", &entry);
        let detail = build_rule(root.path(), "openapi.yaml");
        assert!(
            detail.starts_with("contract-package.ref-outside-root:file:openapi.yaml"),
            "{detail}"
        );
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn a_symlinked_dependency_is_unreadable() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("real.yaml"), USER).unwrap();
        let link = root.path().join("schemas/link.yaml");
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.path().join("real.yaml"), &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(other.path().join("real.yaml"), &link).expect("symlink");
        write(
            root.path(),
            "schemas/order.yaml",
            &ORDER.replace("'user.yaml#User'", "'link.yaml#User'"),
        );
        assert_eq!(
            build_rule(root.path(), "openapi.yaml"),
            "contract-package.file-unreadable:schemas/link.yaml"
        );
    }

    #[test]
    fn written_packages_contain_exactly_the_list_and_verify_offline() {
        let source = tempfile::tempdir().unwrap();
        fixture(source.path());
        let package = build(&input(source.path())).expect("builds");
        let out = tempfile::tempdir().unwrap();
        let directory = out.path().join("weather-api-1.2.0");
        package.write_to(&directory).expect("writes");
        let mut listed: Vec<PathBuf> = fs::read_dir(&directory)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        listed.sort();
        assert_eq!(
            listed
                .iter()
                .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
                .collect::<Vec<_>>(),
            vec!["license.txt", "manifest.json", "openapi.yaml", "schemas"]
        );
        // The source tree goes away; the package stands on its own.
        drop(fs::remove_dir_all(source.path()));
        let report = verify(&directory).expect("verifies offline");
        assert_eq!(report["verifiedFiles"], 4);
        assert_eq!(report["manifest"]["packageDigest"], package.digest());
        assert_eq!(
            package.write_to(&directory).expect_err("refuses").detail(),
            "contract-package.output-not-empty"
        );
    }

    #[test]
    fn a_substituted_file_or_edited_manifest_is_caught() {
        let source = tempfile::tempdir().unwrap();
        fixture(source.path());
        let package = build(&input(source.path())).expect("builds");
        let out = tempfile::tempdir().unwrap();
        let directory = out.path().join("pkg");
        package.write_to(&directory).expect("writes");
        fs::write(
            directory.join("schemas/user.yaml"),
            USER.replace("type: object", "type: string"),
        )
        .unwrap();
        assert_eq!(
            verify(&directory).expect_err("refuses").detail(),
            "contract-package.file-digest-mismatch:schemas/user.yaml"
        );
        let edited = serde_json::to_string_pretty(&json!({
            "schemaVersion": "lekalo/contract-package/v1.3.9", "identity": "dev.lekalo.contract-package@1.3.9",
            "format": {"name": "openapi", "dialect": "3.1.0"}, "publisher": {"id": "example"},
            "contract": {"id": "weather-api", "version": "9.9.9"}, "document": {"infoVersion": "2.3.1"},
            "entry": "openapi.yaml",
            "provenance": {"generator": "lekalo-core/contract-package", "generatorVersion": "1.3.9"},
            "files": package.manifest_value()["files"], "packageDigest": package.digest()
        })).unwrap();
        fs::write(directory.join("manifest.json"), edited).unwrap();
        assert_eq!(
            verify(&directory).expect_err("refuses").detail(),
            "contract-package.package-digest-mismatch"
        );
        fs::write(directory.join("manifest.json"), "{\"unexpected\": true}\n").unwrap();
        assert_eq!(
            verify(&directory).expect_err("refuses").detail(),
            "contract-package.manifest-closed-shape"
        );
    }

    #[test]
    fn cyclic_references_terminate_and_both_dialects_build() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        write(
            root.path(),
            "schemas/user.yaml",
            "components:\n  schemas:\n    User:\n      $anchor: User\n      properties:\n        orders:\n          type: array\n          items: {$ref: 'order.yaml#Order'}\n",
        );
        let package = build(&input(root.path())).expect("cycles are legal");
        assert_eq!(package.files.len(), 4);
        write(
            root.path(),
            "openapi.yaml",
            &ENTRY.replace("openapi: 3.1.0", "openapi: 3.0.0"),
        );
        assert_eq!(
            build(&input(root.path()))
                .expect("3.0 builds")
                .manifest
                .format
                .dialect,
            "3.0.0"
        );
    }

    #[test]
    fn a_projection_records_only_digest_references() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        write(
            root.path(),
            "openapi.yaml",
            &format!(
                "{ENTRY}x-lekalo-provenance:\n  modelRef: {{modelVersion: '1.3.9', digest: 'sha256:aaaa'}}\n  irRef: {{identity: 'dev.lekalo.ir@1.3.9', digest: 'sha256:bbbb'}}\n  transportRef: {{schemaVersion: 'lekalo/transport-http/v1.3.6', digest: 'sha256:cccc'}}\n  generator: {{id: 'lekalo-core/openapi', version: '0.4.0'}}\n  localPath: /home/someone/project/lekalo/transport.yaml\n"
            ),
        );
        let package = build(&input(root.path())).expect("builds");
        let projection = package
            .manifest
            .provenance
            .projection
            .as_ref()
            .expect("projection");
        assert_eq!(projection["modelRef"]["digest"], "sha256:aaaa");
        assert!(projection.get("localPath").is_none());
        let text = serde_json::to_string(&package.manifest_value()).unwrap();
        assert!(!text.contains("/home/"), "{text}");
    }

    #[test]
    fn the_committed_fixture_builds_its_published_manifest() {
        // The wire vector and the documented digest are the builder's own
        // output for the synthetic service tree committed beside them.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/contract-package/weather-api");
        let package = build(&input(root.as_path())).expect("builds");
        let published = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/contract-package/wire/valid/minimal.json");
        let published: Json = serde_json::from_slice(&fs::read(published).unwrap()).unwrap();
        assert_eq!(package.manifest_value(), published);
        assert_eq!(
            package.digest(),
            "sha256:db00f6c66989b289611572953b77d440dda1ba1b5d78b8e0a45fdca36f742651"
        );
        // The multi-line license text is carried as bytes and never
        // parsed as a document when the written package is verified.
        let out = tempfile::tempdir().unwrap();
        let directory = out.path().join("weather-api");
        package.write_to(&directory).expect("writes");
        let report = verify(&directory).expect("verifies");
        assert_eq!(report["verifiedFiles"], 4);
    }

    #[test]
    fn json_entry_documents_build_too() {
        let root = tempfile::tempdir().unwrap();
        fixture(root.path());
        let document = parse("openapi.yaml", ENTRY.as_bytes()).expect("parses");
        write(
            root.path(),
            "openapi.json",
            &serde_json::to_string_pretty(&document).unwrap(),
        );
        let mut input = input(root.path());
        input.entry = "openapi.json";
        let package = build(&input).expect("builds");
        assert_eq!(package.manifest.entry, "openapi.json");
        assert_eq!(package.files.len(), 4);
    }
}
