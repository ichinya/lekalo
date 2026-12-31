use crate::{
    model_shape::{is_symbol, rows, string, Grammar, FILE_KINDS},
    structure_reference,
};
use lekalo_contract_gates::{read_json_at, unique_json, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

#[path = "model_semantics.rs"]
mod semantics;

const LIMIT_BYTES: u64 = 4 * 1024 * 1024;
const LIMIT_COLLECTION: usize = 4096;

#[derive(Debug)]
pub(super) struct Failure {
    status: &'static str,
    reasons: Vec<String>,
}

pub(super) type Checked<T> = std::result::Result<T, Failure>;

pub(super) fn invalid<const N: usize>(reasons: [&str; N]) -> Failure {
    Failure {
        status: "invalid",
        reasons: reasons.map(str::to_owned).into(),
    }
}

struct Document {
    logical: String,
    module: Option<String>,
    kinds: &'static [&'static str],
    value: Value,
}

struct Model {
    documents: Vec<Document>,
    targets: Vec<String>,
}

fn bounded_collection(value: &Value) -> bool {
    match value {
        Value::Array(values) => {
            values.len() <= LIMIT_COLLECTION && values.iter().all(bounded_collection)
        }
        Value::Object(object) => {
            object.len() <= LIMIT_COLLECTION && object.values().all(bounded_collection)
        }
        _ => true,
    }
}

fn document(root: &Path, logical: &str) -> Checked<Option<Value>> {
    let file = match fs::File::open(root.join(logical)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid(["model.scan-failed", logical])),
    };
    let mut buffer = Vec::new();
    file.take(LIMIT_BYTES + 1)
        .read_to_end(&mut buffer)
        .map_err(|_| invalid(["model.scan-failed", logical]))?;
    if buffer.len() as u64 > LIMIT_BYTES {
        return Err(invalid(["model.document-parse", logical]));
    }
    let text = String::from_utf8_lossy(&buffer);
    let document =
        unique_json::parse(&text).map_err(|_| invalid(["model.document-parse", logical]))?;
    if !bounded_collection(&document) {
        return Err(invalid(["model.document-parse", logical]));
    }
    Ok(Some(document))
}

fn entries(root: &Path, logical: &str, directories: bool) -> Checked<Vec<String>> {
    let listing = match fs::read_dir(root.join(logical)) {
        Ok(listing) => listing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(invalid(["model.scan-failed", logical])),
    };
    let mut names = Vec::new();
    for row in listing {
        let row = row.map_err(|_| invalid(["model.scan-failed", logical]))?;
        let kind = row
            .file_type()
            .map_err(|_| invalid(["model.scan-failed", logical]))?;
        let name = row.file_name().to_string_lossy().into_owned();
        if directories && kind.is_dir() {
            names.push(name);
        } else if !directories && kind.is_file() {
            if let Some(name) = name.strip_suffix(".yaml") {
                names.push(name.to_owned());
            }
        }
    }
    names.sort_unstable();
    Ok(names)
}

fn load(root: &Path) -> Checked<Model> {
    let logical = "lekalo/project.yaml";
    let value = document(root, logical)?.ok_or_else(|| invalid(["model.scan-failed", logical]))?;
    let mut documents = vec![Document {
        logical: logical.into(),
        module: None,
        kinds: &["project"],
        value,
    }];
    for module in entries(root, "lekalo/modules", true)? {
        for &(name, kinds) in FILE_KINDS.iter().skip(1) {
            let logical = format!("lekalo/modules/{module}/{name}");
            match document(root, &logical)? {
                Some(value) => documents.push(Document {
                    logical,
                    module: Some(module.clone()),
                    kinds,
                    value,
                }),
                None if name == "module.yaml" => {
                    return Err(invalid(["model.scan-failed", &logical]))
                }
                None => {}
            }
        }
    }
    Ok(Model {
        documents,
        targets: entries(root, "lekalo/targets", false)?,
    })
}

