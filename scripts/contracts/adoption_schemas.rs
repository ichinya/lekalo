use crate::DIALECT;
use lekalo_contract_gates::{unique_json, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::{fs, io};

const SHAPES: &str = "scripts/contracts/adoption_schema_shapes.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shapes {
    version: String,
    definitions: Map<String, Value>,
    families: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Family {
    title: String,
    description: String,
    properties: Value,
    required: Vec<String>,
    deletable_write_actions: Option<Vec<String>>,
    #[serde(default)]
    extra_definitions: Map<String, Value>,
}

// Inline shared authoring fragments while retaining the published schema's
// own $ref keywords and insertion order.
fn expand(
    shape: &Value,
    definitions: &Map<String, Value>,
    resolving: &mut BTreeSet<String>,
) -> Result<Value> {
    Ok(match shape {
        Value::Array(values) => Value::Array(
            values
                .iter()
                .map(|value| expand(value, definitions, resolving))
                .collect::<Result<_>>()?,
        ),
        Value::Object(object) => {
            if let Some(reference) = object.get("$inline") {
                let name = reference
                    .as_str()
                    .filter(|_| object.len() == 1)
                    .ok_or("An adoption fragment reference must contain only a string $inline")?;
                let definition = definitions
                    .get(name)
                    .ok_or_else(|| format!("Unknown adoption fragment {name}"))?;
                if !resolving.insert(name.to_owned()) {
                    return Err(format!("Cyclic adoption fragment {name}").into());
                }
                let expanded = expand(definition, definitions, resolving)?;
                resolving.remove(name);
                expanded
            } else {
                Value::Object(
                    object
                        .iter()
                        .map(|(key, value)| {
                            Ok((key.clone(), expand(value, definitions, resolving)?))
                        })
                        .collect::<Result<_>>()?,
                )
            }
        }
        _ => shape.clone(),
    })
}

impl Shapes {
    fn outputs(self) -> Result<Vec<(String, String)>> {
        let version = &self.version;
        if version.split('.').count() != 3
            || !version.split('.').all(|segment| {
                !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit())
            })
        {
            return Err("Invalid adoption schema version".into());
        }
        let common = expand(
            &json!(self.definitions),
            &self.definitions,
            &mut BTreeSet::new(),
        )?;
        let mut outputs = Vec::new();
        for (slug, shape) in self.families {
            if slug.is_empty()
                || !slug
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'-')
            {
                return Err(format!("Invalid adoption schema family {slug}").into());
            }
            let filename = format!("adoption-{slug}.schema.v{version}.json");
            let path = format!("contracts/{filename}");
            let family: Family = serde_json::from_value(shape)?;
            let mut props = json!({
                "schema_version": {"const": format!("lekalo/adoption-{slug}/v{version}")},
                "identity": {"const": format!("dev.lekalo.adoption-{slug}@{version}")}
            });
            let expanded = expand(&family.properties, &self.definitions, &mut BTreeSet::new())?;
            props.as_object_mut().unwrap().extend(
                expanded
                    .as_object()
                    .ok_or("Adoption properties must be an object")?
                    .clone(),
            );
            let required = ["schema_version".to_owned(), "identity".to_owned()]
                .into_iter()
                .chain(family.required)
                .collect::<Vec<_>>();
            let mut definitions = common.clone();
            if !family.extra_definitions.is_empty() {
                let extras = expand(
                    &Value::Object(family.extra_definitions),
                    &self.definitions,
                    &mut BTreeSet::new(),
                )?;
                definitions
                    .as_object_mut()
                    .unwrap()
                    .extend(extras.as_object().unwrap().clone());
            }
            if let Some(actions) = family.deletable_write_actions {
                let mut write = definitions["writeEntry"].clone();
                let action = write
                    .pointer_mut("/properties/action")
                    .ok_or("No shared writeEntry action")?;
                *action = json!({"enum":actions});
                definitions["writeEntryDeletable"] = write;
            }
            let description = format!(
                "Issue #136 scoped brownfield adoption, selective refactoring, and hybrid mode. \
                Closed Draft 2020-12 contract at the {version} product generation; the exact discriminator is lekalo/adoption-{{family}}/v{version} and the schema identity is dev.lekalo.adoption-{{family}}@{version}. {}",
                family.description
            );
            let schema = json!({
                "$schema": DIALECT,
                "$id": format!("https://dev.lekalo/{slug}.schema.v{version}.json"),
                "title": format!("Lekalo adoption {} (v{version})",family.title),
                "description": description,
                "type":"object", "additionalProperties": false, "unevaluatedProperties": false,
                "required": required, "properties": props, "$defs": definitions,
            });
            outputs.push((path, serde_json::to_string_pretty(&schema)? + "\n"));
        }
        Ok(outputs)
    }
}

pub fn generate(root: &Path, check: bool) -> Result<Value> {
    let source = fs::read_to_string(root.join(SHAPES))?;
    let shapes: Shapes = serde_json::from_value(unique_json::parse(&source)?)?;
    let outputs = shapes.outputs()?;
    if !check {
        for (path, body) in &outputs {
            fs::write(root.join(path), body)?;
        }
        return Ok(
            json!({"ok":true,"wrote":outputs.iter().map(|(path,_)|path).collect::<Vec<_>>()}),
        );
    }
    let mut drift = Vec::new();
    for (path, body) in &outputs {
        match fs::read(root.join(path)) {
            Ok(actual) if actual == body.as_bytes() => (),
            Ok(_) => drift.push(format!("{path}: drift")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                drift.push(format!("{path}: missing"))
            }
            Err(error) => return Err(format!("{path}: {error}").into()),
        }
    }
    if !drift.is_empty() {
        return Err(serde_json::to_string_pretty(
            &json!({"ok":false,"reason":"contract-drift","detail":drift}),
        )?
        .into());
    }
    Ok(json!({"ok":true,"checked":outputs.len()}))
}
