//! SQL dialects are identifiers supplied by the project and its runtime.
//! The host negotiates each operation using the locked describe reply.
use super::{config, error, services, Description, Error, Result, RuntimePin};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const PREFIX: &str = "sql/v1/";
const DISPATCH: &str = "sql.dispatch";

pub fn valid_dialect(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

pub(super) fn is_sql_service(id: &str) -> bool {
    id == "sql"
        || id
            .strip_prefix("sql/")
            .is_some_and(|alias| config::token(alias) && !alias.contains('/'))
}

fn capability(token: &str) -> Option<(&str, &str)> {
    let (dialect, operation) = token.strip_prefix(PREFIX)?.split_once('/')?;
    (valid_dialect(dialect) && config::token(operation) && !operation.contains('/'))
        .then_some((dialect, operation))
}

pub(super) fn check_description(id: &str, description: &Description) -> Result<()> {
    if !is_sql_service(id) || !description.operations.iter().any(|op| op == DISPATCH) {
        return Err(Error::version("service-operation-unsupported"));
    }
    let mut pairs = description
        .capabilities
        .iter()
        .filter(|cap| cap.starts_with(PREFIX))
        .peekable();
    if pairs.peek().is_none() || pairs.any(|cap| capability(cap).is_none()) {
        return Err(Error::version("sql-capabilities-invalid"));
    }
    Ok(())
}

pub(super) fn validate_bindings(
    config: &config::Config,
    services: &BTreeMap<String, RuntimePin>,
) -> Result<()> {
    for binding in config
        .components
        .values()
        .filter_map(|component| component.sql.as_ref())
    {
        let pin = services
            .get(&binding.service)
            .ok_or_else(|| error("sql-binding-invalid"))?;
        if !supports_dialect(&pin.description.capabilities, &binding.dialect) {
            return Err(Error::version("sql-dialect-unsupported"));
        }
    }
    Ok(())
}

fn supports_dialect(capabilities: &[String], dialect: &str) -> bool {
    capabilities
        .iter()
        .filter_map(|cap| capability(cap))
        .any(|(name, _)| name == dialect)
}

pub struct SqlService {
    service: services::Service,
    dialect: String,
}

impl SqlService {
    /// Whether this service advertises `operation` for its selected dialect.
    pub fn supports(&self, operation: &str) -> bool {
        self.service
            .capabilities()
            .iter()
            .filter_map(|cap| capability(cap))
            .any(|(dialect, op)| dialect == self.dialect && op == operation)
    }

    /// Each operation in this protocol returns exactly one value or a provider
    /// refusal with a machine-readable kind and detail.
    pub fn invoke(&self, operation: &str, input: Value) -> Result<Value> {
        if !self.supports(operation) {
            return Err(Error::version("sql-operation-unsupported"));
        }
        let reply = self.service.invoke(
            DISPATCH,
            json!({"dialect":self.dialect, "operation":operation, "input":input}),
        )?;
        let fields = reply
            .as_object()
            .filter(|fields| fields.len() == 1)
            .ok_or_else(|| error("sql-response-invalid"))?;
        if !fields.contains_key("value") {
            let refusal = fields
                .get("error")
                .and_then(Value::as_object)
                .filter(|fields| {
                    fields.len() == 2
                        && ["kind", "detail"].iter().all(|key| {
                            fields
                                .get(*key)
                                .and_then(Value::as_str)
                                .is_some_and(config::token)
                        })
                });
            if refusal.is_none() {
                return Err(error("sql-response-invalid"));
            }
        }
        Ok(reply)
    }
}

fn project(start: &Path) -> Result<(PathBuf, Option<config::Config>)> {
    for root in start.ancestors() {
        match std::fs::symlink_metadata(root.join(config::CONFIG)) {
            Ok(_) => return Ok((root.to_owned(), Some(super::load(root)?))),
            Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(error("config-unreadable")),
        }
    }
    Ok((start.to_owned(), None))
}

fn choose<'a>(
    ids: impl Iterator<Item = &'a String>,
    binding: Option<&config::SqlBinding>,
) -> Result<Option<&'a str>> {
    let mut ids = ids.map(String::as_str).filter(|id| is_sql_service(id));
    if let Some(binding) = binding {
        return ids
            .find(|id| id == &binding.service)
            .map(Some)
            .ok_or_else(|| error("sql-binding-invalid"));
    }
    let mut single = None;
    let mut multiple = false;
    for id in ids {
        if id == "sql" {
            return Ok(Some(id));
        }
        multiple |= single.replace(id).is_some();
    }
    if multiple {
        return Err(error("sql-service-ambiguous"));
    }
    Ok(single)
}

/// Select the nearest project's provider. An explicit component takes precedence
/// over matching its path. A missing SQL service permits legacy callers to use
/// their former provider. A stale selection or unsupported dialect refuses.
pub fn select(start: &Path, component: Option<&str>, dialect: &str) -> Result<Option<SqlService>> {
    if !valid_dialect(dialect) {
        return Err(error("sql-dialect-invalid"));
    }
    let start = std::fs::canonicalize(start).map_err(|_| error("project-unreadable"))?;
    let (root, config) = project(&start)?;
    let binding = if let Some(id) = component {
        config
            .as_ref()
            .and_then(|cfg| cfg.components.get(id))
            .ok_or_else(|| error("sql-component-unknown"))?
            .sql
            .as_ref()
    } else {
        let relative = start.strip_prefix(&root).expect("ancestor project");
        config
            .as_ref()
            .and_then(|cfg| {
                cfg.components.values().find(|candidate| {
                    let path: PathBuf = Path::new(&candidate.path)
                        .components()
                        .filter(|part| matches!(part, std::path::Component::Normal(_)))
                        .collect();
                    relative.starts_with(path)
                })
            })
            .and_then(|candidate| candidate.sql.as_ref())
    };
    if binding.is_some_and(|binding| binding.dialect != dialect) {
        return Err(error("sql-dialect-mismatch"));
    }

    // An override for an unrelated role does not shadow a locked SQL provider.
    let overrides = services::overrides()?;
    let service = if let Some(sources) = overrides
        .as_ref()
        .filter(|sources| sources.keys().any(|id| is_sql_service(id)))
    {
        let id = choose(sources.keys(), binding)?.ok_or_else(|| error("sql-binding-invalid"))?;
        services::from_override(&root, id.to_owned(), &sources[id])?
    } else {
        let Some(config) = &config else {
            return Ok(None);
        };
        let Some(id) = choose(config.services.keys(), binding)? else {
            return Ok(None);
        };
        services::from_project_config(&root, config, id)?
    };
    if !supports_dialect(service.capabilities(), dialect) {
        return Err(Error::version("sql-dialect-unsupported"));
    }
    Ok(Some(SqlService {
        service,
        dialect: dialect.into(),
    }))
}
