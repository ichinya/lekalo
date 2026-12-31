use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{repository, sha256, unique_json, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;

const ROOT: &str = "tests/fixtures/reference-evaluation/golden";
const VERSION: &str = "lekalo/reference-evaluation/v0.2.16";

pub fn verify() -> Result<Value> {
    let schemas = schema_names(&[("trace", "reference-evaluation.schema.v0.2.16.json")])?;
    let goldens = fixtures(ROOT)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<Vec<_>>();
    assert!(!goldens.is_empty(), "no reference evaluation traces");

    let digest_list = fs::read_to_string(repository().join(ROOT).join("digests.txt"))?;
    let mut manifest = BTreeMap::new();
    for line in digest_list.trim().lines() {
        let (name, digest) = line
            .split_once(' ')
            .ok_or_else(|| format!("malformed digest row for {line:?}"))?;
        assert!(
            manifest.insert(name, digest).is_none(),
            "repeated digest for {name}"
        );
    }
    assert_eq!(
        manifest.len(),
        goldens.len(),
        "reference evaluation digest coverage"
    );

    let mut first = None;
    for name in &goldens {
        let raw = fs::read_to_string(repository().join(ROOT).join(name))?;
        let document = unique_json::parse(&raw).map_err(|error| format!("{name}: {error}"))?;
        schemas.validate("trace", &document)?;
        assert_eq!(document["schemaVersion"], VERSION, "{name}");
        assert_eq!(canonical(&document), raw, "noncanonical trace {name}");
        let expected = manifest
            .get(name.as_str())
            .ok_or_else(|| format!("{name}: missing digest"))?;
        assert_eq!(*expected, sha256(raw), "{name}: digest drift");
        if first.is_none() {
            first = Some(document);
        }
    }

    let mut tampered = first.unwrap();
    tampered["status"] = json!("surprisingly-fine");
    schemas.rejects("trace", &tampered);
    tampered.as_object_mut().unwrap().shift_remove("status");
    schemas.rejects("trace", &tampered);

    Ok(json!({"ok":true,"gate":"reference-evaluation","goldens":goldens.len()}))
}
