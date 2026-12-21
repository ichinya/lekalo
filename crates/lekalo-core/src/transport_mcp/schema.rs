//! Provable bounded JSON Schema subset for MCP tool input and structured
//! output contracts (issue #187, ADR-0051).
//!
//! Unknown or unsupported JSON Schema keywords (`$ref`, `$defs`, `allOf`,
//! `anyOf`, `oneOf`, `not`, `if`/`then`/`else`, `patternProperties`,
//! `pattern`, `unevaluatedProperties`, `prefixItems`, etc.) explicitly
//! refuse as `transport.capability-unsatisfied` (`schema-construct-unsupported`)
//! and never degrade to unconstrained success.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::diagnostics::DiagnosticSet;
use crate::ir::{Definition, ScalarBase, TypeRef};
use crate::transport_http;

use super::version::{MAX_SCHEMA_DEPTH, MAX_SCHEMA_ENUM, MAX_SCHEMA_NODES, MAX_SCHEMA_PROPERTIES};

/// Capability id reported when an unsupported JSON Schema construct is used.
pub const SCHEMA_CAPABILITY: &str = "mcp.json-schema.bounded";

/// Closed JSON Schema primitive types admitted by the bounded subset.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum SchemaType {
    Object,
    Array,
    String,
    Integer,
    Number,
    Boolean,
    Null,
}

impl SchemaType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Array => "array",
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Null => "null",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "object" => Self::Object,
            "array" => Self::Array,
            "string" => Self::String,
            "integer" => Self::Integer,
            "number" => Self::Number,
            "boolean" => Self::Boolean,
            "null" => Self::Null,
            _ => return None,
        })
    }
}

/// Closed string format tokens admitted by the bounded subset.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum SchemaFormat {
    DateTime,
    Date,
    Uuid,
    Email,
    Uri,
}

impl SchemaFormat {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DateTime => "date-time",
            Self::Date => "date",
            Self::Uuid => "uuid",
            Self::Email => "email",
            Self::Uri => "uri",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "date-time" => Self::DateTime,
            "date" => Self::Date,
            "uuid" => Self::Uuid,
            "email" => Self::Email,
            "uri" => Self::Uri,
            _ => return None,
        })
    }
}

/// One validated, closed, bounded JSON Schema node.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundedSchema {
    pub schema_type: SchemaType,
    pub properties: BTreeMap<String, BoundedSchema>,
    pub required: BTreeSet<String>,
    pub additional_properties_false: bool,
    pub items: Option<Box<BoundedSchema>>,
    pub enum_values: Option<Vec<Value>>,
    pub const_value: Option<Value>,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub minimum: Option<f64>,
    pub maximum: Option<f64>,
    pub min_items: Option<u64>,
    pub max_items: Option<u64>,
    pub format: Option<SchemaFormat>,
    pub description: Option<String>,
    pub default: Option<Value>,
}

const ALLOWED_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "minItems",
    "maxItems",
    "format",
    "description",
    "default",
];

fn unsupported_keyword(subject: &str, keyword: &str) -> DiagnosticSet {
    transport_http::rule_set(
        "transport.capability-unsatisfied",
        "schema-construct-unsupported",
        Some(&format!("{subject}:{keyword}")),
    )
}

fn unconstrained(subject: &str) -> DiagnosticSet {
    transport_http::rule_set(
        "transport.contract-invalid",
        "schema-unconstrained",
        Some(subject),
    )
}

fn schema_invalid(subject: &str) -> DiagnosticSet {
    transport_http::rule_set(
        "transport.contract-invalid",
        "schema-invalid",
        Some(subject),
    )
}

impl BoundedSchema {
    /// Parse a root object schema (`inputSchema` or `result.structured.schema`).
    pub fn parse_root_object(value: &Value, subject: &str) -> Result<Self, DiagnosticSet> {
        let mut count = 0usize;
        let schema = Self::parse_node(value, subject, 0, &mut count)?;
        if schema.schema_type != SchemaType::Object {
            return Err(schema_invalid(subject));
        }
        Ok(schema)
    }

