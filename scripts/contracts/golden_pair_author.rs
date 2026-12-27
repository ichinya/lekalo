use crate::golden_catalog::{REGISTRY_ID, SCHEMA};
use lekalo_contract_gates::{snapshot_files, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const RECIPES: &str = "scripts/contracts/golden_pair_recipes.json";
const PAIRS: &str = "tests/fixtures/suite/v1/diagnostics";
const MODEL: &str = "0.2.16";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Pair {
    rule: String,
    slug: String,
    #[serde(default)]
    advisory: bool,
    trigger: Map<String, Value>,
    non_trigger: Map<String, Value>,
}

type ProjectFiles = BTreeMap<PathBuf, Vec<u8>>;

fn lexico(token: &str, extra: &[u8]) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || extra.contains(&byte))
}

fn data(files: &mut ProjectFiles, path: PathBuf, value: &Value) -> Result<()> {
    files.insert(
        path,
        (serde_json::to_string_pretty(value)? + "\n").into_bytes(),
    );
    Ok(())
}

fn model(files: &mut ProjectFiles, path: PathBuf, definitions: &Value) -> Result<()> {
    data(
        files,
        path,
        &json!({"schema_version": MODEL, "definitions": definitions}),
    )
}

fn project(files: &mut ProjectFiles, polarity: &str, docs: &Map<String, Value>) -> Result<()> {
    let home = Path::new(polarity).join("lekalo");
    model(
        files,
        home.join("project.yaml"),
        &json!([{
            "id": "planner", "kind": "project", "version": 1, "description": "Suite v1 diagnostic pair",
        }]),
    )?;
    let modules = home.join("modules");
    let mut names = BTreeSet::new();
    for (relative, definitions) in docs {
        let (module, filename) = relative
            .split_once('/')
            .ok_or("pair document needs a module and filename")?;
        if !lexico(module, b"_-")
            || !lexico(filename, b"._-")
            || !filename.ends_with(".yaml")
            || filename == "module.yaml"
        {
            return Err(format!("invalid diagnostic pair document path: {relative}").into());
        }
        let definitions_array = definitions
            .as_array()
            .ok_or("pair definitions must be an array")?;
        names.insert(module);
        if !definitions_array.is_empty() {
            model(files, modules.join(module).join(filename), definitions)?;
        }
    }
    for &name in &names {
        let mut declaration = json!({"id": name, "kind": "module", "version": 1});
        if names.len() > 1 && name == "planner" {
            declaration["imports"] = json!(["audit"]);
        }
        model(
            files,
            modules.join(name).join("module.yaml"),
            &json!([declaration]),
        )?;
    }
    Ok(())
}

impl Pair {
    fn output(&self) -> Result<ProjectFiles> {
        let mut files = ProjectFiles::new();
        project(&mut files, "trigger", &self.trigger)?;
        project(&mut files, "non-trigger", &self.non_trigger)?;
        data(
            &mut files,
            "expect.json".into(),
            &json!({
                "rule": self.rule, "pair": format!("{}.pair", self.slug),
            }),
        )?;
        data(
            &mut files,
            "fixture.json".into(),
            &json!({
                "fixtureSchema": SCHEMA, "caseId": format!("diagnostic.{}.pair", self.slug),
                "revision": 1, "class": "diagnostic-pair", "origin": "synthetic", "issue": "90",
                "purpose": format!("F06 paired witness for {}: trigger names the rule, non-trigger validates clean.", self.rule),
                "runner": "cli-validate",
                "contractPins": [
                    {"identity": format!("dev.lekalo.model@{MODEL}"), "role": "model contract"},
                    {"identity": REGISTRY_ID, "role": "diagnostics registry"},
                ],
                "inputs": [
                    {"role": "project", "path": format!("{PAIRS}/{}/trigger", self.slug)},
                    {"role": "project", "path": format!("{PAIRS}/{}/non-trigger", self.slug)},
                ],
                "expectation": {
                    "status": if self.advisory { "valid" } else { "invalid" }, "exit": i32::from(!self.advisory),
                    "reasonCodes": [self.rule], "witnessRule": self.rule, "witnessPolarity": "trigger",
                },
                "timeoutMs": 60000,
                "determinism": {
                    "clockPolicy": "not-applicable-read-only", "idPolicy": "not-applicable-read-only", "locale": "C",
                    "newlineMode": "lf-only", "pathMode": "logical-repository-relative",
                },
                "limits": {"maxOutputBytes": 65536, "maxFiles": 32},
                "updateRecipe": "update-golden-case",
            }),
        )?;
        Ok(files)
    }
}

fn install(parent: &Path, path: &Path, files: ProjectFiles, replace: bool) -> Result<()> {
    let staging = tempfile::Builder::new()
        .prefix(".diagnostic-pair-")
        .tempdir_in(parent)?;
    let next = staging.path().join("next");
    fs::create_dir(&next)?;
    for (file, bytes) in files {
        let target = next.join(file);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(target, bytes)?;
    }
    let previous = staging.path().join("previous");
    if replace {
        fs::rename(path, &previous)?;
    }
    if let Err(failure) = fs::rename(&next, path) {
        if replace {
            if let Err(restore) = fs::rename(&previous, path) {
                let retained = staging.keep().join("previous");
                return Err(format!(
                    "diagnostic pair update failed: {failure}. Restore failed: {restore}. Previous files at {}",
                    retained.display()
                ).into());
            }
        }
        return Err(failure.into());
    }
    Ok(())
}

pub(super) fn generate(root: &Path, check: bool, force: bool) -> Result<Value> {
    let recipes: Vec<Pair> = serde_json::from_slice(&fs::read(root.join(RECIPES))?)?;
    let mut slugs = BTreeSet::new();
    let mut rules = BTreeSet::new();
    let mut plan = Vec::new();
    for pair in recipes {
        if !lexico(&pair.slug, b"-")
            || !lexico(&pair.rule, b".-")
            || !slugs.insert(pair.slug.clone())
            || !rules.insert(pair.rule.clone())
        {
            return Err(format!("invalid or repeated diagnostic pair: {}", pair.slug).into());
        }
        let files = pair.output()?;
        plan.push((pair.slug, files));
    }

    let parent = root.join(PAIRS);
    if !check {
        fs::create_dir_all(&parent)?;
    }
    let mut written = 0;
    let mut skipped = 0;
    let mut checked = 0;
    for (slug, files) in plan {
        let path = parent.join(&slug);
        let exists = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_dir() => true,
            Ok(_) => {
                return Err(format!("diagnostic pair must be an owned directory: {slug}").into())
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if check {
            if !exists || snapshot_files(&path)? != files {
                return Err(format!("{slug}: diagnostic pair fixture drift").into());
            }
            checked += 1;
        } else if exists && !force {
            skipped += 1;
        } else {
            install(&parent, &path, files, exists)?;
            written += 1;
        }
    }
    let mut report = json!({"ok": true, "written": written, "skipped": skipped, "generator": "gen-suite-diagnostic-pairs"});
    if check {
        report["checked"] = json!(checked);
    }
    Ok(report)
}
