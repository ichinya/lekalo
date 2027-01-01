//! The typed manifest of a contract package (issue #365) and its digest.
//!
//! The manifest is the package's root of trust: it names the publisher,
//! the contract and its publication version, the format and dialect, the
//! entry document, and every packaged file with the SHA-256 of its
//! LF-normalized bytes. Three versions live side by side and never
//! substitute for one another: the package format (`schemaVersion`, the
//! product version of the implementing commit), the publication
//! (`contract.version`) and the document's own `info.version`, copied
//! into `document.infoVersion` for information only.

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use super::{is_identifier, is_sha256, is_spdx, is_version};
use crate::module_api::wire::{digest, write_canonical};
use crate::project_fs::path_violation;

/// The members `provenance.projection` admits: the closed key set of the
/// published shape, each an object.
pub(super) const PROJECTION_KEYS: [&str; 4] = ["modelRef", "irRef", "transportRef", "generator"];

/// The bounds of the published shape that the grammar checks below do not
/// already imply.
const MAX_PATH_BYTES: usize = 512;
const MAX_VERSION_BYTES: usize = 64;
const MAX_INFO_VERSION_BYTES: usize = 64;
const MAX_GENERATOR_VERSION_BYTES: usize = 32;

/// The closed manifest shape; every member is required unless optional.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    #[serde(rename = "schemaVersion")]
    pub schema_version: String,
    pub identity: String,
    pub format: Format,
    pub publisher: Publisher,
    pub contract: Contract,
    pub document: Document,
    pub entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<License>,
    pub provenance: Provenance,
    pub files: Vec<FileEntry>,
    #[serde(rename = "packageDigest")]
    pub package_digest: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Format {
    pub name: String,
    pub dialect: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publisher {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    pub id: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    /// The entry document's `info.version`, verbatim.
    #[serde(rename = "infoVersion")]
    pub info_version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct License {
    pub spdx: String,
    /// The packaged license text, when the publisher ships one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The digest of the packaged license text.
    #[serde(
        rename = "fileDigest",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub file_digest: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provenance {
    pub generator: String,
    #[serde(rename = "generatorVersion")]
    pub generator_version: String,
    /// The projection references of a rendered document (`x-lekalo-provenance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<Json>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Package-relative, `/`-separated, portable.
    pub path: String,
    /// `sha256:` over the LF-normalized bytes.
    pub digest: String,
    pub bytes: u64,
}

impl Manifest {
    /// Closed decode and validation of one manifest value. `Err(rule)`
    /// is the stable `contract-package.manifest-*` rule.
    pub fn from_value(value: &Json) -> Result<Self, &'static str> {
        let manifest: Manifest =
            serde_json::from_value(value.clone()).map_err(|_| "manifest-closed-shape")?;
        if manifest.schema_version != super::SCHEMA || manifest.identity != super::IDENTITY {
            return Err("manifest-identity");
        }
        if manifest.format.name != super::FORMAT_NAME
            || !super::DIALECTS.contains(&manifest.format.dialect.as_str())
        {
            return Err("manifest-dialect");
        }
        if manifest.provenance.generator != super::GENERATOR_ID
            || !is_generator_version(&manifest.provenance.generator_version)
            || manifest
                .provenance
                .projection
                .as_ref()
                .is_some_and(|projection| !is_projection(projection))
        {
            return Err("manifest-provenance");
        }
        if !is_identifier(&manifest.publisher.id) || !is_identifier(&manifest.contract.id) {
            return Err("manifest-identifier");
        }
        if !is_version(&manifest.contract.version)
            || manifest.contract.version.len() > MAX_VERSION_BYTES
        {
            return Err("manifest-version");
        }
        if manifest.document.info_version.len() > MAX_INFO_VERSION_BYTES {
            return Err("manifest-closed-shape");
        }
        if !is_sha256(&manifest.package_digest) {
            return Err("manifest-digest");
        }
        let paths: Vec<&str> = manifest
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        if manifest.files.is_empty()
            || manifest.files.len() > super::MAX_FILES
            || paths.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err("manifest-files");
        }
        for file in &manifest.files {
            if path_violation(&file.path).is_some()
                || file.path.len() > MAX_PATH_BYTES
                || file.path == super::MANIFEST_FILE
                || !is_sha256(&file.digest)
                || file.bytes > super::MAX_FILE_BYTES as u64
            {
                return Err("manifest-files");
            }
        }
        if manifest.files.iter().map(|file| file.bytes).sum::<u64>()
            > super::MAX_PACKAGE_BYTES as u64
        {
            return Err("package-limit");
        }
        if !paths.contains(&manifest.entry.as_str()) {
            return Err("manifest-entry");
        }
        if let Some(license) = &manifest.license {
            if !is_spdx(&license.spdx) {
                return Err("manifest-license");
            }
            match (&license.file, &license.file_digest) {
                (Some(file), Some(file_digest)) => {
                    let entry = manifest
                        .files
                        .iter()
                        .find(|entry| &entry.path == file)
                        .ok_or("manifest-license")?;
                    if entry.digest != *file_digest {
                        return Err("manifest-license");
                    }
                }
                (None, None) => {}
                _ => return Err("manifest-license"),
            }
        }
        Ok(manifest)
    }

    pub fn to_value(&self) -> Json {
        serde_json::to_value(self).expect("manifest serializes")
    }

    /// The package digest recomputed over this manifest.
    pub fn computed_digest(&self) -> String {
        digest_of(&self.to_value())
    }
}

/// The package digest of one manifest value: the canonical (byte-sorted,
/// compact) JSON with `packageDigest` emptied, under the package digest
/// domain. No path, timestamp or host fact enters it.
pub fn digest_of(value: &Json) -> String {
    let mut copy = value.clone();
    if let Some(object) = copy.as_object_mut() {
        object.insert("packageDigest".into(), Json::String(String::new()));
    }
    digest(super::DIGEST_DOMAIN, &write_canonical(&copy))
}

/// `provenance.generatorVersion` of the published shape.
fn is_generator_version(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_GENERATOR_VERSION_BYTES
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
}

/// `provenance.projection` of the published shape: an object holding only
/// digest references, each an object.
fn is_projection(value: &Json) -> bool {
    value.as_object().is_some_and(|object| {
        object
            .iter()
            .all(|(key, value)| PROJECTION_KEYS.contains(&key.as_str()) && value.is_object())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value() -> Json {
        serde_json::json!({
            "schemaVersion": "lekalo/contract-package/v1.3.9",
            "identity": "dev.lekalo.contract-package@1.3.9",
            "format": {"name": "openapi", "dialect": "3.1.0"},
            "publisher": {"id": "example"},
            "contract": {"id": "weather-api", "version": "1.2.0"},
            "document": {"infoVersion": "2.3.1"},
            "entry": "openapi.yaml",
            "provenance": {
                "generator": "lekalo-core/contract-package",
                "generatorVersion": "1.3.9"
            },
            "files": [
                {"path": "openapi.yaml", "digest": is_sha256_placeholder(), "bytes": 10},
                {"path": "schemas/user.yaml", "digest": is_sha256_placeholder(), "bytes": 5}
            ],
            "packageDigest": "sha256:0000000000000000000000000000000000000000000000000000000000000000"
        })
    }

    fn is_sha256_placeholder() -> String {
        "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()
    }

    #[test]
    fn the_closed_shape_admits_the_reference_manifest() {
        let manifest = Manifest::from_value(&value()).expect("valid");
        assert_eq!(manifest.files.len(), 2);
        assert_eq!(manifest.license, None);
    }

    type Mutation = fn(&mut Json);

    #[test]
    fn every_violation_names_its_rule() {
        let cases: Vec<(Mutation, &'static str)> = vec![
            (
                |v| v["extra"] = serde_json::json!(1),
                "manifest-closed-shape",
            ),
            (
                |v| v["identity"] = serde_json::json!("dev.lekalo.other@1.3.9"),
                "manifest-identity",
            ),
            (
                |v| v["format"]["dialect"] = serde_json::json!("3.1.1"),
                "manifest-dialect",
            ),
            (
                |v| v["format"]["name"] = serde_json::json!("asyncapi"),
                "manifest-dialect",
            ),
            (
                |v| v["provenance"]["generatorVersion"] = serde_json::json!(""),
                "manifest-provenance",
            ),
            (
                |v| v["provenance"]["generatorVersion"] = serde_json::json!("1 3 9"),
                "manifest-provenance",
            ),
            (
                |v| v["provenance"]["generatorVersion"] = serde_json::json!("1.3.9+build/x"),
                "manifest-provenance",
            ),
            (
                |v| v["provenance"]["generatorVersion"] = serde_json::json!("1".repeat(33)),
                "manifest-provenance",
            ),
            (
                |v| v["provenance"]["projection"] = serde_json::json!("rendered"),
                "manifest-provenance",
            ),
            (
                |v| {
                    v["provenance"]["projection"] =
                        serde_json::json!({"localPath": "/srv/model.yaml"})
                },
                "manifest-provenance",
            ),
            (
                |v| v["provenance"]["projection"] = serde_json::json!({"modelRef": "sha256:aaaa"}),
                "manifest-provenance",
            ),
            (
                |v| v["document"]["infoVersion"] = serde_json::json!("9".repeat(65)),
                "manifest-closed-shape",
            ),
            (
                |v| {
                    v["contract"]["version"] =
                        serde_json::json!(format!("1.2.3+{}", "b".repeat(64)))
                },
                "manifest-version",
            ),
            (
                |v| {
                    let long = vec!["a".repeat(64); 9].join("/");
                    v["files"][0]["path"] = serde_json::json!(long)
                },
                "manifest-files",
            ),
            (
                |v| {
                    let files = v["files"].as_array_mut().unwrap();
                    for index in 0..8 {
                        files.push(serde_json::json!({
                            "path": format!("z{index}.yaml"),
                            "digest": is_sha256_placeholder(),
                            "bytes": super::super::MAX_FILE_BYTES
                        }));
                    }
                },
                "package-limit",
            ),
            (
                |v| v["publisher"]["id"] = serde_json::json!("bad id"),
                "manifest-identifier",
            ),
            (
                |v| v["contract"]["version"] = serde_json::json!("1.2"),
                "manifest-version",
            ),
            (
                |v| v["packageDigest"] = serde_json::json!("sha1:abc"),
                "manifest-digest",
            ),
            (|v| v["files"] = serde_json::json!([]), "manifest-files"),
            (
                |v| v["files"][0]["path"] = serde_json::json!("Schemas/User.yaml"),
                "manifest-files",
            ),
            (
                |v| v["files"][0]["path"] = serde_json::json!("manifest.json"),
                "manifest-files",
            ),
            (
                |v| v["files"][0]["digest"] = serde_json::json!("sha256:short"),
                "manifest-files",
            ),
            (
                |v| v["files"][1]["path"] = serde_json::json!("a.yaml"),
                "manifest-files",
            ),
            (
                |v| v["entry"] = serde_json::json!("missing.yaml"),
                "manifest-entry",
            ),
            (
                |v| v["license"] = serde_json::json!({"spdx": "MIT", "file": "LICENSE"}),
                "manifest-license",
            ),
            (
                |v| v["license"] = serde_json::json!({"spdx": "MIT", "file": "openapi.yaml", "fileDigest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}),
                "manifest-license",
            ),
            (
                |v| v["license"] = serde_json::json!({"spdx": "MIT", "file": "LICENSE", "fileDigest": is_sha256_placeholder()}),
                "manifest-license",
            ),
        ];
        for (mutate, rule) in cases {
            let mut document = value();
            mutate(&mut document);
            assert_eq!(
                Manifest::from_value(&document).expect_err(rule),
                rule,
                "{document}"
            );
        }
    }

    #[test]
    fn the_published_projection_shape_is_admitted() {
        let mut document = value();
        document["provenance"]["projection"] = serde_json::json!({
            "modelRef": {"modelVersion": "1.3.9", "digest": "sha256:aaaa"},
            "irRef": {"identity": "dev.lekalo.ir@1.3.9", "digest": "sha256:bbbb"},
            "transportRef": {"schemaVersion": "lekalo/transport-http/v1", "digest": "sha256:cccc"},
            "generator": {"id": "lekalo-core/openapi", "version": "1.3.9"}
        });
        let manifest = Manifest::from_value(&document).expect("digest references");
        assert_eq!(
            manifest.provenance.projection,
            Some(document["provenance"]["projection"].clone())
        );
    }

    #[test]
    fn a_listed_license_file_binds_its_digest() {
        let mut document = value();
        let files = document["files"].as_array_mut().unwrap();
        files.insert(
            0,
            serde_json::json!({
                "path": "license.txt", "digest": is_sha256_placeholder(), "bytes": 20
            }),
        );
        document["license"] = serde_json::json!({
            "spdx": "MIT", "file": "license.txt", "fileDigest": is_sha256_placeholder()
        });
        match Manifest::from_value(&document) {
            Ok(_) => {}
            Err(rule) => panic!("{rule}: {document}"),
        }
    }

    #[test]
    fn the_digest_is_domain_separated_and_self_excluded() {
        let mut document = value();
        let first = digest_of(&document);
        document["packageDigest"] = serde_json::json!(
            "sha256:1111111111111111111111111111111111111111111111111111111111111111"
        );
        let second = digest_of(&document);
        assert_eq!(first, second, "the digest excludes itself");
        assert!(first.starts_with("sha256:"));
        assert_eq!(first.len(), "sha256:".len() + 64);
        document["contract"]["version"] = serde_json::json!("1.3.0");
        assert_ne!(
            digest_of(&document),
            first,
            "the publication version is covered"
        );
    }

    #[test]
    fn the_typed_manifest_round_trips_in_camel_case() {
        let manifest = Manifest::from_value(&value()).expect("valid");
        assert_eq!(manifest.to_value(), value());
    }
}