    fn parse_node(
        value: &Value,
        subject: &str,
        depth: usize,
        count: &mut usize,
    ) -> Result<Self, DiagnosticSet> {
        if depth > MAX_SCHEMA_DEPTH {
            return Err(schema_invalid(subject));
        }
        *count += 1;
        if *count > MAX_SCHEMA_NODES {
            return Err(schema_invalid(subject));
        }
        let Some(object) = value.as_object() else {
            return Err(unconstrained(subject));
        };
        if object.is_empty() {
            return Err(unconstrained(subject));
        }
        for key in object.keys() {
            if !ALLOWED_KEYWORDS.contains(&key.as_str()) {
                return Err(unsupported_keyword(subject, key));
            }
        }
        let Some(type_val) = object.get("type") else {
            return Err(unconstrained(subject));
        };
        let Some(type_str) = type_val.as_str() else {
            // Union type arrays like ["string", "null"] are outside the closed subset.
            return Err(unsupported_keyword(subject, "type-union"));
        };
        let Some(schema_type) = SchemaType::parse(type_str) else {
            return Err(unsupported_keyword(subject, type_str));
        };

        let mut properties = BTreeMap::new();
        let mut required = BTreeSet::new();
        let mut additional_properties_false = false;
        let mut items = None;

        if schema_type == SchemaType::Object {
            match object.get("additionalProperties") {
                Some(Value::Bool(false)) => additional_properties_false = true,
                Some(Value::Bool(true)) | None => return Err(unconstrained(subject)),
                Some(_) => return Err(unsupported_keyword(subject, "additionalProperties")),
            }
            let Some(props_val) = object.get("properties") else {
                return Err(unconstrained(subject));
            };
            let Some(props_map) = props_val.as_object() else {
                return Err(schema_invalid(subject));
            };
            if props_map.len() > MAX_SCHEMA_PROPERTIES {
                return Err(schema_invalid(subject));
            }
            for (prop_name, prop_val) in props_map {
                if !is_valid_property_name(prop_name) {
                    return Err(schema_invalid(subject));
                }
                let child = Self::parse_node(prop_val, subject, depth + 1, count)?;
                properties.insert(prop_name.clone(), child);
            }
            if let Some(req_val) = object.get("required") {
                let Some(req_arr) = req_val.as_array() else {
                    return Err(schema_invalid(subject));
                };
                if req_arr.len() > MAX_SCHEMA_PROPERTIES {
                    return Err(schema_invalid(subject));
                }
                for item in req_arr {
                    let Some(name) = item.as_str() else {
                        return Err(schema_invalid(subject));
                    };
                    if !properties.contains_key(name) || !required.insert(name.to_owned()) {
                        return Err(schema_invalid(subject));
                    }
                }
            }
        } else if object.contains_key("properties")
            || object.contains_key("required")
            || object.contains_key("additionalProperties")
        {
            return Err(schema_invalid(subject));
        }

        if schema_type == SchemaType::Array {
            let Some(items_val) = object.get("items") else {
                return Err(unconstrained(subject));
            };
            if !items_val.is_object() {
                return Err(unsupported_keyword(subject, "items"));
            }
            items = Some(Box::new(Self::parse_node(
                items_val,
                subject,
                depth + 1,
                count,
            )?));
        } else if object.contains_key("items")
            || object.contains_key("minItems")
            || object.contains_key("maxItems")
        {
            return Err(schema_invalid(subject));
        }

        let min_length = parse_opt_u64(object.get("minLength"), subject)?;
        let max_length = parse_opt_u64(object.get("maxLength"), subject)?;
        if (min_length.is_some() || max_length.is_some()) && schema_type != SchemaType::String {
            return Err(schema_invalid(subject));
        }
        if let (Some(lo), Some(hi)) = (min_length, max_length) {
            if lo > hi {
                return Err(schema_invalid(subject));
            }
        }

        let minimum = parse_opt_f64(object.get("minimum"), subject)?;
        let maximum = parse_opt_f64(object.get("maximum"), subject)?;
        if (minimum.is_some() || maximum.is_some())
            && !matches!(schema_type, SchemaType::Integer | SchemaType::Number)
        {
            return Err(schema_invalid(subject));
        }
        if let (Some(lo), Some(hi)) = (minimum, maximum) {
            if lo > hi {
                return Err(schema_invalid(subject));
            }
        }

        let min_items = parse_opt_u64(object.get("minItems"), subject)?;
        let max_items = parse_opt_u64(object.get("maxItems"), subject)?;
        if let (Some(lo), Some(hi)) = (min_items, max_items) {
            if lo > hi {
                return Err(schema_invalid(subject));
            }
        }

        let format = match object.get("format") {
            None => None,
            Some(Value::String(text)) => {
                if schema_type != SchemaType::String {
                    return Err(schema_invalid(subject));
                }
                Some(
                    SchemaFormat::parse(text)
                        .ok_or_else(|| unsupported_keyword(subject, &format!("format:{text}")))?,
                )
            }
            Some(_) => return Err(schema_invalid(subject)),
        };

        let description = match object.get("description") {
            None => None,
            Some(Value::String(text)) if !text.is_empty() && text.len() <= 512 => {
                Some(text.clone())
            }
            Some(_) => return Err(schema_invalid(subject)),
        };

        let enum_values = match object.get("enum") {
            None => None,
            Some(Value::Array(arr)) if !arr.is_empty() && arr.len() <= MAX_SCHEMA_ENUM => {
                let mut seen = BTreeSet::new();
                for entry in arr {
                    if !value_matches_scalar_type(entry, schema_type) {
                        return Err(schema_invalid(subject));
                    }
                    let key = serde_json::to_string(entry).unwrap_or_default();
                    if !seen.insert(key) {
                        return Err(schema_invalid(subject));
                    }
                }
                Some(arr.clone())
            }
            Some(_) => return Err(schema_invalid(subject)),
        };

        let const_value = match object.get("const") {
            None => None,
            Some(val) => {
                if !value_matches_scalar_type(val, schema_type) {
                    return Err(schema_invalid(subject));
                }
                Some(val.clone())
            }
        };

        let default = match object.get("default") {
            None => None,
            Some(val) => {
                if !value_matches_type(val, schema_type) {
                    return Err(schema_invalid(subject));
                }
                Some(val.clone())
            }
        };

        Ok(Self {
            schema_type,
            properties,
            required,
            additional_properties_false,
            items,
            enum_values,
            const_value,
            min_length,
            max_length,
            minimum,
            maximum,
            min_items,
            max_items,
            format,
            description,
            default,
        })
    }

