use lekalo_contract_gates::Result;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub(super) fn current(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) struct StagedWrite {
    path: PathBuf,
    before: Option<Vec<u8>>,
    backup: Option<NamedTempFile>,
    staged: NamedTempFile,
}

impl StagedWrite {
    pub(super) fn new(path: PathBuf, bytes: &[u8], before: Option<Vec<u8>>) -> Result<Self> {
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

pub(super) fn publish(writes: Vec<StagedWrite>) -> Result<()> {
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
