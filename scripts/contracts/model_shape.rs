use crate::model_reference::{invalid, Checked};
use lekalo_contract_gates::{read_json_at, Result};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

pub(super) const FILE_KINDS: &[(&str, &[&str])] = &[
    ("project.yaml", &["project"]),
    ("module.yaml", &["module"]),
    (
        "entities.yaml",
        &["scalar", "enum", "value-object", "entity"],
    ),
    ("commands.yaml", &["command", "effect"]),
    ("queries.yaml", &["query"]),
    ("policies.yaml", &["policy"]),
    ("events.yaml", &["event"]),
    ("scenarios.yaml", &["scenario"]),
    ("bindings.yaml", &["endpoint", "target-binding"]),
];
const COMMON: &[&str] = &[
    "id",
    "kind",
    "version",
    "description",
    "derived_from",
    "visibility",
    "portability",
];

pub(super) struct Grammar {
    pub version: String,
    segment: Regex,
    reserved: BTreeSet<String>,
    namespaces: BTreeSet<String>,
    module: Regex,
    requirement: Regex,
    field: Regex,
    endpoint: Regex,
}

fn strings(value: &Value) -> Result<BTreeSet<String>> {
    Ok(serde_json::from_value(value.clone())?)
}

impl Grammar {
    pub(super) fn read(root: &Path) -> Result<Self> {
        let contract = read_json_at(root, "contracts/semantic-ids.v0.2.16.json")?;
        Ok(Self {
            version: contract["releaseBinding"]["modelSchemaSuccessor"]
                .as_str()
                .ok_or("semantic ID contract version")?
                .to_owned(),
            segment: Regex::new(
                contract["segment"]["pattern"]
                    .as_str()
                    .ok_or("semantic ID segment grammar")?,
            )?,
            reserved: strings(&contract["idClasses"]["projectId"]["reserved"])?,
            namespaces: strings(&contract["kindNamespaces"]["tokens"])?,
            module: Regex::new(r"^[a-z][a-z0-9_-]{0,62}$")?,
            requirement: Regex::new(r"^[A-Z0-9][A-Z0-9._-]{0,127}$")?,
            field: Regex::new(r"^[a-z][a-z0-9_]{0,63}$")?,
            endpoint: Regex::new(r"^(/[a-z0-9:_{}-]+)+$")?,
        })
    }