    /// Resolve a dotted wire property path (`task_id` or `filter.status`)
    /// inside an object schema, returning the leaf schema and whether every
    /// segment along the path is marked required.
    pub fn resolve_wire_path(&self, path: &str) -> Option<(&BoundedSchema, bool)> {
        let mut current = self;
        let mut all_required = true;
        for segment in path.split('.') {
            if current.schema_type != SchemaType::Object {
                return None;
            }
            all_required &= current.required.contains(segment);
            current = current.properties.get(segment)?;
        }
        Some((current, all_required))
    }

    /// Check whether this bounded JSON Schema node is type-compatible with a
    /// Model `TypeRef` resolved against the compiled project's symbol table.
    pub fn is_compatible_with_model_type(
        &self,
        type_ref: &TypeRef,
        symbols: &BTreeMap<&str, &Definition>,
    ) -> bool {
        match type_ref {
            TypeRef::Optional(inner) => self.is_compatible_with_model_type(inner, symbols),
            TypeRef::List(inner) => {
                self.schema_type == SchemaType::Array
                    && self
                        .items
                        .as_deref()
                        .is_some_and(|item| item.is_compatible_with_model_type(inner, symbols))
            }
            TypeRef::Ref(symbol) => match symbols.get(symbol.as_str()) {
                Some(Definition::Scalar(scalar)) => match scalar.base {
                    ScalarBase::String
                    | ScalarBase::Date
                    | ScalarBase::Datetime
                    | ScalarBase::Uuid
                    | ScalarBase::Uri => self.schema_type == SchemaType::String,
                    ScalarBase::Integer => self.schema_type == SchemaType::Integer,
                    ScalarBase::Number => {
                        matches!(self.schema_type, SchemaType::Number | SchemaType::Integer)
                    }
                    ScalarBase::Boolean => self.schema_type == SchemaType::Boolean,
                },
                Some(Definition::Enum(_)) => matches!(
                    self.schema_type,
                    SchemaType::String
                        | SchemaType::Integer
                        | SchemaType::Number
                        | SchemaType::Boolean
                ),
                Some(Definition::ValueObject(_) | Definition::Entity(_)) => {
                    self.schema_type == SchemaType::Object
                }
                _ => false,
            },
        }
    }

