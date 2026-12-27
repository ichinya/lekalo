use crate::fixtures;
use lekalo_contract_gates::{
    read_json, repository, separate_pattern_assertions, unique_json, Contracts, Result,
    SchemaResource,
};
use serde_json::{json, Value};
use std::fs;

const PATH_PATTERN: &str =
    r"^(?!\.)[^/\\:\u0000-\u001f\u007f-\u009f]+(/(?!\.)[^/\\:\u0000-\u001f\u007f-\u009f]+)*$";
const PATH_CHARS: &str =
    r"^[^/\\:\u0000-\u001f\u007f-\u009f]+(/[^/\\:\u0000-\u001f\u007f-\u009f]+)*$";
const COORDINATE_PATTERN: &str = r"^(?!.*://)(?!.*\.\.).*$";
const VALID: &str = "tests/fixtures/adapter-manifest/valid";
const INVALID: &str = "tests/fixtures/adapter-manifest/invalid";

fn contracts() -> Result<Contracts> {
    let resources = [("adapter", "0.3.2"), ("successor", "0.6.4")]
        .into_iter()
        .map(|(name, version)| {
            let mut resource = SchemaResource::read(
                repository(),
                name,
                &format!("adapter-manifest.schema.v{version}.json"),
                None,
            )?;
            // These anchored lookaheads forbid dot-prefixed segments and
            // URL/traversal markers while retaining the same character sets.
            separate_pattern_assertions(
                &mut resource.document,
                &[
                    (PATH_PATTERN, PATH_CHARS, r"(?:^|/)\."),
                    (
                        COORDINATE_PATTERN,
                        "^[^\n\r\u{2028}\u{2029}]*$",
                        r"://|\.\.",
                    ),
                ],
            );
            Ok(resource)
        })
        .collect::<Result<Vec<_>>>()?;
    Contracts::compile(resources)
}

fn successor(value: &Value) -> Value {
    let mut document = value.clone();
    document["schemaVersion"] = json!("lekalo/adapter-manifest/v0.6.4");
    document["identity"] = json!("dev.lekalo.adapter-manifest@0.6.4");
    document
}

pub fn verify() -> Result<Value> {
    let contracts = contracts()?;
    let valid = fixtures(VALID)?;
    for name in &valid {
        let wire = fs::read_to_string(repository().join(VALID).join(name))?;
        let document = unique_json::parse(&wire).map_err(|error| format!("{name}: {error}"))?;
        contracts
            .validate("adapter", &document)
            .map_err(|error| format!("{name}: {error}"))?;
        contracts
            .validate("successor", &successor(&document))
            .map_err(|error| format!("{name}: {error}"))?;
    }
    let invalid = fixtures(INVALID)?;
    for name in &invalid {
        let document = read_json(&format!("{INVALID}/{name}"))?;
        contracts.rejects("adapter", &document);
    }
    Ok(json!({
        "ok": true, "schema": "lekalo/adapter-manifest/v0.3.2",
        "valid": valid.len(), "invalid": invalid.len(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_lookaheads_preserve_closed_paths_and_coordinates() -> Result<()> {
        let contracts = contracts()?;
        let original = read_json(&format!("{VALID}/basic.json"))?;
        for (field, allowed, disallowed) in [
            (
                "/license/file",
                &["LICENSE", "docs/archive.1/LICENSE"][..],
                &[
                    ".hidden",
                    "res/.inner/child",
                    "../outside",
                    "res//LICENSE",
                    "/abs",
                    "C:\\LICENSE",
                    "path\nname",
                ][..],
            ),
            (
                "/source/coordinate",
                &["path:fixtures/example", "release:archive/1.3.6"][..],
                &[
                    "https://example.invalid",
                    "path:res/../escape",
                    "path:two\u{2028}lines",
                    "path:two\rlines",
                ][..],
            ),
        ] {
            for value in allowed {
                let mut document = original.clone();
                *document.pointer_mut(field).unwrap() = json!(value);
                contracts.validate("adapter", &document)?;
                contracts.validate("successor", &successor(&document))?;
            }
            for value in disallowed {
                let mut document = original.clone();
                *document.pointer_mut(field).unwrap() = json!(value);
                contracts.rejects("adapter", &document);
                contracts.rejects("successor", &successor(&document));
            }
        }
        Ok(())
    }
}
