use lekalo_contract_gates::{repository, Contracts, Result, SchemaResource};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const MANIFEST: &str = "scripts/model-fixture-manifest.json";
const VERSION: &str = "0.2.16";
const SCHEMA: &str = "contracts/model.schema.v0.2.16.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Manifest {
    pub documents: BTreeMap<String, String>,
    pub fixture_sets: Vec<FixtureSet>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct FixtureSet {
    version: String,
    schema: String,
    pub fixtures: String,
    pub schema_invalid: Vec<String>,
    schema_valid: Vec<String>,
}

impl Manifest {
    pub(super) fn read(bytes: &[u8]) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes)?;
        let mut seen = BTreeSet::new();
        if manifest.fixture_sets.is_empty()
            || manifest.documents.is_empty()
            || !manifest.fixture_sets.iter().all(|set| {
                set.version == VERSION
                    && set.schema == SCHEMA
                    && !set.fixtures.is_empty()
                    && seen.insert(&set.fixtures)
            })
        {
            return Err("invalid Model fixture manifest".into());
        }
        Ok(manifest)
    }
}

impl FixtureSet {
    pub(super) fn check(&self, directories: &[String]) -> Result<()> {
        let partition = |names: &[String], name: &str| {
            if names.is_empty() || names.iter().any(String::is_empty) {
                return Err(format!(
                    "{name} must be a non-empty array of non-empty strings"
                ));
            }
            if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
                return Err(format!("{name} must not repeat a fixture name"));
            }
            if names.windows(2).any(|pair| pair[0] > pair[1]) {
                return Err(format!("{name} must be listed in sorted order"));
            }
            Ok(())
        };
        partition(&self.schema_invalid, "schemaInvalid")?;
        partition(&self.schema_valid, "schemaValid")?;
        let invalid: BTreeSet<_> = self.schema_invalid.iter().collect();
        let valid: BTreeSet<_> = self.schema_valid.iter().collect();
        if !invalid.is_disjoint(&valid) {
            return Err("partitions must be disjoint".into());
        }
        let expected = invalid.union(&valid).copied().collect::<BTreeSet<_>>();
        let observed = directories.iter().collect::<BTreeSet<_>>();
        if expected != observed {
            let missing: Vec<_> = observed.difference(&expected).copied().collect();
            let extra: Vec<_> = expected.difference(&observed).copied().collect();
            return Err(format!("{} fixture manifest mismatch, missing entries {missing:?}, unknown entries {extra:?}", self.fixtures).into());
        }
        Ok(())
    }
}

pub(super) fn fixtures(path: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in path.read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            names.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| "non-UTF-8 Model fixture directory")?,
            );
        }
    }
    names.sort_unstable();
    Ok(names)
}

pub(super) fn documents(
    folder: &Path,
    definitions: &BTreeMap<String, String>,
) -> Result<Vec<PathBuf>> {
    fn walk(
        folder: &Path,
        definitions: &BTreeMap<String, String>,
        documents: &mut Vec<PathBuf>,
    ) -> Result<()> {
        let mut entries = folder.read_dir()?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), definitions, documents)?;
            } else if entry
                .file_name()
                .to_str()
                .is_some_and(|name| definitions.contains_key(name))
            {
                documents.push(entry.path());
            }
        }
        Ok(())
    }
    let mut paths = Vec::new();
    walk(&folder.join("lekalo"), definitions, &mut paths)?;
    Ok(paths)
}

pub(super) fn schemas(documents: &BTreeMap<String, String>) -> Result<Contracts> {
    let resource = SchemaResource::read(repository(), "model", "model.schema.v0.2.16.json", None)?;
    let references: Vec<_> = documents
        .iter()
        .map(|(filename, definition)| (filename, format!("#/$defs/{definition}")))
        .collect();
    let mut resources: Vec<_> = references
        .iter()
        .map(|(filename, fragment)| SchemaResource {
            name: filename,
            uri: resource.uri.clone(),
            fragment,
            document: resource.document.clone(),
        })
        .collect();
    resources.push(resource);
    Contracts::compile(resources)
}

pub fn verify() -> Result<Value> {
    let manifest = Manifest::read(&fs::read(repository().join(MANIFEST))?)?;
    let schemas = schemas(&manifest.documents)?;
    let mut fixture_cases = 0;
    let mut document_cases = 0;
    let mut failures = Vec::new();
    for set in &manifest.fixture_sets {
        let root = repository().join(&set.fixtures);
        let directories = fixtures(&root)?;
        set.check(&directories)?;
        for name in directories {
            fixture_cases += 1;
            let mut invalid = false;
            for path in documents(&root.join(&name), &manifest.documents)? {
                document_cases += 1;
                let document = fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                if let Some(document) = document {
                    let filename = path.file_name().unwrap().to_str().unwrap();
                    let specialized = schemas.validate(filename, &document).is_ok();
                    let umbrella = schemas.validate("model", &document).is_ok();
                    invalid |= !specialized || !umbrella;
                } else {
                    invalid = true;
                }
            }
            let expected = set.schema_invalid.contains(&name);
            if invalid != expected {
                failures.push(json!({"case": format!("fixture:{}:{name}", set.version),
                    "expectedSchemaInvalid": expected, "actualSchemaInvalid": invalid}));
            }
        }
    }
    if !failures.is_empty() {
        return Err(
            json!({"ok": false, "validator": "boon", "failures": failures})
                .to_string()
                .into(),
        );
    }
    Ok(json!({
        "ok": true, "validator": "boon", "draft": "2020-12",
        "schemas": manifest.fixture_sets.len(), "fixtureCases": fixture_cases,
        "documentCases": document_cases,
    }))
}
