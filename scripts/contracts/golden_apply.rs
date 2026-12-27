use crate::golden_catalog::{path, rows, word, Case};
use crate::golden_update::{case, suite, validate_plan, Refusal, APPLY};
use crate::SUITE;
use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

fn refuse(data: Value) -> Box<dyn std::error::Error> {
    Refusal::one(APPLY, data).into()
}

fn owned_file(root: &Path, relative: &str) -> Result<PathBuf> {
    let candidate = root.join(relative);
    let parent = fs::canonicalize(candidate.parent().ok_or("missing output parent")?)?;
    if !parent.starts_with(root) {
        return Err(format!("path escapes its owner directory: {relative}").into());
    }
    let file = parent.join(candidate.file_name().ok_or("missing file name")?);
    match fs::symlink_metadata(&file) {
        Ok(metadata) if !metadata.file_type().is_file() => {
            Err(format!("expected a regular file: {relative}").into())
        }
        Ok(_) => Ok(file),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(file),
        Err(error) => Err(error.into()),
    }
}

fn preimages(
    root: &Path,
    declared: &BTreeSet<&str>,
    plan: &Value,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut before = BTreeMap::new();
    for file in rows(&plan["before"], "files") {
        let path = path(&file["path"], "apply preimage").map_err(|error| {
            refuse(json!({"reason": "preimage-path-policy", "detail": error.to_string()}))
        })?;
        if !declared.contains(path.as_str()) || before.contains_key(&path) {
            return Err(refuse(
                json!({"reason": "preimage-not-declared", "path": path}),
            ));
        }
        let bytes = owned_file(root, &path)
            .and_then(|resolved| Ok(fs::read(resolved)?))
            .map_err(|_| refuse(json!({"reason": "preimage-missing", "path": path})))?;
        if sha256(&bytes) != file["digest"] {
            return Err(refuse(json!({"reason": "preimage-drift", "path": path})));
        }
        before.insert(path, bytes);
    }
    Ok(before)
}

fn candidates(
    root: &Path,
    plan_dir: &Path,
    case: &Case,
    plan: &Value,
    declared: &BTreeSet<&str>,
    before: &BTreeMap<String, Vec<u8>>,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut candidates = BTreeMap::new();
    for file in rows(&plan["after"], "files") {
        let Some(destination) = file["declaredPath"]
            .as_str()
            .filter(|value| !value.is_empty())
        else {
            return Err(refuse(
                json!({"reason": "unmapped-candidate", "path": file["path"]}),
            ));
        };
        if !declared.contains(destination) || candidates.contains_key(destination) {
            return Err(refuse(
                json!({"reason": "destination-not-declared", "declaredPath": destination, "caseId": case.id}),
            ));
        }
        let target = path(&file["declaredPath"], &format!("apply {}", case.id))
            .and_then(|path| owned_file(root, &path))
            .map_err(|error| {
                refuse(json!({"reason": "destination-path-policy", "detail": error.to_string()}))
            })?;
        if !before.contains_key(destination) && target.exists() {
            return Err(refuse(
                json!({"reason": "preimage-missing", "path": destination}),
            ));
        }
        let relative = path(&file["path"], "candidate").map_err(|error| {
            refuse(json!({"reason": "candidate-path-policy", "detail": error.to_string()}))
        })?;
        let source = owned_file(plan_dir, &relative).map_err(|error| {
            refuse(json!({"reason": "candidate-path-policy", "detail": error.to_string()}))
        })?;
        let bytes = fs::read(source)
            .map_err(|_| refuse(json!({"reason": "candidate-missing", "path": relative})))?;
        let actual = sha256(&bytes);
        if actual != file["digest"] {
            return Err(refuse(
                json!({"reason": "candidate-tampered", "path": relative, "plan": file["digest"], "actual": actual}),
            ));
        }
        candidates.insert(destination.to_owned(), bytes);
    }
    Ok(candidates)
}

