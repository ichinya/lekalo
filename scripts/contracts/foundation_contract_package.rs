use crate::{assert_source_tokens, fixtures, schema_names};
use lekalo_contract_gates::{read_json, Result};
use serde_json::{json, Value};

const SCHEMA: &str = "contract-package.schema.v1.3.9.json";
const VERSION: &str = "lekalo/contract-package/v1.3.9";
const IDENTITY: &str = "dev.lekalo.contract-package@1.3.9";
const DIGEST_DOMAIN: &str = "lekalo/contract-package/1";
const ROOT: &str = "tests/fixtures/contract-package";
const CORE: &str = "crates/lekalo-core/src/contract_package/mod.rs";
const DOC: &str = "docs/contract-package.md";

/// The published shape pins the implemented package rules: the closed
/// member set, the bounds, and the three versions kept apart.
fn schema_pins(schema: &Value) {
    let properties = &schema["properties"];
    assert_eq!(properties["schemaVersion"]["const"], VERSION);
    assert_eq!(properties["identity"]["const"], IDENTITY);
    assert_eq!(schema["additionalProperties"], false);
    for field in [
        "format",
        "publisher",
        "contract",
        "document",
        "entry",
        "license",
        "provenance",
        "files",
        "packageDigest",
    ] {
        assert!(properties.get(field).is_some(), "missing field {field}");
    }
    // The publication version and the document version are not format
    // versions: neither may sit at the root next to `schemaVersion`.
    assert!(
        properties.get("version").is_none() && properties.get("infoVersion").is_none(),
        "versions stay under contract and document"
    );
    assert_eq!(properties["files"]["minItems"], 1);
    assert_eq!(properties["files"]["maxItems"], 256);
    let definitions = &schema["$defs"];
    assert_eq!(
        definitions["file"]["properties"]["bytes"]["maximum"],
        4_194_304
    );
    assert_eq!(
        definitions["file"]["properties"]["path"]["not"]["const"],
        "manifest.json"
    );
    assert_eq!(
        definitions["format"]["properties"]["dialect"]["enum"],
        json!(["3.1.0", "3.0.0"])
    );
    assert_eq!(
        definitions["format"]["properties"]["name"]["const"],
        "openapi"
    );
    // How a package was built is not part of its identity.
    assert!(
        definitions["provenance"]["properties"].get("source").is_none(),
        "provenance carries no build source"
    );
    assert_eq!(
        definitions["provenance"]["properties"]["generator"]["const"],
        "lekalo-core/contract-package"
    );
    // The projection may echo digest references only.
    let projection = &definitions["provenance"]["properties"]["projection"];
    assert_eq!(projection["additionalProperties"], false);
    let mut echoed: Vec<&str> = projection["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    echoed.sort_unstable();
    assert_eq!(echoed, ["generator", "irRef", "modelRef", "transportRef"]);
    assert_eq!(
        definitions["license"]["dependentRequired"]["file"],
        json!(["fileDigest"])
    );
    assert_eq!(definitions["identifier"]["maxLength"], 48);
    assert_eq!(
        definitions["path"]["pattern"],
        "^[a-z0-9._-]+(/[a-z0-9._-]+)*$"
    );
    assert_eq!(definitions["digest"]["pattern"], "^sha256:[0-9a-f]{64}$");
}

pub fn verify() -> Result<Value> {
    let document = read_json(&format!("contracts/{SCHEMA}"))?;
    schema_pins(&document);
    let contracts = schema_names(&[("contract-package", SCHEMA)])?;
    let valid = fixtures(&format!("{ROOT}/wire/valid"))?;
    for name in &valid {
        contracts.validate(
            "contract-package",
            &read_json(&format!("{ROOT}/wire/valid/{name}"))?,
        )?;
    }
    // Every invalid vector is a well-formed manifest with one wrong member
    // the published shape itself refuses. Invariants only the builder and
    // the verifier enforce (sorted `files`, a listed `entry`) stay in the
    // core unit tests, never here.
    let invalid = fixtures(&format!("{ROOT}/wire/invalid"))?;
    for name in &invalid {
        let vector = read_json(&format!("{ROOT}/wire/invalid/{name}"))?;
        if contracts.validate("contract-package", &vector).is_ok() {
            return Err(format!(
                "{ROOT}/wire/invalid/{name}: accepted by the schema; not a shape violation"
            )
            .into());
        }
    }
    // The builder and the specification name the published identity.
    assert_source_tokens(CORE, &[VERSION, IDENTITY, DIGEST_DOMAIN, "manifest.json"])?;
    assert_source_tokens(DOC, &[SCHEMA, VERSION, "packageDigest"])?;
    Ok(json!({
        "ok": true,
        "validator": "boon",
        "schema": VERSION,
        "valid": valid.len(),
        "invalid": invalid.len(),
    }))
}