    fn segments<'a>(&self, id: Option<&'a Value>, at: &str) -> Checked<Vec<&'a str>> {
        let id = id
            .and_then(Value::as_str)
            .ok_or_else(|| invalid(["semantic-id.grammar", at]))?;
        let segments: Vec<_> = id.split('.').collect();
        if segments
            .iter()
            .any(|segment| !self.segment.is_match(segment))
        {
            return Err(invalid(["semantic-id.grammar", at]));
        }
        Ok(segments)
    }

    fn project_id(&self, id: Option<&Value>, at: &str) -> Checked<()> {
        let segments = self.segments(id, at)?;
        let [id] = segments.as_slice() else {
            return Err(invalid([
                "semantic-id.id-class",
                at,
                "single-segment-required",
            ]));
        };
        if self.reserved.contains(*id) {
            return Err(invalid(["semantic-id.reserved", at, &format!("id:{id}")]));
        }
        Ok(())
    }

    pub(super) fn symbol(&self, id: Option<&Value>, at: &str) -> Checked<()> {
        let segments = self.segments(id, at)?;
        if !matches!(segments.len(), 2 | 3) {
            return Err(invalid([
                "semantic-id.id-class",
                at,
                "two-or-three-segments-required",
            ]));
        }
        if segments.len() == 3 && !self.namespaces.contains(segments[1]) {
            return Err(invalid([
                "semantic-id.kind-namespace",
                at,
                &format!("value:{}", segments[1]),
            ]));
        }
        Ok(())
    }

    fn refs(&self, list: &Value, at: &str, minimum: usize) -> Checked<()> {
        let values = list
            .as_array()
            .filter(|values| values.len() >= minimum)
            .ok_or_else(|| invalid(["model.constraint", at, "list"]))?;
        for value in values {
            self.symbol(Some(value), at)?;
        }
        unique(values, at)
    }

    fn type_expression(&self, value: &Value, depth: usize, at: &str) -> Checked<()> {
        if depth > 4 {
            return Err(invalid(["model.type-expression", at, "depth"]));
        }
        let object = value
            .as_object()
            .ok_or_else(|| invalid(["model.type-expression", at]))?;
        if object.len() != 1 {
            return Err(invalid([
                "model.type-expression",
                at,
                "exactly-one-wrapper",
            ]));
        }
        let (wrapper, contents) = object.iter().next().expect("single type wrapper");
        match wrapper.as_str() {
            "ref" => self.symbol(Some(contents), at),
            "list" | "optional" => self.type_expression(contents, depth + 1, at),
            _ => Err(invalid(["model.type-expression", at, "wrapper:unknown"])),
        }
    }

    fn fields(&self, fields: &Value, at: &str) -> Checked<()> {
        let fields = nonempty(fields, at, "fields")?;
        let mut names = BTreeSet::new();
        for (index, field) in fields.iter().enumerate() {
            let indexed = format!("{at}/fields[{index}]");
            closed(
                field,
                &["name", "type", "required", "description"],
                &indexed,
            )?;
            let name = matches(&field["name"], &self.field, &indexed)?;
            let field_at = format!("{at}/fields:{name}");
            self.type_expression(&field["type"], 1, &field_at)?;
            if field
                .get("required")
                .is_some_and(|required| required != true)
            {
                return Err(invalid([
                    "model.constraint",
                    &field_at,
                    "required-must-be-true",
                ]));
            }
            optional_text(field, "description", &field_at)?;
            if !names.insert(name) {
                return Err(invalid([
                    "model.constraint",
                    &field_at,
                    &format!("duplicate-field:{name}"),
                ]));
            }
        }
        Ok(())
    }

    fn registry(&self, registry: &Value, at: &str) -> Checked<()> {
        closed(registry, &["rename_history", "tombstones"], at)?;
        if registry.as_object().expect("checked registry").is_empty() {
            return Err(invalid(["model.constraint", at, "non-empty-registry"]));
        }
        for group in ["rename_history", "tombstones"] {
            let Some(entries) = registry.get(group) else {
                continue;
            };
            for (index, entry) in nonempty(entries, at, group)?.iter().enumerate() {
                let at = format!("{at}/{group}[{index}]");
                if group == "rename_history" {
                    self.rename_row(entry, &at)?;
                } else {
                    self.tombstone_row(entry, &at)?;
                }
            }
        }
        Ok(())
    }

    fn rename_row(&self, entry: &Value, at: &str) -> Checked<()> {
        closed(
            entry,
            &["from", "to", "definition_version", "same_identity", "note"],
            at,
        )?;
        required(entry, &["from", "to", "definition_version"], at)?;
        self.symbol(entry.get("from"), at)?;
        self.symbol(entry.get("to"), at)?;
        positive_integer(&entry["definition_version"], "definition_version", at)?;
        if entry
            .get("same_identity")
            .is_some_and(|value| value != true)
        {
            return Err(invalid(["model.constraint", at, "same_identity"]));
        }
        optional_text(entry, "note", at)
    }

    fn tombstone_row(&self, entry: &Value, at: &str) -> Checked<()> {
        closed(entry, &["id", "reason", "replaced_by", "since"], at)?;
        required(entry, &["id", "reason", "since"], at)?;
        self.symbol(entry.get("id"), at)?;
        choice(entry.get("reason"), &["replaced", "deleted"], at)?;
        positive_integer(&entry["since"], "since", at)?;
        if entry["reason"] == "replaced" {
            required(entry, &["replaced_by"], at)?;
            self.symbol(entry.get("replaced_by"), at)?;
        } else if entry.get("replaced_by").is_some() {
            return Err(invalid([
                "semantic-id.tombstone-replaced-by-forbidden",
                at,
                &format!("id:{}", string(entry, "id")),
            ]));
        }
        Ok(())
    }

    fn definition(&self, definition: &Value, at: &str, allowed: &[&str]) -> Checked<()> {
        if !definition.is_object() {
            return Err(invalid(["model.shape", at]));
        }
        required(definition, &["id", "kind", "version"], at)?;
        let kind = definition["kind"].as_str().unwrap_or_default();
        let Some((specific, mandatory)) = kind_fields(kind) else {
            return Err(invalid([
                "model.constraint",
                at,
                &format!("kind:{}", reason_value(definition.get("kind"))),
            ]));
        };
        let history: &[&str] = if is_symbol(kind) {
            &["renamed_from"]
        } else {
            &[]
        };
        closed(definition, &[COMMON, specific, history].concat(), at)?;
        if !allowed.contains(&kind) {
            return Err(invalid([
                "model.kind-not-allowed-in-file",
                at,
                &format!("kind:{kind}"),
            ]));
        }
        required(definition, mandatory, at)?;
        if is_symbol(kind) {
            self.symbol(definition.get("id"), at)?;
        } else {
            self.project_id(definition.get("id"), at)?;
        }
        positive_integer(&definition["version"], "version", at)?;
        optional_text(definition, "description", at)?;
        if let Some(derived) = definition.get("derived_from") {
            let list = derived
                .as_array()
                .filter(|values| values.iter().all(Value::is_string))
                .ok_or_else(|| invalid(["model.constraint", at, "derived_from"]))?;
            for requirement in list {
                matches(requirement, &self.requirement, at)?;
            }
            unique(list, at)?;
        }
        if let Some(value) = definition.get("visibility") {
            choice(Some(value), &["module", "project"], at)?;
        }
        if let Some(value) = definition.get("portability") {
            choice(Some(value), &["portable", "target-specific"], at)?;
        }
        if let Some(renamed) = definition.get("renamed_from") {
            let list = nonempty(renamed, at, "renamed_from")?;
            for id in list {
                self.symbol(Some(id), at)?;
            }
            unique(list, at)?;
        }
        self.kind_fields(definition, kind, at)
    }

    fn kind_fields(&self, doc: &Value, kind: &str, at: &str) -> Checked<()> {
        match kind {
            "project" => {
                if let Some(registry) = doc.get("id_registry") {
                    self.registry(registry, &format!("{at}/id_registry"))?;
                }
            }
            "module" => {
                if let Some(imports) = doc.get("imports") {
                    let list = imports
                        .as_array()
                        .ok_or_else(|| invalid(["model.constraint", at, "imports"]))?;
                    for id in list {
                        self.project_id(Some(id), at)?;
                    }
                    unique(list, at)?;
                }
            }
            "scalar" => choice(
                doc.get("base"),
                &[
                    "string", "number", "boolean", "date", "datetime", "uuid", "uri",
                ],
                at,
            )?,
            "enum" => self.enum_values(&doc["values"], at)?,
            "value-object" => self.fields(&doc["fields"], at)?,
            "entity" => self.entity(doc, at)?,
            "command" => {
                if let Some(fields) = doc.get("input") {
                    self.fields(fields, at)?;
                }
                if let Some(effects) = doc.get("effects") {
                    self.refs(effects, at, 0)?;
                }
            }
            "query" => {
                self.refs(&doc["reads"], at, 1)?;
                if let Some(returns) = doc.get("returns") {
                    self.type_expression(returns, 1, at)?;
                }
            }
            "policy" => {
                self.refs(&doc["applies_to"], at, 1)?;
                choice(doc.get("decision"), &["allow", "deny"], at)?;
            }
            "event" => {
                if let Some(fields) = doc.get("payload") {
                    self.fields(fields, at)?;
                }
            }
            "effect" => {
                choice(doc.get("operation"), &["create", "update", "delete"], at)?;
                self.symbol(doc.get("entity"), at)?;
                if let Some(emits) = doc.get("emits") {
                    self.refs(emits, at, 0)?;
                }
            }
            "endpoint" => {
                self.symbol(doc.get("invokes"), at)?;
                choice(
                    doc.get("method"),
                    &["GET", "POST", "PUT", "PATCH", "DELETE"],
                    at,
                )?;
                if !doc["path"]
                    .as_str()
                    .is_some_and(|path| path.len() <= 512 && self.endpoint.is_match(path))
                {
                    return Err(invalid(["model.constraint", at, "path"]));
                }
            }
            "scenario" => {
                if !bounded_text(&doc["summary"]) {
                    return Err(invalid(["model.constraint", at, "summary"]));
                }
                if let Some(covers) = doc.get("covers") {
                    self.refs(covers, at, 0)?;
                }
            }
            "target-binding" => {
                matches(&doc["target"], &self.module, at)?;
            }
            _ => unreachable!("checked definition kind"),
        }
        Ok(())
    }

    fn enum_values(&self, values: &Value, at: &str) -> Checked<()> {
        let mut seen = BTreeSet::new();
        for (index, entry) in nonempty(values, at, "values")?.iter().enumerate() {
            let indexed = format!("{at}/values[{index}]");
            closed(entry, &["value", "description"], &indexed)?;
            let value = matches(&entry["value"], &self.field, &indexed)?;
            let value_at = format!("{at}/values:{value}");
            optional_text(entry, "description", &value_at)?;
            if !seen.insert(value) {
                return Err(invalid([
                    "model.constraint",
                    &value_at,
                    &format!("duplicate:{value}"),
                ]));
            }
        }
        Ok(())
    }

    fn entity(&self, doc: &Value, at: &str) -> Checked<()> {
        self.fields(&doc["fields"], at)?;
        let identity = nonempty(&doc["identity"], at, "identity")?;
        for name in identity {
            matches(name, &self.field, at)?;
        }
        unique(identity, at)?;
        let names: BTreeSet<_> = rows(doc, "fields")
            .iter()
            .map(|field| string(field, "name"))
            .collect();
        for item in identity {
            let name = item.as_str().expect("checked identity field");
            if !names.contains(name) {
                return Err(invalid([
                    "model.identity-field-missing",
                    at,
                    &format!("field:{name}"),
                ]));
            }
        }
        Ok(())
    }

    pub(super) fn document(
        &self,
        document: &Value,
        logical: &str,
        allowed: &[&str],
    ) -> Checked<()> {
        closed(document, &["schema_version", "definitions"], logical)?;
        if document["schema_version"] != self.version {
            return Err(invalid([
                "model.schema-version",
                logical,
                &format!("value:{}", reason_value(document.get("schema_version"))),
            ]));
        }
        let definitions = document["definitions"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or_else(|| invalid(["model.shape", logical, "definitions"]))?;
        if (logical.ends_with("project.yaml") || logical.ends_with("module.yaml"))
            && definitions.len() != 1
        {
            return Err(invalid(["model.shape", logical, "single-definition"]));
        }
        for (index, definition) in definitions.iter().enumerate() {
            self.definition(definition, &format!("{logical}[{index}]"), allowed)?;
        }
        Ok(())
    }
}

