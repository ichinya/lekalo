#[cfg(test)]
mod authority_boundaries;
mod authority_evaluate;
mod authority_matrix;

use authority_matrix::{load, Matrix, Profile, CONTRACT_ID, PROFILES};
use lekalo_contract_gates::{repository, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs, io};

const FIXTURES: &str = "tests/fixtures/authority";

#[derive(Default)]
struct Options {
    contract: Option<PathBuf>,
    version: Option<String>,
    exact_ref: Option<String>,
    operation: Option<PathBuf>,
}

fn absolute(path: &str) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other.as_os_str()),
        }
    }
    Ok(resolved)
}

impl Options {
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let value = match flag.as_str() {
                "--contract" | "--contract-version" | "--authority-ref" | "--operation" => {
                    args.next().filter(|value| !value.is_empty())
                }
                _ => None,
            }
            .ok_or_else(|| format!("Unknown or incomplete argument: {flag}"))?;
            let duplicate = match flag.as_str() {
                "--contract" => options.contract.replace(absolute(&value)?).is_some(),
                "--contract-version" => options.version.replace(value).is_some(),
                "--authority-ref" => options.exact_ref.replace(value).is_some(),
                "--operation" => options.operation.replace(absolute(&value)?).is_some(),
                _ => unreachable!(),
            };
            if duplicate {
                return Err(format!("{flag} may be provided only once").into());
            }
        }
        if options.contract.is_some() && options.exact_ref.is_none() {
            return Err(
                "--contract requires an exact --authority-ref; a path alone is not authority"
                    .into(),
            );
        }
        if options.version.is_some() && options.exact_ref.is_some() {
            return Err("Use either --contract-version or --authority-ref, not both".into());
        }
        Ok(options)
    }

    fn profile(&self) -> Result<&'static Profile> {
        if let Some(exact_ref) = &self.exact_ref {
            let parts: Vec<_> = exact_ref.split('@').collect();
            let [id, version, digest] = parts.as_slice() else {
                return Err(
                    "authorityRef must be contractId@version@sha256:<64 lowercase hex>".into(),
                );
            };
            if id.is_empty() || version.is_empty() || !authority_matrix::valid_digest(digest, false)
            {
                return Err(
                    "authorityRef must be contractId@version@sha256:<64 lowercase hex>".into(),
                );
            }
            return PROFILES
                .iter()
                .find(|profile| {
                    *id == CONTRACT_ID && profile.version == *version && profile.digest == *digest
                })
                .ok_or_else(|| {
                    format!("Unsupported exact authority reference {exact_ref}").into()
                });
        }
        let Some(version) = &self.version else {
            return Ok(&PROFILES[0]);
        };
        PROFILES
            .iter()
            .find(|profile| profile.version == version)
            .ok_or_else(|| format!("Unsupported authority contract version {version}").into())
    }
}

fn read_exact_json(path: &Path) -> Result<(Vec<u8>, Value)> {
    let bytes = fs::read(path).map_err(|error| {
        let reason = match error.kind() {
            io::ErrorKind::NotFound => "ENOENT: no such file or directory".into(),
            io::ErrorKind::PermissionDenied => "EACCES: permission denied".into(),
            _ => error.to_string(),
        };
        format!(
            "Cannot read JSON {}: {reason}, open '{}'",
            path.display(),
            path.display()
        )
    })?;
    let value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Cannot read JSON {}: {error}", path.display()))?;
    Ok((bytes, value))
}

fn fixtures(name: &str) -> Result<Vec<Value>> {
    let path = repository().join(FIXTURES).join(format!("{name}.json"));
    let (_, value) = read_exact_json(&path)?;
    let Value::Array(fixtures) = value else {
        return Err(format!("Fixture file {} must be a non-empty array", path.display()).into());
    };
    if fixtures.is_empty() {
        return Err(format!("Fixture file {} must be a non-empty array", path.display()).into());
    }
    let mut ids = HashSet::new();
    for fixture in &fixtures {
        if !ids.insert(fixture["id"].as_str()) {
            return Err(format!(
                "Fixture IDs in {} must contain unique values",
                path.display()
            )
            .into());
        }
    }
    Ok(fixtures)
}

fn verify_fixtures(matrix: &Matrix, name: &str, allowed: bool) -> Result<usize> {
    let fixtures = fixtures(name)?;
    for fixture in &fixtures {
        let id = fixture["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Fixture has invalid id")?;
        if fixture
            .as_object()
            .is_none_or(|fields| fields.len() != 3 || !fields.contains_key("operation"))
            || fixture["expected"]
                .as_object()
                .is_none_or(|fields| fields.len() != 2)
            || fixture["expected"]["code"].as_str().is_none()
        {
            return Err(format!("Fixture {id} has invalid wrapper or expected decision").into());
        }
        if fixture["expected"]["allowed"].as_bool() != Some(allowed) {
            return Err(format!("Fixture {id} is in the wrong fixture file").into());
        }
        let actual = matrix.evaluate(&fixture["operation"])?;
        if actual.allowed != allowed || fixture["expected"]["code"] != actual.code {
            return Err(format!(
                "Fixture {id} failed: expected {}, got {}",
                fixture["expected"],
                json!(actual)
            )
            .into());
        }
    }
    Ok(fixtures.len())
}

fn verify_malformed(matrix: &Matrix) -> Result<usize> {
    let fixtures = fixtures("malformed")?;
    for fixture in &fixtures {
        let id = fixture["id"]
            .as_str()
            .ok_or("Malformed fixture entry has invalid wrapper")?;
        let expected = fixture["expectedCode"]
            .as_str()
            .ok_or("Malformed fixture entry has invalid wrapper")?;
        match matrix.evaluate(&fixture["input"]) {
            Err(error) if error == expected => (),
            Err(error) => {
                return Err(
                    format!("Malformed fixture {id}: expected {expected}, got {error}").into(),
                )
            }
            Ok(_) => return Err(format!("Malformed fixture {id} was accepted").into()),
        }
    }
    Ok(fixtures.len())
}

fn run() -> Result<u8> {
    let options = Options::parse(env::args().skip(1))?;
    let manifest = authority_matrix::verify_manifest(repository())?;
    let profile = options.profile()?;
    let (matrix, _) = load(
        repository(),
        &manifest,
        profile,
        options.contract.as_deref(),
    )?;
    if let Some(operation) = options.operation {
        let (_, operation) = read_exact_json(&operation)?;
        let result = matrix.evaluate(&operation)?;
        let mut output = json!({"authorityRef": profile.reference()});
        output
            .as_object_mut()
            .unwrap()
            .extend(json!(&result).as_object().unwrap().clone());
        println!("{output}");
        return Ok(if result.allowed {
            0
        } else {
            matrix.denied_exit()
        });
    }
    let allowed = verify_fixtures(&matrix, "allowed", true)?;
    let forbidden = verify_fixtures(&matrix, "forbidden", false)?;
    let malformed = verify_malformed(&matrix)?;
    println!(
        "authority contract {}: PASS ({allowed} allowed, {forbidden} forbidden, {malformed} malformed fixtures)",
        profile.exact_ref()
    );
    Ok(0)
}

fn main() -> ExitCode {
    match run() {
        Ok(status) => ExitCode::from(status),
        Err(error) => {
            eprintln!("authority contract: FAIL: {error}");
            ExitCode::FAILURE
        }
    }
}