fn current(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct StagedWrite {
    path: PathBuf,
    before: Option<Vec<u8>>,
    backup: Option<NamedTempFile>,
    staged: NamedTempFile,
}

impl StagedWrite {
    fn new(path: PathBuf, bytes: &[u8], before: Option<Vec<u8>>) -> Result<Self> {
        let directory = path.parent().ok_or("missing output directory")?;
        let permissions = fs::metadata(&path)
            .ok()
            .map(|existing| existing.permissions());
        let temp = |bytes: &[u8]| {
            let mut file = NamedTempFile::new_in(directory)?;
            file.write_all(bytes)?;
            if let Some(permissions) = &permissions {
                file.as_file().set_permissions(permissions.clone())?;
            }
            Ok::<_, Box<dyn std::error::Error>>(file)
        };
        let staged = temp(bytes)?;
        let backup = before.as_deref().map(temp).transpose()?;
        Ok(Self {
            path,
            before,
            backup,
            staged,
        })
    }
}

fn commit(writes: Vec<StagedWrite>) -> Result<()> {
    let mut published = Vec::<(PathBuf, Option<NamedTempFile>)>::new();
    for write in writes {
        let changed = (|| {
            if current(&write.path)? != write.before {
                return Err(format!(
                    "file changed during golden publication: {}",
                    write.path.display()
                )
                .into());
            }
            write.staged.persist(&write.path)?;
            Ok::<_, Box<dyn std::error::Error>>(())
        })();
        if let Err(failure) = changed {
            let mut errors = Vec::new();
            for (file, backup) in published.into_iter().rev() {
                let restored = match backup {
                    Some(backup) => backup
                        .persist(&file)
                        .map(|_| ())
                        .map_err(|error| error.error),
                    None => fs::remove_file(&file),
                };
                if let Err(error) = restored {
                    errors.push(format!("{}: {error}", file.display()));
                }
            }
            if errors.is_empty() {
                return Err(failure);
            }
            return Err(format!("{failure}; golden rollback failed: {}", errors.join(", ")).into());
        }
        published.push((write.path, write.backup));
    }
    Ok(())
}

pub(super) fn apply(root: &Path, plan_path: &Path, accepted: &str) -> Result<Value> {
    let root = fs::canonicalize(root)?;
    let plan_path = fs::canonicalize(plan_path)?;
    let bytes = fs::read(&plan_path)?;
    let actual = sha256(&bytes);
    if actual != accepted {
        return Err(refuse(
            json!({"reason": "plan-digest-mismatch", "actual": actual, "accepted": accepted}),
        ));
    }
    let plan: Value = serde_json::from_slice(&bytes)?;
    validate_plan(&root, APPLY, &plan)?;
    let id = word(&plan["caseId"]);
    if id == "undefined" || plan["after"]["files"].is_null() {
        return Err(refuse(json!({"reason": "plan-shape"})));
    }

    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(target.join("golden-updates.lock"))?;
    lock.try_lock()
        .map_err(|error| format!("another golden update holds the checkout lock: {error}"))?;
    let suite = suite(&root, APPLY)?;
    let case = case(&suite, APPLY, id)?;
    if case.revision != plan["caseRevision"] {
        return Err(refuse(json!({"reason": "stale-plan", "detail":
            format!("case revision moved: {} != {}", case.revision, plan["caseRevision"]),
        })));
    }
    let declared: BTreeSet<_> = rows(&case.descriptor, "expected")
        .iter()
        .map(|row| word(&row["path"]))
        .collect();
    let before = preimages(&root, &declared, &plan)?;
    let plan_dir = plan_path.parent().ok_or("missing plan directory")?;
    let candidates = candidates(&root, plan_dir, case, &plan, &declared, &before)?;
    let sidecar = owned_file(&root, &format!("{SUITE}/v1/checksums/{id}.json"))?;
    let checksum = crate::golden_checksums::sidecar(&root, case, &candidates)?;
    let checksum = serde_json::to_string_pretty(&checksum)? + "\n";
    let mut writes = Vec::new();
    for (name, bytes) in &candidates {
        let file = owned_file(&root, name)?;
        writes.push(StagedWrite::new(file, bytes, before.get(name).cloned())?);
    }
    writes.push(StagedWrite::new(
        sidecar.clone(),
        checksum.as_bytes(),
        current(&sidecar)?,
    )?);
    commit(writes)?;
    Ok(
        json!({"ok": true, "phase": "apply", "caseId": id, "applied": candidates.len(), "checksumsRefreshed": true}),
    )
}