fn kind_fields(kind: &str) -> Option<(&'static [&'static str], &'static [&'static str])> {
    Some(match kind {
        "project" => (&["id_registry"], &[]),
        "module" => (&["imports"], &[]),
        "scalar" => (&["base"], &["base"]),
        "enum" => (&["values"], &["values"]),
        "value-object" => (&["fields"], &["fields"]),
        "entity" => (&["fields", "identity"], &["fields", "identity"]),
        "command" => (&["input", "effects"], &[]),
        "query" => (&["reads", "returns"], &["reads"]),
        "policy" => (&["applies_to", "decision"], &["applies_to", "decision"]),
        "event" => (&["payload"], &[]),
        "effect" => (&["operation", "entity", "emits"], &["operation", "entity"]),
        "endpoint" => (
            &["invokes", "method", "path"],
            &["invokes", "method", "path"],
        ),
        "scenario" => (&["summary", "covers"], &["summary"]),
        "target-binding" => (&["target"], &["target"]),
        _ => return None,
    })
}

pub(super) fn is_symbol(kind: &str) -> bool {
    !matches!(kind, "project" | "module")
}

pub(super) fn string<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().expect("checked model string")
}

pub(super) fn number(value: &Value, key: &str) -> f64 {
    value[key].as_f64().expect("checked model number")
}