    /// Render deterministically to a sorted `serde_json::Value`.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        if self.additional_properties_false {
            map.insert("additionalProperties".to_owned(), Value::Bool(false));
        }
        if let Some(val) = &self.const_value {
            map.insert("const".to_owned(), val.clone());
        }
        if let Some(val) = &self.default {
            map.insert("default".to_owned(), val.clone());
        }
        if let Some(desc) = &self.description {
            map.insert("description".to_owned(), Value::String(desc.clone()));
        }
        if let Some(vals) = &self.enum_values {
            map.insert("enum".to_owned(), Value::Array(vals.clone()));
        }
        if let Some(fmt) = self.format {
            map.insert("format".to_owned(), Value::String(fmt.as_str().to_owned()));
        }
        if let Some(items) = &self.items {
            map.insert("items".to_owned(), items.to_json());
        }
        if let Some(max) = self.max_items {
            map.insert("maxItems".to_owned(), Value::from(max));
        }
        if let Some(max) = self.max_length {
            map.insert("maxLength".to_owned(), Value::from(max));
        }
        if let Some(max) = self.maximum {
            map.insert("maximum".to_owned(), json_number(max));
        }
        if let Some(min) = self.min_items {
            map.insert("minItems".to_owned(), Value::from(min));
        }
        if let Some(min) = self.min_length {
            map.insert("minLength".to_owned(), Value::from(min));
        }
        if let Some(min) = self.minimum {
            map.insert("minimum".to_owned(), json_number(min));
        }
        if self.schema_type == SchemaType::Object {
            let mut props = Map::new();
            for (k, v) in &self.properties {
                props.insert(k.clone(), v.to_json());
            }
            map.insert("properties".to_owned(), Value::Object(props));
            if !self.required.is_empty() {
                map.insert(
                    "required".to_owned(),
                    Value::Array(
                        self.required
                            .iter()
                            .map(|r| Value::String(r.clone()))
                            .collect(),
                    ),
                );
            }
        }
        map.insert(
            "type".to_owned(),
            Value::String(self.schema_type.as_str().to_owned()),
        );
        Value::Object(map)
    }
}

fn json_number(n: f64) -> Value {
    if n.fract() == 0.0 && n >= i64::MIN as f64 && n <= i64::MAX as f64 {
        Value::from(n as i64)
    } else {
        serde_json::Number::from_f64(n)
            .map(Value::Number)
            .unwrap_or(Value::Null)
    }
}

fn parse_opt_u64(val: Option<&Value>, subject: &str) -> Result<Option<u64>, DiagnosticSet> {
    match val {
        None => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| schema_invalid(subject)),
        Some(_) => Err(schema_invalid(subject)),
    }
}

fn parse_opt_f64(val: Option<&Value>, subject: &str) -> Result<Option<f64>, DiagnosticSet> {
    match val {
        None => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|f| f.is_finite())
            .map(Some)
            .ok_or_else(|| schema_invalid(subject)),
        Some(_) => Err(schema_invalid(subject)),
    }
}

fn is_valid_property_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn value_matches_scalar_type(value: &Value, schema_type: SchemaType) -> bool {
    match (schema_type, value) {
        (SchemaType::String, Value::String(_)) => true,
        (SchemaType::Integer, Value::Number(n)) => n.is_i64() || n.is_u64(),
        (SchemaType::Number, Value::Number(_)) => true,
        (SchemaType::Boolean, Value::Bool(_)) => true,
        (SchemaType::Null, Value::Null) => true,
        _ => false,
    }
}

fn value_matches_type(value: &Value, schema_type: SchemaType) -> bool {
    match (schema_type, value) {
        (SchemaType::Object, Value::Object(_)) => true,
        (SchemaType::Array, Value::Array(_)) => true,
        _ => value_matches_scalar_type(value, schema_type),
    }
}

/// Direction of schema evolution for diff classification:
/// - For `Input`, adding a required field or narrowing constraints is breaking
///   for existing callers, whereas adding an optional field or relaxing bounds
///   is non-breaking.
/// - For `Output`, removing an output field or weakening guaranteed presence
///   or changing a field type is breaking for existing consumers, whereas
///   adding a new output property is non-breaking.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SchemaDirection {
    Input,
    Output,
}

