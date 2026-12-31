use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, sha256, Contracts, Result, SchemaResource};
use serde_json::{json, Value};
use std::fs;

const DISCRIMINATOR: &str = "lekalo/lock/v0.3.2";
const SCHEMA: &str = "lock.schema.v0.3.2.json";
const VALID: &str = "tests/fixtures/lockfile/valid";
const INVALID: &str = "tests/fixtures/lockfile/invalid";
const SECTIONS: &[&str] = &[
    "adapters",
    "capabilities",
    "contracts",
    "core",
    "generators",
    "profiles",
    "resolver",
    "schema_version",
];
const HISTORICAL: &[&str] = &[
    "contract-only",
    "contract-only.product-1.1.0",
    "contract-only.product-1.2.0",
    "contract-only.product-1.3.0",
    "contract-only.product-1.3.1",
    "contract-only.product-1.3.2",
    "contract-only.product-1.3.3",
    "contract-only.product-1.3.4",
    "contract-only.product-1.3.5",
    "contract-only.product-1.3.6",
    "contract-only.product-1.3.7",
    "contract-only.product-1.3.8",
    "contract-only.product-1.3.9",
    "multi-adapter",
];

pub fn schema_vectors() -> Result<Value> {
    let schema = schema_names(&[
        ("lock", SCHEMA),
        (
            "runtime-lock-1.3.1",
            "runtime-platform-lock.schema.v1.3.1.json",
        ),
        (
            "runtime-lock-1.3.8",
            "runtime-platform-lock.schema.v1.3.8.json",
        ),
    ])?;
    let lock_files = |path| -> Result<Vec<String>> {
        Ok(fixtures(path)?
            .into_iter()
            .filter(|name| name.ends_with(".lock.json"))
            .collect())
    };
    let valid = lock_files(VALID)?;
    let invalid = lock_files(INVALID)?;
    for name in &valid {
        schema
            .validate("lock", &read_json(&format!("{VALID}/{name}"))?)
            .map_err(|error| format!("{name}: {error}"))?;
    }
    for name in &invalid {
        schema.rejects("lock", &read_json(&format!("{INVALID}/{name}"))?);
    }
    Ok(
        json!({"ok": true, "validator": "boon", "validCases": valid.len(), "invalidCases": invalid.len()}),
    )
}

fn schema_shape() -> Result<()> {
    let schema = read_json(&format!("contracts/{SCHEMA}"))?;
    assert_eq!(schema["$id"], "dev.lekalo.lock@0.3.2");
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(schema["additionalProperties"], false);
    let mut declared: Vec<_> = schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    declared.sort_unstable();
    assert_eq!(declared, SECTIONS);
    let mut required: Vec<_> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    required.sort_unstable();
    assert_eq!(required, SECTIONS);
    assert_eq!(
        schema["properties"]["schema_version"]["const"],
        DISCRIMINATOR
    );
    for (name, fragment, positive, negatives) in [
        (
            "version",
            "#/$defs/version",
            "0.2.16".to_owned(),
            vec!["v1".to_owned(), "0.2.16+meta".to_owned()],
        ),
        (
            "digest",
            "#/$defs/digest",
            format!("sha256:{}", "0".repeat(64)),
            vec![format!("sha256:{}", "A".repeat(64))],
        ),
    ] {
        let mut resource = SchemaResource::read(
            repository(),
            name,
            SCHEMA,
            Some(format!("https://dev.lekalo/{SCHEMA}")),
        )?;
        resource.fragment = fragment;
        let contracts = Contracts::compile(vec![resource])?;
        contracts.validate(name, &json!(positive))?;
        for negative in negatives {
            contracts.rejects(name, &json!(negative));
        }
    }
    for field in [
        &schema["$defs"]["source"]["properties"]["kind"]["enum"],
        &schema["$defs"]["capability"]["properties"]["support"]["enum"],
        &schema["$defs"]["capability"]["properties"]["provider"]["properties"]["kind"]["enum"],
    ] {
        assert!(
            field.as_array().is_some_and(|values| !values.is_empty()),
            "closed enum missing"
        );
    }
    Ok(())
}

