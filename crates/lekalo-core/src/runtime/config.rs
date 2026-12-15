//! Language-neutral component configuration. Parsing never launches a package.
use super::{error, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Component as PathComponent, Path};

pub const CONFIG: &str = "lekalo.yaml";
pub const LOCK: &str = "lekalo.runtime.lock";
pub const SCHEMA: &str = "lekalo/runtime-config/v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema: String,
    #[serde(default)]
    pub components: BTreeMap<String, Component>,
    /// Named external services, e.g. discovery/custom, requirements, trace.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, Source>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub path: String,
    pub runtime: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_sql_binding",
        skip_serializing_if = "Option::is_none"
    )]
    pub sql: Option<SqlBinding>,
    #[serde(default)]
    pub rules: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SqlBinding {
    pub service: String,
    pub dialect: String,
}

// An explicitly declared binding must be a complete object.
fn present_sql_binding<'de, D>(deserializer: D) -> std::result::Result<Option<SqlBinding>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    SqlBinding::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Source {
    Package(String),
    Executable(Executable),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Executable {
    /// Direct argv, never shell text. A script argument is pinned as a file.
    pub command: Vec<String>,
}

pub fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/@".contains(&b))
}

pub(super) fn service_id(id: &str) -> bool {
    token(id) && (!id.starts_with("sql/") || super::sql::is_sql_service(id))
}

pub fn relative(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.contains(['\\', ':', '\0'])
        && !s.starts_with('/')
        && s.split('/').all(|p| !p.is_empty() && p != "..")
        && Path::new(s)
            .components()
            .all(|p| matches!(p, PathComponent::Normal(_) | PathComponent::CurDir))
}

/// Use the existing strict YAML/JSON frontends (including duplicate-key and
/// alias rejection), then deserialize the same closed data model.
pub fn value(bytes: &[u8]) -> Result<Value> {
    use crate::loader::frontends::{self, Parsed};
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(error("document-limit"));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| error("document-encoding"))?;
    match frontends::parse_document(text, &crate::loader::source::LineIndex::new(text)).map_err(
        |diagnostics| {
            let mut err = error("document-invalid");
            if let Some(first) = diagnostics.first() {
                let reason = first
                    .data
                    .as_ref()
                    .and_then(|d| {
                        d.get("detail")
                            .or_else(|| d.get("limit"))
                            .or_else(|| d.get("reason"))
                            .and_then(Value::as_str)
                    })
                    .unwrap_or(&first.code);
                err = err.with_reason(reason);
            }
            err
        },
    )? {
        Parsed::Root(root) => value_from_node(*root),
        Parsed::Empty => Err(error("document-empty")),
    }
}

pub(crate) fn value_from_node(node: crate::loader::frontends::Node) -> Result<Value> {
    use crate::loader::frontends::{Scalar, Value as NodeValue};
    Ok(match node.value {
        NodeValue::Scalar(s) => match s {
            Scalar::Null => Value::Null,
            Scalar::Bool(v) => Value::Bool(v),
            Scalar::Str(v) => Value::String(v),
            Scalar::Int(v) => Value::Number(match i64::try_from(v) {
                Ok(v) => v.into(),
                Err(_) => u64::try_from(v)
                    .map_err(|_| error("document-number"))?
                    .into(),
            }),
            Scalar::Float(v) => Value::Number(
                serde_json::Number::from_f64(v).ok_or_else(|| error("document-number"))?,
            ),
        },
        NodeValue::Seq(items) => Value::Array(
            items
                .into_iter()
                .map(value_from_node)
                .collect::<Result<_>>()?,
        ),
        NodeValue::Map(items) => {
            let mut out = Map::new();
            for item in items {
                out.insert(item.key, value_from_node(item.value)?);
            }
            Value::Object(out)
        }
    })
}

pub fn decode(bytes: &[u8]) -> Result<Config> {
    let config: Config =
        serde_json::from_value(value(bytes)?).map_err(|_| error("config-invalid"))?;
    if config.schema != SCHEMA {
        return Err(Error::version("config-version"));
    }
    if config.components.len() > 64 {
        return Err(error("component-limit"));
    }
    if config.services.len() > 32 || config.services.keys().any(|s| !service_id(s)) {
        return Err(error("services-invalid"));
    }
    for source in config.services.values() {
        validate_source(source)?;
    }
    let mut paths = Vec::new();
    for (id, component) in &config.components {
        if !token(id)
            || !relative(&component.path)
            || component.target_version.as_ref().is_some_and(|v| !token(v))
            || component.rules.len() > 32
            || component
                .rules
                .iter()
                .any(|s| s.is_empty() || s.len() > 2048 || s.chars().any(char::is_control))
        {
            return Err(error("component-invalid"));
        }
        let path: std::path::PathBuf = Path::new(&component.path)
            .components()
            .filter(|p| matches!(p, PathComponent::Normal(_)))
            .collect();
        if paths
            .iter()
            .any(|p: &std::path::PathBuf| path.starts_with(p) || p.starts_with(&path))
        {
            return Err(error("component-overlap"));
        }
        paths.push(path);
        validate_source(&component.runtime)?;
        if let Some(binding) = &component.sql {
            if !super::sql::is_sql_service(&binding.service)
                || !config.services.contains_key(&binding.service)
                || !super::sql::valid_dialect(&binding.dialect)
            {
                return Err(error("sql-binding-invalid"));
            }
        }
    }
    Ok(config)
}

fn validate_source(source: &Source) -> Result<()> {
    match source {
        Source::Package(s) if s.is_empty() || s.len() > 2048 || s.chars().any(char::is_control) => {
            Err(error("source-invalid"))
        }
        Source::Executable(e)
            if e.command.is_empty()
                || e.command.len() > 16
                || e.command
                    .iter()
                    .any(|a| a.is_empty() || a.len() > 4096 || a.contains('\0')) =>
        {
            Err(error("command-invalid"))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_only_block_yaml_decodes_without_components_key() {
        let yaml = b"schema: lekalo/runtime-config/v1\nservices:\n  sql:\n    command:\n      - lekalo-sql\n";
        let config = decode(yaml).expect("services-only block YAML should decode");
        assert!(config.components.is_empty());
        assert_eq!(config.services.len(), 1);
    }
}