/// Recursively diff two bounded schemas and emit classified paths.
pub fn diff_schema(
    prefix: &str,
    base: &BoundedSchema,
    candidate: &BoundedSchema,
    direction: SchemaDirection,
    out: &mut Vec<(String, crate::transport_http::DiffClass)>,
) {
    use crate::transport_http::DiffClass;

    if base.schema_type != candidate.schema_type {
        out.push((format!("{prefix}/type"), DiffClass::Breaking));
        return;
    }
    if base.format != candidate.format {
        let class = match (&base.format, &candidate.format, direction) {
            (Some(_), None, SchemaDirection::Input) => DiffClass::NonBreaking,
            (None, Some(_), SchemaDirection::Output) => DiffClass::NonBreaking,
            _ => DiffClass::Breaking,
        };
        out.push((format!("{prefix}/format"), class));
    }
    if base.const_value != candidate.const_value {
        out.push((format!("{prefix}/const"), DiffClass::Breaking));
    }
    if base.enum_values != candidate.enum_values {
        let class = match (&base.enum_values, &candidate.enum_values, direction) {
            (Some(b), Some(c), SchemaDirection::Input) if b.iter().all(|v| c.contains(v)) => {
                DiffClass::NonBreaking
            }
            (Some(b), Some(c), SchemaDirection::Output) if c.iter().all(|v| b.contains(v)) => {
                DiffClass::NonBreaking
            }
            _ => DiffClass::Breaking,
        };
        out.push((format!("{prefix}/enum"), class));
    }
    if base.min_length != candidate.min_length {
        let relaxed = match (base.min_length, candidate.min_length, direction) {
            (Some(b), Some(c), SchemaDirection::Input) => c <= b,
            (Some(_), None, SchemaDirection::Input) => true,
            (Some(b), Some(c), SchemaDirection::Output) => c >= b,
            (None, Some(_), SchemaDirection::Output) => true,
            _ => false,
        };
        out.push((
            format!("{prefix}/minLength"),
            if relaxed {
                DiffClass::NonBreaking
            } else {
                DiffClass::Breaking
            },
        ));
    }
    if base.max_length != candidate.max_length {
        let relaxed = match (base.max_length, candidate.max_length, direction) {
            (Some(b), Some(c), SchemaDirection::Input) => c >= b,
            (Some(_), None, SchemaDirection::Input) => true,
            (Some(b), Some(c), SchemaDirection::Output) => c <= b,
            (None, Some(_), SchemaDirection::Output) => true,
            _ => false,
        };
        out.push((
            format!("{prefix}/maxLength"),
            if relaxed {
                DiffClass::NonBreaking
            } else {
                DiffClass::Breaking
            },
        ));
    }
    if base.minimum != candidate.minimum {
        let relaxed = match (base.minimum, candidate.minimum, direction) {
            (Some(b), Some(c), SchemaDirection::Input) => c <= b,
            (Some(_), None, SchemaDirection::Input) => true,
            (Some(b), Some(c), SchemaDirection::Output) => c >= b,
            (None, Some(_), SchemaDirection::Output) => true,
            _ => false,
        };
        out.push((
            format!("{prefix}/minimum"),
            if relaxed {
                DiffClass::NonBreaking
            } else {
                DiffClass::Breaking
            },
        ));
    }
    if base.maximum != candidate.maximum {
        let relaxed = match (base.maximum, candidate.maximum, direction) {
            (Some(b), Some(c), SchemaDirection::Input) => c >= b,
            (Some(_), None, SchemaDirection::Input) => true,
            (Some(b), Some(c), SchemaDirection::Output) => c <= b,
            (None, Some(_), SchemaDirection::Output) => true,
            _ => false,
        };
        out.push((
            format!("{prefix}/maximum"),
            if relaxed {
                DiffClass::NonBreaking
            } else {
                DiffClass::Breaking
            },
        ));
    }
    if base.min_items != candidate.min_items {
        let relaxed = match (base.min_items, candidate.min_items, direction) {
            (Some(b), Some(c), SchemaDirection::Input) => c <= b,
            (Some(_), None, SchemaDirection::Input) => true,
            (Some(b), Some(c), SchemaDirection::Output) => c >= b,
            (None, Some(_), SchemaDirection::Output) => true,
            _ => false,
        };
        out.push((
            format!("{prefix}/minItems"),
            if relaxed {
                DiffClass::NonBreaking
            } else {
                DiffClass::Breaking
            },
        ));
    }
    if base.max_items != candidate.max_items {
        let relaxed = match (base.max_items, candidate.max_items, direction) {
            (Some(b), Some(c), SchemaDirection::Input) => c >= b,
            (Some(_), None, SchemaDirection::Input) => true,
            (Some(b), Some(c), SchemaDirection::Output) => c <= b,
            (None, Some(_), SchemaDirection::Output) => true,
            _ => false,
        };
        out.push((
            format!("{prefix}/maxItems"),
            if relaxed {
                DiffClass::NonBreaking
            } else {
                DiffClass::Breaking
            },
        ));
    }
    if base.default != candidate.default {
        out.push((format!("{prefix}/default"), DiffClass::PolicyChange));
    }
    if base.description != candidate.description {
        out.push((format!("{prefix}/description"), DiffClass::NonBreaking));
    }

    if base.schema_type == SchemaType::Array {
        if let (Some(b_items), Some(c_items)) = (base.items.as_deref(), candidate.items.as_deref())
        {
            diff_schema(&format!("{prefix}/items"), b_items, c_items, direction, out);
        }
    }

    if base.schema_type == SchemaType::Object {
        for (name, b_prop) in &base.properties {
            match candidate.properties.get(name) {
                None => out.push((format!("{prefix}/properties/{name}"), DiffClass::Breaking)),
                Some(c_prop) => {
                    let b_req = base.required.contains(name);
                    let c_req = candidate.required.contains(name);
                    if b_req != c_req {
                        let class = match (direction, b_req, c_req) {
                            (SchemaDirection::Input, false, true) => DiffClass::Breaking,
                            (SchemaDirection::Input, true, false) => DiffClass::NonBreaking,
                            (SchemaDirection::Output, true, false) => DiffClass::Breaking,
                            (SchemaDirection::Output, false, true) => DiffClass::NonBreaking,
                            _ => DiffClass::NonBreaking,
                        };
                        out.push((format!("{prefix}/required/{name}"), class));
                    }
                    diff_schema(
                        &format!("{prefix}/properties/{name}"),
                        b_prop,
                        c_prop,
                        direction,
                        out,
                    );
                }
            }
        }
        for name in candidate.properties.keys() {
            if !base.properties.contains_key(name) {
                let c_req = candidate.required.contains(name);
                let class = if direction == SchemaDirection::Input && c_req {
                    DiffClass::Breaking
                } else {
                    DiffClass::NonBreaking
                };
                out.push((format!("{prefix}/properties/{name}"), class));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_unknown_and_unconstrained_schema_constructs() {
        for (bad, expected_rule, expected_detail) in [
            (
                json!({}),
                "transport.contract-invalid",
                "schema-unconstrained",
            ),
            (
                json!({"type": "object", "properties": {}}),
                "transport.contract-invalid",
                "schema-unconstrained",
            ),
            (
                json!({"type": "object", "properties": {}, "additionalProperties": true}),
                "transport.contract-invalid",
                "schema-unconstrained",
            ),
            (
                json!({"type": "object", "properties": {"a": {"$ref": "#/$defs/foo"}}, "additionalProperties": false}),
                "transport.capability-unsatisfied",
                "schema-construct-unsupported",
            ),
            (
                json!({"type": "object", "properties": {"a": {"anyOf": [{"type": "string"}]}}, "additionalProperties": false}),
                "transport.capability-unsatisfied",
                "schema-construct-unsupported",
            ),
            (
                json!({"type": "object", "properties": {"a": {"type": ["string", "null"]}}, "additionalProperties": false}),
                "transport.capability-unsatisfied",
                "schema-construct-unsupported",
            ),
            (
                json!({"type": "object", "properties": {"a": {"type": "string", "pattern": "^foo$"}}, "additionalProperties": false}),
                "transport.capability-unsatisfied",
                "schema-construct-unsupported",
            ),
            (
                json!({"type": "object", "properties": {"a": {"type": "string", "x-custom": 1}}, "additionalProperties": false}),
                "transport.capability-unsatisfied",
                "schema-construct-unsupported",
            ),
        ] {
            let err = BoundedSchema::parse_root_object(&bad, "demo:tool")
                .expect_err(&format!("expected failure for {bad}"));
            let diag = &err.as_slice()[0];
            assert_eq!(diag.id(), expected_rule, "case {bad}");
            assert_eq!(
                diag.data().get("detail"),
                Some(&crate::diagnostics::types::DataValue::Token(
                    expected_detail.to_owned()
                )),
                "case {bad}"
            );
        }
    }
}
