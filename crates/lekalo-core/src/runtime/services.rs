//! Named, explicitly selected process services. No language/provider registry.
use super::{config, error, Result, Session};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

pub(super) fn check_role(id: &str, description: &super::Description) -> Result<()> {
    let required: &[&str] = match id.split('/').next() {
        Some("attachments") => &["attachments.check"],
        Some("binding-assessment") => &["bindings.assess"],
        Some("managed") => &["managed.layout", "managed.render"],
        Some("expressions") => &["expressions.render"],
        Some("discovery") => &["discovery.describe", "discovery.inspect"],
        Some("requirements") => &["requirements.snapshot"],
        Some("sql") => return super::sql::check_description(id, description),
        Some("storage-catalog") => &["storage.compare-types"],
        Some("trace") => &["trace.mappings"],
        _ => &[],
    };
    if required
        .iter()
        .all(|required| description.operations.iter().any(|op| op == required))
    {
        Ok(())
    } else {
        Err(super::Error::version("service-operation-unsupported"))
    }
}

pub struct Service {
    pub id: String,
    session: Session,
    description: super::Description,
    pin: Option<super::RuntimePin>,
}
impl Service {
    pub fn capabilities(&self) -> &[String] {
        &self.description.capabilities
    }

    pub fn invoke(&self, operation: &str, input: Value) -> Result<Value> {
        self.invoke_with_source(operation, input, None)
    }

    /// Expose exactly the digest-verified bytes in the disposable runtime cwd.
    pub(crate) fn inspect_source(
        &self,
        operation: &str,
        mut input: Value,
        bytes: &[u8],
        digest: &str,
    ) -> Result<Value> {
        input["sourceFile"] = Value::from(super::INSPECTION_FILE);
        input["sourceDigest"] = Value::from(digest);
        self.invoke_with_source(operation, input, Some(bytes))
    }

    fn invoke_with_source(
        &self,
        operation: &str,
        input: Value,
        source: Option<&[u8]>,
    ) -> Result<Value> {
        if !self.description.operations.iter().any(|op| op == operation) {
            return Err(error("service-operation-unsupported"));
        }
        self.session
            .invoke_checked(self.pin.as_ref(), operation, input, source)
    }
}

/// LEKALO_SERVICES is an explicit development/embedding override. Project
/// selections always use lekalo.yaml and its verified runtime lock.
pub fn selected(root: &Path, role: &str) -> Result<Vec<Service>> {
    let matches =
        |id: &str| id == role || id.strip_prefix(role).is_some_and(|s| s.starts_with('/'));
    if let Some(sources) = overrides()? {
        let matched: Vec<_> = sources.into_iter().filter(|(id, _)| matches(id)).collect();
        if matched.len() <= 1 {
            return matched
                .into_iter()
                .map(|(id, source)| from_override(root, id, &source))
                .collect();
        }
        return std::thread::scope(|scope| {
            let handles: Vec<_> = matched
                .into_iter()
                .map(|(id, source)| scope.spawn(move || from_override(root, id, &source)))
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(error("runtime-execution-failed")))
                })
                .collect()
        });
    }
    selected_project(root, matches)
}

pub(super) fn overrides() -> Result<Option<BTreeMap<String, config::Source>>> {
    let Some(raw) = std::env::var_os("LEKALO_SERVICES") else {
        return Ok(None);
    };
    let raw = raw.to_str().ok_or_else(|| error("services-invalid"))?;
    let sources: BTreeMap<String, config::Source> =
        serde_json::from_value(config::value(raw.as_bytes())?)
            .map_err(|_| error("services-invalid"))?;
    if sources.len() > 32 || sources.keys().any(|id| !config::service_id(id)) {
        return Err(error("services-invalid"));
    }
    Ok(Some(sources))
}

pub(super) fn from_override(root: &Path, id: String, source: &config::Source) -> Result<Service> {
    let session = Session::new(root, source)?;
    let description = super::describe_service_cached(
        root,
        &session.command,
        &session.files,
        session.package.as_ref(),
    )?;
    check_role(&id, &description)?;
    Ok(Service {
        id,
        session,
        description,
        pin: None,
    })
}

fn selected_project(root: &Path, matches: impl Fn(&str) -> bool) -> Result<Vec<Service>> {
    let Some(declaration) = optional_config(root)? else {
        return Ok(Vec::new());
    };
    if !declaration.services.keys().any(|id| matches(id)) {
        return Ok(Vec::new());
    }
    let lock = super::check_lock(root)?;
    let matched: Vec<_> = lock
        .services
        .into_iter()
        .filter(|(id, _)| matches(id))
        .collect();
    if matched.len() <= 1 {
        return matched
            .into_iter()
            .map(|(id, pin)| from_pin(root, id, pin))
            .collect();
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = matched
            .into_iter()
            .map(|(id, pin)| scope.spawn(move || from_pin(root, id, pin)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err(error("runtime-execution-failed")))
            })
            .collect()
    })
}

pub(super) fn from_project_config(
    root: &Path,
    config: &config::Config,
    id: &str,
) -> Result<Service> {
    let mut lock = super::check_lock(root)?;
    if lock.config_digest != super::config_digest(config) {
        return Err(error("lock-stale"));
    }
    let pin = lock
        .services
        .remove(id)
        .ok_or_else(|| error("lock-stale"))?;
    from_pin(root, id.to_owned(), pin)
}

fn from_pin(root: &Path, id: String, pin: super::RuntimePin) -> Result<Service> {
    let current = super::describe_service(root, &pin.command, pin.package.as_ref())?;
    if serde_json::to_value(&current).unwrap() != serde_json::to_value(&pin.description).unwrap() {
        return Err(error("runtime-description-changed"));
    }
    Ok(Service {
        id,
        description: pin.description.clone(),
        pin: Some(pin.clone()),
        session: Session {
            root: root.to_path_buf(),
            command: pin.command,
            files: pin.files,
            package: pin.package,
        },
    })
}

fn optional_config(root: &Path) -> Result<Option<config::Config>> {
    use crate::project_fs::{Fs, FsErrorKind};
    let fs = Fs::open(root).map_err(|_| error("project-unreadable"))?;
    match fs.read_file_opt("", config::CONFIG, 128 * 1024) {
        Ok(Some(bytes)) => config::decode(&bytes).map(Some),
        Ok(None) | Err(FsErrorKind::NotFound) => Ok(None),
        Err(_) => Err(error("config-unreadable")),
    }
}

pub fn one(root: &Path, role: &str) -> Result<Service> {
    let mut services = selected(root, role)?;
    if services.len() != 1 {
        return Err(error("service-selection-required"));
    }
    Ok(services.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_service_config_is_optional_but_invalid_entries_refuse() {
        let root = tempfile::tempdir().unwrap();
        assert!(optional_config(root.path()).unwrap().is_none());
        let path = root.path().join(config::CONFIG);
        std::fs::create_dir(&path).unwrap();
        assert_eq!(
            optional_config(root.path()).err().unwrap().detail,
            "config-unreadable"
        );
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, b"[invalid").unwrap();
        assert!(optional_config(root.path()).is_err());
    }
}
