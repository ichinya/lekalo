use lekalo_contract_gates::{physical_project_path, sha256, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

const MANIFEST: &str = "SHA256-MANIFEST.json";

#[derive(Deserialize)]
struct Manifest {
    algorithm: String,
    files: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: String,
}

pub(super) fn raw_sha(bytes: impl AsRef<[u8]>) -> String {
    sha256(bytes)[7..].to_owned()
}

pub(super) fn hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

fn reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn archive_path(path: &str) -> bool {
    path.bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'/' | b'-'))
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn file_at(root: &Path, path: &str) -> Result<File> {
    if !archive_path(path) {
        return Err("unsafe archive path".into());
    }
    let mut current = root.to_path_buf();
    for component in path.split('/') {
        current.push(component);
        let metadata = fs::symlink_metadata(&current)?;
        if reparse(&metadata) {
            return Err("linked archive entry".into());
        }
    }
    if !current.is_file() {
        return Err("non-file archive entry".into());
    }
    Ok(File::open(current)?)
}

fn verify_file(root: &Path, entry: &Entry) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = file_at(root, &entry.path)?;
    if file.metadata()?.len() != entry.bytes {
        return Err("archive length drift".into());
    }
    let mut bytes = Vec::new();
    file.take(entry.bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != entry.bytes {
        return Err("archive length drift".into());
    }
    if raw_sha(&bytes) != entry.sha256 {
        return Err("archive content drift".into());
    }
    Ok(bytes)
}

pub(super) struct Archive {
    root: PathBuf,
    pin: String,
    files: BTreeMap<String, Entry>,
}

impl Archive {
    pub(super) fn open(root: &Path, pin: &str) -> Result<Self> {
        if !hex(pin) {
            return Err("explicit manifest digest required".into());
        }
        let root = physical_project_path(root)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file_at(&root, MANIFEST)?, &mut bytes)?;
        if raw_sha(&bytes) != pin {
            return Err("archive manifest drift".into());
        }
        let manifest: Manifest = serde_json::from_slice(&bytes)?;
        if manifest.algorithm != "sha256" {
            return Err("unsupported archive manifest algorithm".into());
        }
        let mut files = BTreeMap::new();
        let mut physical_names = BTreeSet::new();
        for entry in manifest.files {
            let key = if cfg!(windows) {
                entry.path.to_ascii_lowercase()
            } else {
                entry.path.clone()
            };
            if !physical_names.insert(key) {
                return Err("duplicate archive path".into());
            }
            verify_file(&root, &entry)?;
            files.insert(entry.path.clone(), entry);
        }
        Ok(Self {
            root,
            pin: pin.into(),
            files,
        })
    }

    pub(super) fn pin(&self) -> &str {
        &self.pin
    }

    pub(super) fn len(&self) -> usize {
        self.files.len()
    }

    fn entry(&self, path: &str) -> Result<&Entry> {
        self.files
            .get(path)
            .ok_or_else(|| format!("unmanifested evidence: {path}").into())
    }

    pub(super) fn digest(&self, path: &str) -> Result<&str> {
        Ok(&self.entry(path)?.sha256)
    }

    pub(super) fn find_arm(&self, pin: &str) -> Option<&str> {
        let pin = pin.strip_prefix("sha256:")?;
        self.files
            .values()
            .find(|entry| {
                entry.path.starts_with("admitted/")
                    && entry.path.ends_with("-arm.json")
                    && entry.sha256 == pin
            })
            .map(|entry| entry.path.as_str())
    }

    pub(super) fn bytes(&self, path: &str) -> Result<Vec<u8>> {
        verify_file(&self.root, self.entry(path)?)
    }

    pub(super) fn json(&self, path: &str) -> Result<Value> {
        Ok(serde_json::from_slice(&self.bytes(path)?)?)
    }

    pub(super) fn json_lines(&self, path: &str) -> Result<Vec<Value>> {
        BufReader::new(self.bytes(path)?.as_slice())
            .lines()
            .filter_map(|line| match line {
                Ok(line) if line.is_empty() => None,
                Ok(line) => Some(serde_json::from_str(&line).map_err(Into::into)),
                Err(error) => Some(Err(error.into())),
            })
            .collect()
    }
}

pub(super) fn fresh_output(path: &Path, archives: &[&Path]) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if fs::symlink_metadata(&path).is_ok() {
        return Err("report output must be new".into());
    }
    let mut parent = path.as_path();
    let mut missing = Vec::new();
    while !parent.exists() {
        missing.push(
            parent
                .file_name()
                .ok_or("report output parent is invalid")?,
        );
        parent = parent.parent().ok_or("report output parent is invalid")?;
    }
    let mut output = physical_project_path(parent)?;
    for part in missing.into_iter().rev() {
        output.push(part);
    }
    if output
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err("report output must be outside evidence archives".into());
    }
    let norm = |path: &Path| {
        if cfg!(windows) {
            PathBuf::from(path.to_string_lossy().to_lowercase())
        } else {
            path.to_path_buf()
        }
    };
    for source in archives {
        if norm(&output).starts_with(norm(&physical_project_path(source)?)) {
            return Err("report output must be outside evidence archives".into());
        }
    }
    Ok(output)
}

pub(super) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let directory = path.parent().ok_or("report output parent is invalid")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(bytes)?;
    file.persist_noclobber(path)?;
    Ok(())
}
