use lekalo_contract_gates::Result;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct References<'a> {
    documents: BTreeMap<&'a str, &'a Value>,
    anchors: BTreeSet<String>,
    dynamic: BTreeSet<String>,
    refs: Vec<(&'a str, &'a str)>,
    dynamic_refs: Vec<&'a str>,
}

impl<'a> References<'a> {
    fn collect(&mut self, value: &'a Value, current: &'a str) -> Result<()> {
        match value {
            Value::Object(object) => {
                let mut document = current;
                if let Some(id) = object.get("$id") {
                    document = reference_string(id, "$id")?;
                    if self.documents.insert(document, value).is_some() {
                        return Err(format!("duplicate OpenAPI reference id: {document}").into());
                    }
                }
                if let Some(anchor) = object.get("$anchor") {
                    let anchor = reference_string(anchor, "$anchor")?;
                    if !self.anchors.insert(format!("{document}#{anchor}")) {
                        return Err(format!("duplicate OpenAPI anchor: {anchor}").into());
                    }
                }
                if let Some(anchor) = object.get("$dynamicAnchor") {
                    let anchor = reference_string(anchor, "$dynamicAnchor")?;
                    if !self.dynamic.insert(format!("#{anchor}")) {
                        return Err(format!("duplicate OpenAPI dynamic anchor: {anchor}").into());
                    }
                }
                if let Some(reference) = object.get("$ref") {
                    self.refs
                        .push((document, reference_string(reference, "$ref")?));
                }
                if let Some(reference) = object.get("$dynamicRef") {
                    self.dynamic_refs
                        .push(reference_string(reference, "$dynamicRef")?);
                }
                for child in object.values() {
                    self.collect(child, document)?;
                }
            }
            Value::Array(values) => {
                for child in values {
                    self.collect(child, current)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn resolve(&self, current: &str, reference: &str) -> Result<()> {
        for (index, _) in reference.match_indices('%') {
            if !reference
                .as_bytes()
                .get(index + 1..index + 3)
                .is_some_and(|escape| escape.iter().all(u8::is_ascii_hexdigit))
            {
                return Err(format!("invalid OpenAPI reference escape: {reference}").into());
            }
        }
        let decoded = percent_decode_str(reference).decode_utf8()?;
        let (prefix, fragment) = decoded.split_once('#').unwrap_or((&decoded, ""));
        let prefix = if decoded.starts_with('#') {
            current
        } else {
            prefix
        };
        let resolved = match fragment {
            "" => self.documents.contains_key(prefix),
            pointer if pointer.starts_with('/') => self
                .documents
                .get(prefix)
                .is_some_and(|document| document.pointer(pointer).is_some()),
            anchor => self.anchors.contains(&format!("{prefix}#{anchor}")),
        };
        if !resolved {
            return Err(format!("dangling OpenAPI reference: {reference}").into());
        }
        Ok(())
    }
}

fn reference_string<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .as_str()
        .ok_or_else(|| format!("{name} must be a string").into())
}

pub(super) fn validate(document: &Value) -> Result<()> {
    let mut references = References::default();
    references.documents.insert("", document);
    references.collect(document, "")?;
    for (current, reference) in &references.refs {
        references.resolve(current, reference)?;
    }
    for reference in references.dynamic_refs {
        if !references.dynamic.contains(reference) {
            return Err(format!("dangling OpenAPI dynamic reference: {reference}").into());
        }
    }
    Ok(())
}
