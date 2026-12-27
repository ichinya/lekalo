use crate::{referenced_defs, DIALECT};
use lekalo_contract_gates::diagnostic_registry::{entries, id, union, Registry};
use lekalo_contract_gates::Result;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

pub(super) const VERSION: &str = "0.8.0";
pub(super) const REGISTRY_PATH: &str = "contracts/diagnostic-registry.v0.8.0.json";
pub(super) const REGISTRY_SCHEMA: &str = "diagnostic-registry.schema.v0.8.0.json";

#[derive(Deserialize)]
pub(super) struct Recipes {
    definitions: Value,
    shapes: Map<String, Value>,
    rules: Vec<(String, String, String)>,
}

impl Recipes {
    pub(super) fn load() -> Result<Self> {
        Ok(serde_json::from_str(include_str!(
            "managed_schema_recipes.json"
        ))?)
    }

    pub(super) fn families(&self) -> impl Iterator<Item = &str> {
        self.shapes.keys().map(String::as_str)
    }

    pub(super) fn registry(&self, predecessor: &Value, successor: &Value) -> Result<Value> {
        union(predecessor, successor)?;
        let originals = entries(predecessor);
        if originals.len() < 500 {
            return Err("predecessor registry shrank".into());
        }
        let previous_ids = originals.iter().map(id).collect::<BTreeSet<_>>();
        let mut rows = originals.to_vec();
        rows.extend(
            entries(successor)
                .iter()
                .filter(|entry| {
                    let id = id(entry);
                    !previous_ids.contains(id) && !id.starts_with("managed.")
                })
                .cloned(),
        );
        let data_fields = ["module", "target", "requirement", "path", "pin", "reason"]
            .map(|name| json!({"name":name,"type":"token"}));
        for (index, (suffix, status, message)) in self.rules.iter().enumerate() {
            let id = format!("managed.{suffix}");
            rows.push(json!({
                "id": id,
                "code": format!("LEK-MGD-{:03}", index + 1),
                "category": "infrastructure",
                "default_severity": "error",
                "allowed_statuses": [status],
                "message_id": id,
                "default_message": message,
                "location_requirement": "none",
                "data_fields": data_fields,
                "allowed_fix_ids": [],
                "lifecycle": "active",
            }));
        }
        rows.sort_by(|left, right| id(left).cmp(id(right)));
        let mut registry = successor.clone();
        registry["schema_version"] = json!(format!("lekalo/diagnostic-registry/v{VERSION}"));
        registry["identity"] = json!(format!("dev.lekalo.diagnostic-registry@{VERSION}"));
        registry["registry_version"] = json!(VERSION);
        registry["entries"] = json!(rows);
        union(predecessor, &registry)?;
        Ok(registry)
    }

    fn schema(&self, family: &str, members: &Value) -> Result<Value> {
        let mut properties = Map::new();
        properties.insert(
            "schemaVersion".into(),
            json!({"const":format!("lekalo/{family}/v{VERSION}")}),
        );
        properties.insert(
            "identity".into(),
            json!({"const":format!("dev.lekalo.{family}@{VERSION}")}),
        );
        properties.extend(
            members
                .as_object()
                .ok_or("managed shape must declare object properties")?
                .clone(),
        );
        let required = properties
            .keys()
            .filter(|name| family != "managed-ownership" || *name != "inputs")
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut schema = json!({
            "$schema": DIALECT,
            "$id": format!("dev.lekalo.{family}-schema@{VERSION}"),
            "title": format!("Lekalo {family} {VERSION}"),
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        });
        let mut definitions = referenced_defs(&schema["properties"], &self.definitions)?;
        definitions.sort_keys();
        schema["$defs"] = json!(definitions);
        Ok(schema)
    }

    pub(super) fn generate(&self, root: &Path, registry: &Registry, check: bool) -> Result<usize> {
        let mut artifacts = vec![(
            REGISTRY_PATH.to_owned(),
            self.registry(&registry.predecessor, &registry.successor)?,
        )];
        for (family, members) in &self.shapes {
            artifacts.push((
                format!("contracts/{family}.schema.v{VERSION}.json"),
                self.schema(family, members)?,
            ));
        }
        for (path, document) in &artifacts {
            let file = root.join(path);
            let expected = serde_json::to_string_pretty(document)? + "\n";
            if check {
                if fs::read(&file)? != expected.as_bytes() {
                    return Err(format!("contract drift: {path}").into());
                }
            } else {
                fs::write(file, expected)?;
            }
        }
        Ok(artifacts.len())
    }
}

pub(super) fn generate(root: &Path, check: bool) -> Result<Value> {
    let artifacts = Recipes::load()?.generate(root, &Registry::load_at(root)?, check)?;
    Ok(json!({"ok":true, "check":check, "artifacts":artifacts, "version":VERSION}))
}