fn validate(root: &Path, grammar: &Grammar) -> Checked<Value> {
    if let Err(structure) = structure_reference::project(root) {
        let reason = if structure.status == "denied" {
            "model.structure-denied"
        } else {
            "model.structure-invalid"
        };
        let mut reasons = vec![reason.to_owned()];
        reasons.extend(structure.reasons);
        return Err(Failure {
            status: structure.status,
            reasons,
        });
    }
    let model = load(root)?;
    for document in &model.documents {
        grammar.document(&document.value, &document.logical, document.kinds)?;
    }
    semantics::verify(&model)?;
    let mut kinds = Map::new();
    let mut modules = Vec::new();
    let mut symbols = Vec::new();
    for document in &model.documents {
        for definition in rows(&document.value, "definitions") {
            let kind = string(definition, "kind");
            let count = kinds.entry(kind).or_insert(json!(0));
            *count = json!(count.as_u64().expect("definition count") + 1);
            let id = string(definition, "id");
            if kind == "module" {
                modules.push(id);
            } else if is_symbol(kind) {
                symbols.push(id);
            }
        }
    }
    modules.sort_unstable();
    symbols.sort_unstable();
    Ok(json!({
        "status":"valid","modules":modules,"targets":model.targets,"kinds":kinds,
        "schemaVersion":grammar.version,"symbols":symbols,
    }))
}

fn conformance(repo: &Path, grammar: &Grammar) -> Result<(u8, Value)> {
    let mut counts = Vec::new();
    let mut mismatches = Vec::new();
    for family in ["model", "model-v1"] {
        let folder = repo.join("tests/fixtures").join(family);
        let mut entries = fs::read_dir(folder)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(fs::DirEntry::file_name);
        let (mut valid, mut invalid) = (0, 0);
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_dir()
                || !(name.starts_with("valid-") || name.starts_with("invalid-"))
            {
                continue;
            }
            let label = format!("{}/{name}", grammar.version);
            let expected = if name.starts_with("valid-") {
                json!({"outcome":"valid"})
            } else {
                read_json_at(&entry.path(), "expect.json").unwrap_or(Value::Null)
            };
            let status = expected["outcome"].as_str().unwrap_or_default();
            let reason = expected["reasonCodes"][0].as_str();
            if status != "valid" && reason.is_none() {
                mismatches.push(json!({"fixture":label,"expectedReason":"model.expect-missing","actualReason":null}));
                continue;
            }
            let result = validate(&entry.path(), grammar);
            let (actual, actual_reason) = match &result {
                Ok(_) => ("valid", None),
                Err(error) => (error.status, error.reasons.first().map(String::as_str)),
            };
            if actual != status {
                mismatches.push(json!({"fixture":label,"expected":status,"actual":actual,"actualReason":actual_reason}));
            } else if status == "invalid" && actual_reason != reason {
                mismatches.push(
                    json!({"fixture":label,"expectedReason":reason,"actualReason":actual_reason}),
                );
            } else if actual == "valid" {
                valid += 1;
            } else {
                invalid += 1;
            }
        }
        counts.push(json!({"valid":valid,"invalid":invalid}));
    }
    if !mismatches.is_empty() {
        return Ok((
            1,
            json!({"status":"invalid","reasonCodes":["model.fixture-mismatch"],"mismatches":mismatches}),
        ));
    }
    Ok((
        0,
        json!({
            "status":"valid","fixtures":counts[0],
            "versionedFixtures":{grammar.version.clone():counts[1]},
        }),
    ))
}

fn absolute(cwd: &Path, path: &str) -> Result<PathBuf> {
    let candidate = std::path::absolute(cwd.join(path))?;
    let mut lexical = PathBuf::new();
    for part in candidate.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                lexical.pop();
            }
            other => lexical.push(other.as_os_str()),
        }
    }
    Ok(lexical)
}

pub(super) fn run(args: &[String], cwd: &Path, repo: &Path) -> Result<(u8, Value)> {
    let grammar = Grammar::read(repo)?;
    let document = match args {
        [] => return conformance(repo, &grammar),
        [arg, selector] if arg == "--project" && !selector.starts_with("--") => {
            validate(&absolute(cwd, selector)?, &grammar)
        }
        [arg, id] if arg == "--check-id" && !id.starts_with("--") => grammar
            .symbol(Some(&json!(id)), "semantic-id")
            .map(|()| json!({"status":"valid","semanticId":id,"canonicalKey":id})),
        _ => Err(invalid(["model.usage"])),
    };
    Ok(match document {
        Ok(document) => (0, document),
        Err(failure) => (
            if failure.status == "denied" { 3 } else { 1 },
            json!({"status":failure.status,"reasonCodes":failure.reasons}),
        ),
    })
}