fn pos_version(value: &str) -> bool {
    let (release, prerelease) = value
        .split_once('-')
        .map_or((value, None), |(main, suffix)| (main, Some(suffix)));
    let fields: Vec<_> = release.split('.').collect();
    let canonical = |field: &str| {
        !field.is_empty()
            && field.bytes().all(|byte| byte.is_ascii_digit())
            && (field.len() == 1 || !field.starts_with('0'))
    };
    fields.len() == 3
        && fields.iter().all(|part| canonical(part))
        && prerelease.is_none_or(|suffix| {
            suffix.split('.').all(|field| {
                !field.is_empty()
                    && field
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        })
}

fn proper_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn wrong_pin(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(wrong_pin),
        Value::Object(object) => object.iter().any(|(key, value)| {
            let malformed = value.as_str().is_some_and(|text| match key.as_str() {
                "digest" => !proper_digest(text),
                "version" => !pos_version(text),
                _ => false,
            });
            malformed || wrong_pin(value)
        }),
        _ => false,
    }
}

fn wire_refuses(document: &Value) -> bool {
    let fields = document.as_object().unwrap();
    let keys = fields.keys().any(|key| !SECTIONS.contains(&key.as_str()))
        || SECTIONS.iter().any(|key| !fields.contains_key(*key));
    let execution = document["contracts"].is_object()
        && document["contracts"]
            .get("target_protocol")
            .is_some_and(Value::is_null)
        && ["adapters", "generators", "capabilities"]
            .iter()
            .any(|name| {
                document[*name]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            });
    keys || document["schema_version"] != DISCRIMINATOR || wrong_pin(document) || execution
}

fn assert_registry_pin() -> Result<()> {
    const MODULE: &str = "crates/lekalo-core/src/versioning";
    let source = fs::read_to_string(repository().join(MODULE).join("registry.rs"))?;
    let embedded = source
        .split_once("REGISTRY_BYTES")
        .and_then(|(_, tail)| tail.split(';').next())
        .and_then(|statement| statement.split_once("include_bytes!(\""))
        .and_then(|(_, path)| path.split_once('"'))
        .map(|(path, _)| path)
        .ok_or("the Rust embedded registry path is missing")?;
    assert!(embedded.starts_with("contracts/version-registry.v") && embedded.ends_with(".json"));
    let registry = read_json(&format!("{MODULE}/{embedded}"))?;
    let golden = read_json(&format!("{VALID}/contract-only.product-1.3.9.lock.json"))?;
    assert_eq!(
        golden["contracts"]["registry"]["version"],
        registry["registryVersion"]
    );
    let ir_version = &golden["contracts"]["ir"]["version"];
    let model_version = &golden["contracts"]["model"]["version"];
    assert_eq!(
        ir_version, model_version,
        "IR pin must match its exact source Model"
    );
    let families = &registry["families"];
    assert!(families["ir"]["versions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| &row["version"] == ir_version && row["state"] != "retired"));
    assert!(families["model"]["versions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| &row["version"] == model_version));
    Ok(())
}

pub fn verify() -> Result<Value> {
    schema_shape()?;
    for name in HISTORICAL {
        let path = format!("{VALID}/{name}.lock.json");
        let text = fs::read_to_string(repository().join(&path))?;
        let document: Value = serde_json::from_str(&text)?;
        let payload = text
            .strip_suffix('\n')
            .ok_or_else(|| format!("{name}: missing final LF"))?;
        assert!(
            !payload.ends_with('\n') && !payload.contains('\r'),
            "{name}: noncanonical newline"
        );
        assert_eq!(canonical(&document), payload, "{name}: noncanonical JSON");
        assert_eq!(document["schema_version"], DISCRIMINATOR);
        let keys: Vec<_> = document
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, SECTIONS, "{name}: top-level lock sections");
    }
    for name in [
        "contract-only",
        "contract-only.product-1.1.0",
        "contract-only.product-1.2.0",
        "contract-only.product-1.3.0",
        "multi-adapter",
    ] {
        let input = fs::read_to_string(repository().join(format!("{VALID}/{name}.lock.json")))?;
        let expected = read_json(&format!("{VALID}/{name}.expect.json"))?;
        assert_eq!(
            expected["lockDigest"],
            sha256(input.strip_suffix('\n').unwrap()),
            "{name}: lock digest"
        );
    }
    for name in [
        "unsupported-schema-version",
        "unknown-field",
        "missing-required",
        "bad-digest-uppercase",
        "bad-version-v-prefix",
        "protocol-null-with-adapters",
    ] {
        let rejected = read_json(&format!("{INVALID}/{name}.lock.json"))?;
        assert!(wire_refuses(&rejected), "{name}: invalid fixture admitted");
    }
    assert_registry_pin()?;
    Ok(json!({"ok": true, "checked": "lockfile-contracts-v1"}))
}