pub(super) fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn required(value: &Value, fields: &[&str], at: &str) -> Checked<()> {
    for field in fields {
        if value.get(field).is_none() {
            return Err(invalid([
                "model.field-missing",
                at,
                &format!("field:{field}"),
            ]));
        }
    }
    Ok(())
}

fn closed(value: &Value, fields: &[&str], at: &str) -> Checked<()> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid(["model.shape", at]))?;
    if object.keys().any(|field| !fields.contains(&field.as_str())) {
        return Err(invalid(["model.field-unknown", at, "field:unknown"]));
    }
    Ok(())
}

fn choice(value: Option<&Value>, allowed: &[&str], at: &str) -> Checked<()> {
    if !value
        .and_then(Value::as_str)
        .is_some_and(|token| allowed.contains(&token))
    {
        return Err(invalid([
            "model.constraint",
            at,
            &format!("value:{}", reason_value(value)),
        ]));
    }
    Ok(())
}

fn reason_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(_)) => "string".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Array(_)) => "array".into(),
        Some(Value::Object(_)) => "object".into(),
        Some(Value::Number(value)) => value
            .as_f64()
            .map(|number| number.to_string())
            .unwrap_or_default(),
        Some(Value::Bool(value)) => value.to_string(),
        None => "undefined".into(),
    }
}

fn bounded_text(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|value| !value.is_empty() && value.chars().count() <= 2000)
}

fn optional_text(value: &Value, field: &str, at: &str) -> Checked<()> {
    if value.get(field).is_some_and(|text| !bounded_text(text)) {
        return Err(invalid(["model.constraint", at, field]));
    }
    Ok(())
}

fn positive_integer(value: &Value, field: &str, at: &str) -> Checked<()> {
    if !value
        .as_f64()
        .is_some_and(|number| number >= 1.0 && number.fract() == 0.0)
    {
        return Err(invalid(["model.constraint", at, field]));
    }
    Ok(())
}

fn matches<'a>(value: &'a Value, pattern: &Regex, at: &str) -> Checked<&'a str> {
    value
        .as_str()
        .filter(|value| pattern.is_match(value))
        .ok_or_else(|| invalid(["model.constraint", at]))
}

fn nonempty<'a>(value: &'a Value, at: &str, field: &str) -> Checked<&'a [Value]> {
    value
        .as_array()
        .filter(|values| !values.is_empty())
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(["model.constraint", at, field]))
}

fn unique(values: &[Value], at: &str) -> Checked<()> {
    let mut seen = BTreeSet::new();
    for value in values {
        let value = value.as_str().expect("checked list item");
        if !seen.insert(value) {
            return Err(invalid([
                "model.constraint",
                at,
                &format!("duplicate:{value}"),
            ]));
        }
    }
    Ok(())
}
